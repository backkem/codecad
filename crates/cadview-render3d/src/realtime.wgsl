// The realtime render's surfaces: the path tracer's materials and light,
// drawn in one raster pass. Direct light of the sun (`wgsl/sun.wgsl`) and
// the lamps (`wgsl/lamps.wgsl`) by shadow maps, the rest from the light cache (`wgsl/cells.wgsl`, `light.wgsl`),
// the open sky's closed forms where nothing is cached. Writes linear
// radiance; `fs_tone` turns the resolved image into display colours.

struct View {
    view_proj: mat4x4<f32>,
    // x: 1 when the light cache holds this scene's light.
    flags: vec4<u32>,
    // The ground square's corner and side.
    square: vec4<f32>,
};

@group(1) @binding(0) var<storage, read> cache: array<u32>;
// light.wgsl's `result`.
@group(1) @binding(3) var<storage, read> cached: array<vec4<u32>>;
@group(1) @binding(5) var<uniform> sun: Sun;
@group(1) @binding(6) var shadow_maps: texture_depth_2d_array;
@group(1) @binding(7) var shadow_cmp: sampler_comparison;
@group(1) @binding(8) var<uniform> open_sky: OpenSky;
// rg: the blurred dome by elevation and roughness, ba: the share of light
// a rough surface reflects by angle and roughness (`realtime::lut`).
@group(1) @binding(9) var lut: texture_2d<f32>;
@group(1) @binding(10) var lut_samp: sampler;
@group(1) @binding(11) var<uniform> view: View;
// The shadow map being drawn: the sun's, or the lamp's (x) and its face (y).
@group(1) @binding(12) var<uniform> layer: vec4<u32>;
@group(1) @binding(13) var lamp_maps: texture_depth_2d_array;
// Its pyramid (nearest.wgsl), from half the size down.
@group(1) @binding(15) var lamp_nearest: texture_2d_array<f32>;
// Passes where the surface is as near to the lamp as what the map holds.
@group(1) @binding(14) var lamp_cmp: sampler_comparison;

var<private> uv_dx: vec2<f32>;
var<private> uv_dy: vec2<f32>;

fn tex_sample(layer: f32, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    return textureSampleGrad(tex, tex_samp, tex_coord(uv), i32(layer - 0.5), uv_dx, uv_dy);
}

fn tex_lod(m: Mat, dist: f32) -> f32 {
    return 0.0;
}

// ── Cached light ───────────────────────────────────────────────────────

// The cached light around a point.
struct Near {
    // Irradiance.
    e: vec3<f32>,
    ids: vec4<u32>,
    // Zero for all four where nothing is cached.
    w: vec4<f32>,
    cached: bool,
};

// A step along the surface toward the eye, a little over a pixel long.
var<private> nearer: vec3<f32>;

// At p for shading normal n; `side` is the surface's own normal, which
// finds its cells.
fn near_light(p: vec3<f32>, n: vec3<f32>, side: vec3<f32>, on_ground: bool) -> Near {
    var o = light_at(p, n, side, on_ground);
    if (o.cached || o.w.x < 0.0) {
        return o;
    }
    // Every node lies inside a part. Where two parts meet, a pixel's centre
    // can lie under the other part; the pixel shows what is beside it.
    let b = light_at(p + nearer, n, side, on_ground);
    if (b.cached) {
        return b;
    }
    return o;
}

// The light for a coarser authored level. Only the finest has cells and is in
// the shadow maps, and its surface is a little above or below: `lift` is how
// far above it a point is out of its shadow.
struct Finest {
    near: Near,
    lift: f32,
};

fn near_finest(p: vec3<f32>, n: vec3<f32>, side: vec3<f32>) -> Finest {
    let step = 0.25 * bitcast<f32>(cache[3]) / f32(1u << cache[8]);
    var o = Finest(near_light(p, n, side, false), 4.0 * step);
    for (var k = 1; k <= 6 && !o.near.cached; k++) {
        let off = step * f32((k + 1) / 2) * select(1.0, -1.0, (k & 1) == 0);
        let there = light_at(p + side * off, n, side, false);
        if (there.cached) {
            o = Finest(there, 4.0 * step + max(off, 0.0));
        }
    }
    return o;
}

// The light cached at p itself. Without a cell, w is -1 and e the open
// sky's; with buried nodes only, w is 0 and e the little light they get.
fn light_at(p: vec3<f32>, n: vec3<f32>, side: vec3<f32>, on_ground: bool) -> Near {
    var o: Near;
    let here = open_irradiance(n);
    o.e = here;
    o.w = vec4<f32>(-1.0);
    if (view.flags.x == 0u) {
        return o;
    }
    let a = find_cell(p, side, on_ground);
    if (!a.ok) {
        return o;
    }
    o.ids = a.ids;
    var e = vec3<f32>(0.0);
    var buried = vec3<f32>(0.0);
    var sum = 0.0;
    for (var k = 0u; k < 4u; k++) {
        let r = bitcast<vec4<f32>>(cached[result_rows() * a.ids[k]]);
        let w = a.w[k] * r.w;
        o.w[k] = w;
        sum += w;
        // A node's light is for its own normal. The open sky says how it
        // changes with the normal's tilt (a round part, a normal map).
        let there = open_irradiance(node_normal(a.ids[k]));
        let turn = select(
            vec3<f32>(1.0),
            clamp(here / max(there, vec3<f32>(1e-30)), vec3<f32>(0.25), vec3<f32>(4.0)),
            there > vec3<f32>(1e-20),
        );
        e += r.rgb * turn * w;
        buried += r.rgb * a.w[k];
    }
    o.cached = sum > 1e-3;
    o.e = buried;
    if (o.cached) {
        o.w /= sum;
        o.e = e / sum;
    }
    return o;
}

// light.wgsl's square_to_hemisphere, inverted.
fn hemisphere_to_square(d: vec3<f32>) -> vec2<f32> {
    let r = sqrt(max(1.0 - d.z, 0.0));
    var phi = atan2(d.y, d.x);
    if (phi < -0.25 * PI) {
        phi += 2.0 * PI;
    }
    let q = 0.25 * PI;
    var a = vec2<f32>(0.0);
    if (phi < q) {
        a = vec2<f32>(r, phi / q * r);
    } else if (phi < 3.0 * q) {
        a = vec2<f32>(-(phi - 2.0 * q) / q * r, r);
    } else if (phi < 5.0 * q) {
        a = vec2<f32>(-r, -(phi - 4.0 * q) / q * r);
    } else {
        a = vec2<f32>((phi - 6.0 * q) / q * r, -r);
    }
    return 0.5 * a + vec2<f32>(0.5);
}

// Part (x, y) of node id's hemisphere: `kind` 0 the light, 4 the open sky's.
fn bin(id: u32, kind: u32, x: u32, y: u32) -> vec3<f32> {
    return unpack_rgb9e5(cached[result_rows() * id + 1u + kind + y][x]);
}

fn bins(id: u32, kind: u32, i: vec2<u32>, t: vec2<f32>) -> vec3<f32> {
    return mix(
        mix(bin(id, kind, i.x, i.y), bin(id, kind, i.x + 1u, i.y), t.x),
        mix(bin(id, kind, i.x, i.y + 1u), bin(id, kind, i.x + 1u, i.y + 1u), t.x),
        t.y,
    );
}

// The radiance that arrives from direction d, blurred over about a
// sixteenth of the hemisphere, and what would arrive in the open.
struct Arriving {
    l: vec3<f32>,
    open: vec3<f32>,
};

fn cached_radiance(c: Near, d: vec3<f32>) -> Arriving {
    var o: Arriving;
    for (var k = 0u; k < 4u; k++) {
        if (c.w[k] <= 0.0) {
            continue;
        }
        let id = c.ids[k];
        let n = node_normal(id);
        let f = frame_of(n);
        let local = normalize(vec3<f32>(dot(d, f[0]), dot(d, f[1]), max(dot(d, n), 0.0)));
        let x = clamp(hemisphere_to_square(local) * 4.0 - vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(3.0));
        let i = min(vec2<u32>(x), vec2<u32>(2u));
        let t = x - vec2<f32>(i);
        o.l += c.w[k] * bins(id, 0u, i, t);
        o.open += c.w[k] * bins(id, 4u, i, t);
    }
    return o;
}

// The open surroundings toward d, blurred as by roughness r (GGX about a
// view along d).
fn blurred_sky(d: vec3<f32>, r: f32) -> vec3<f32> {
    let t = textureSampleLevel(lut, lut_samp, lut_at(0.5 * d.z + 0.5, r), 0.0).rg;
    return g.horizon.rgb * t.x + (g.zenith.rgb - g.horizon.rgb) * t.y + open_sky.below.rgb * (1.0 - t.x);
}

fn lut_at(x: f32, r: f32) -> vec2<f32> {
    let size = vec2<f32>(textureDimensions(lut));
    return (clamp(vec2<f32>(x, r), vec2<f32>(0.0), vec2<f32>(1.0)) * (size - vec2<f32>(1.0)) + vec2<f32>(0.5)) / size;
}

// What a lobe of roughness r about d sees. Smooth lobes see the sky's own
// detail, dimmed and tinted where the cache says the surroundings differ
// from the open sky; rough ones see the cache itself.
fn surroundings(c: Near, d: vec3<f32>, r: f32) -> vec3<f32> {
    let sky = blurred_sky(d, r);
    if (!c.cached) {
        return sky;
    }
    let a = cached_radiance(c, d);
    // Nothing to compare with under a black sky.
    let known = a.open > vec3<f32>(1e-5) * max(a.l, vec3<f32>(1e-10));
    let share = clamp(a.l / max(a.open, vec3<f32>(1e-30)), vec3<f32>(0.0), vec3<f32>(4.0));
    // Where lamps outshine the sky, its detail says nothing.
    let lamplit = smoothstep(2.0, 4.0, lum(a.l) / max(lum(a.open), 1e-30));
    return mix(select(a.l, sky * share, known), a.l, max(smoothstep(0.5, 0.9, r), lamplit));
}

// ── Lamps ──────────────────────────────────────────────────────────────

// How much of lamp u reaches the surroundings of a pixel, by the nodes: rgb
// its tint, a the share. Nothing cached: all of it.
fn lamp_seen(c: Near, u: u32) -> vec4<f32> {
    if (!c.cached) {
        return vec4<f32>(1.0);
    }
    var t = vec3<f32>(0.0);
    var a = 0.0;
    for (var k = 0u; k < 4u; k++) {
        if (c.w[k] > 0.0) {
            let s = unpack4x8unorm(cached[result_rows() * c.ids[k] + RESULT_HEAD + u / 4u][u % 4u]);
            t += s.rgb * (s.a * c.w[k]);
            a += s.a * c.w[k];
        }
    }
    return vec4<f32>(t / max(a, 1e-6), a);
}

// The distance from the lamp along `way` (from its centre, `way` . the
// face's axis = 1) to the plane through the surface: h is the plane's
// (signed) distance, n its normal.
fn to_plane(way: vec3<f32>, n: vec3<f32>, h: f32, far: f32) -> f32 {
    let c = dot(n, way);
    return select(far, min(h / c, far), c < -1e-4);
}

// Where direction w from the lamp falls on its maps.
struct OnMap {
    uv: vec2<f32>,
    layer: i32,
    // w, as far as the face's own axis reaches 1.
    way: vec3<f32>,
};

fn on_map(l: Lamp, w: vec3<f32>) -> OnMap {
    let i = face_of(l, w);
    let f = lamp_face(l, i);
    var o: OnMap;
    o.way = w / dot(w, f.ahead);
    o.uv = vec2<f32>(0.5) + vec2<f32>(0.5, -0.5) * vec2<f32>(dot(o.way, f.right), dot(o.way, f.up)) / f.tangent;
    o.layer = i32(l.map + i);
    return o;
}

// The angle from the lamp's centre over which something at distance q hides
// part of a sphere of radius r from a point at distance dist.
fn penumbra(r: f32, q: f32, dist: f32) -> f32 {
    return r * max(dist - q, 0.0) / (dist * max(q, 1e-3));
}

// Widths of penumbras looked for, each a quarter of the one before.
const WIDTHS: u32 = 5u;

// The share of the sphere at c (lamp l, unit u) seen from p, whose surface
// has normal n. First the widest penumbra that anything near the line to
// the lamp can throw, from the pyramid; then how wide those are of what does
// stand in the way; then points all over the lamp, each against what is on its
// own line.
// Every comparison is with the surface's own plane, so it never shades
// itself. Depends on the place only, not on the camera.
fn lamp_shadow(l: Lamp, u: u32, c: vec3<f32>, p: vec3<f32>, n: vec3<f32>) -> f32 {
    let size = f32(textureDimensions(lamp_maps).x);
    let levels = i32(textureNumLevels(lamp_nearest));
    let near = lamp_near(u);
    var v = p - c;
    let dist = length(v);
    if (dist <= near) {
        return 1.0;
    }
    let texel = 2.0 * lamp_face(l, 0u).tangent / size;
    let slant = -dot(n, v) / dist;
    v += n * (texel * dist * (0.6 + 1.2 * sqrt(max(1.0 - slant * slant, 0.0))) + 1e-4 * dist);
    let h = dot(n, v);
    let axis = v / length(v);
    let b = frame_of(axis);
    let far = 8.0 * dist;

    var reach = min(penumbra(l.radius, near, dist), 0.35);
    for (var round = 0; round < 4; round++) {
        // Four texels at least as wide as the disc cover it.
        let wide = max(reach, 1.5 * texel);
        let level = clamp(i32(ceil(log2(2.0 * wide / texel))) - 1, 0, levels - 1);
        let side = f32(textureDimensions(lamp_nearest, level).x);
        var nearest = 0.0;
        for (var k = 0; k < 4; k++) {
            let w = axis + b[0] * (wide * f32((k & 1) * 2 - 1)) + b[1] * (wide * f32((k & 2) - 1));
            let m = on_map(l, w);
            let at = vec2<i32>(clamp(m.uv * side, vec2<f32>(0.0), vec2<f32>(side - 1.0)));
            nearest = max(nearest, textureLoad(lamp_nearest, at, m.layer, level).r);
        }
        if (nearest <= 0.0) {
            return 1.0;
        }
        // Distance along the face's axis is never more than the distance.
        let next = min(penumbra(l.radius, near / nearest, dist), reach);
        if (next > 0.8 * reach) {
            break;
        }
        reach = next;
    }

    // Things at different distances throw penumbras of different widths, and
    // the widest (the lamp's own housing) may belong to something beside the
    // line to the lamp. So look at every width, each a quarter of the one
    // before: `found` has the mean width of what hides something there.
    var found: array<vec2<f32>, WIDTHS>;
    let widths = clamp(u32(ceil(0.5 * log2(reach / texel))) + 1u, 1u, WIDTHS);
    var any = false;
    for (var k = 0u; k < 8u * widths && reach > texel; k++) {
        let a = 2.3999632 * f32(k);
        let off = reach * exp2(-2.0 * f32(k / 8u)) * sqrt((f32(k % 8u) + 0.5) / 8.0);
        let m = on_map(l, axis + (b[0] * cos(a) + b[1] * sin(a)) * off);
        let at = vec2<i32>(clamp(m.uv * size, vec2<f32>(0.0), vec2<f32>(size - 1.0)));
        let wall = near / max(textureLoad(lamp_maps, at, m.layer, 0), 1e-9);
        if (wall < to_plane(m.way, n, h, far)) {
            let wide = min(penumbra(l.radius, wall * length(m.way), dist), reach);
            if (off <= wide + 1.5 * texel) {
                let w = clamp(u32(round(0.5 * log2(reach / max(wide, 1e-6)))), 0u, widths - 1u);
                found[w] += vec2<f32>(wide, 1.0);
                any = true;
            }
        }
    }
    if (!any) {
        found[0] = vec2<f32>(reach, 1.0);
    }
    var taps = 12u;
    for (var w = 0u; w < widths; w++) {
        if (found[w].x >= 2.0 * texel * found[w].y && found[w].y > 0.0) {
            taps = 32u;
        }
    }
    var lit = 0.0;
    for (var k = 0u; k < taps; k++) {
        // Each point of the lamp looks for what hides it: the line to it
        // passes what is at distance q from the lamp `penumbra(q)` off the
        // axis, so a nearer or farther thing there moves the look-up.
        let a = 2.3999632 * f32(k);
        let u = sqrt((f32(k) + 0.5) / f32(taps));
        let to = b[0] * (u * cos(a)) + b[1] * (u * sin(a));
        var open = 1.0;
        for (var w = 0u; w < widths; w++) {
            if (found[w].y == 0.0) {
                continue;
            }
            var off = max(found[w].x / found[w].y, 0.9 * texel);
            for (var step = 0; step < 3 && off >= 2.0 * texel; step++) {
                let m = on_map(l, axis + to * off);
                let at = vec2<i32>(clamp(m.uv * size, vec2<f32>(0.0), vec2<f32>(size - 1.0)));
                let wall = near / max(textureLoad(lamp_maps, at, m.layer, 0), 1e-9);
                if (wall >= to_plane(m.way, n, h, far)) {
                    break;
                }
                off = clamp(penumbra(l.radius, wall * length(m.way), dist), 0.9 * texel, reach);
            }
            let m = on_map(l, axis + to * off);
            let z = to_plane(m.way, n, h, far);
            open = min(open, textureSampleCompareLevel(lamp_maps, lamp_cmp, m.uv, m.layer, min(near / z, 1.0)));
        }
        lit += open;
    }
    return lit / f32(taps);
}

// What the lamps send from p toward wo: lobes l in the frame of the shading
// normal, v toward the eye there, ng the surface's own normal.
fn lamplight(c: Near, l: Lobes, v: vec3<f32>, p: vec3<f32>, ng: vec3<f32>) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    for (var u = 0u; u < lamp_count(); u++) {
        let seen = lamp_seen(c, u);
        if (seen.a <= 0.0) {
            continue;
        }
        let m = lamp_at(u);
        for (var k = 0u; k < m.count; k++) {
            let at = bulb_at(m.first + k);
            let d = at - p;
            let e = lamp_light(m, at, p);
            if (dot(d, ng) <= 0.0 || max(e.r, max(e.g, e.b)) <= 0.0) {
                continue;
            }
            var s = seen.a;
            if (m.map != NO_MAP) {
                s = lamp_shadow(m, u, at, p, ng);
            }
            if (s <= 0.0) {
                continue;
            }
            // A highlight is no sharper than the sphere it mirrors.
            let dist = length(d);
            let w = 0.5 * min(m.radius / dist, 1.0);
            var wide = l;
            wide.ax = sqrt(l.ax * l.ax + w * w);
            wide.ay = sqrt(l.ay * l.ay + w * w);
            wide.ac = sqrt(l.ac * l.ac + w * w);
            sum += eval_lobes(wide, v, to_local(l, d / dist)).rgb * e * seen.rgb * s;
        }
    }
    return sum;
}

// ── Shading ────────────────────────────────────────────────────────────

// The part of light a GGX lobe with reflectance f0 (f90 at grazing angles)
// reflects at cosine nv.
fn lobe_share(f0: vec3<f32>, f90: f32, nv: f32, r: f32) -> vec3<f32> {
    let t = textureSampleLevel(lut, lut_samp, lut_at(nv, r), 0.0).ba;
    return f0 * t.x + vec3<f32>(f90 * t.y);
}

// Radiance leaving a surface toward wo: ns its shading normal and ng its
// geometric one, both facing wo.
fn shade(p: vec3<f32>, ns: vec3<f32>, ng: vec3<f32>, near: Near, s: Surface, wo: vec3<f32>) -> vec3<f32> {
    var l = make_lobes(s, ns, wo);
    var v = to_local(l, wo);
    v.z = max(v.z, 1e-3);
    var c = s.emission;

    // The sun, light by light. Lobes are at least as wide as the lights are
    // apart, so a highlight shows a disc and not its samples.
    let count = u32(sun.info.x);
    if (count > 0u) {
        var wide = l;
        let w = 0.7 * sun.info.z;
        wide.ax = sqrt(l.ax * l.ax + w * w);
        wide.ay = sqrt(l.ay * l.ay + w * w);
        wide.ac = sqrt(l.ac * l.ac + w * w);
        see_sun(p, ng);
        var e = vec3<f32>(0.0);
        for (var i = 0u; i < count; i++) {
            if (sun_seen[i] > 0.0) {
                e += eval_lobes(wide, v, to_local(l, sun.dirs[i].xyz)).rgb * sun_seen[i];
            }
        }
        c += e * g.sun_radiance.rgb * (g.sun_radiance.w / f32(count));
    }

    c += lamplight(near, l, v, p, ng);

    // Everything else.
    let coat = l.clearcoat * fresnel_dielectric(v.z, 1.0 / 1.5);
    let diffuse = l.albedo * (1.0 - l.metallic) * (1.0 - fresnel_dielectric(v.z, l.eta));
    var body = diffuse * near.e / PI;
    let k = (s.ior - 1.0) / (s.ior + 1.0);
    let f0 = mix(vec3<f32>(k * k), l.albedo, l.metallic);
    let f90 = mix(clamp(50.0 * k * k, 0.0, 1.0), 1.0, l.metallic);
    let r = sqrt(sqrt(l.ax * l.ay));
    let share = lobe_share(f0, f90, v.z, r);
    if (max(share.r, max(share.g, share.b)) > 1e-4) {
        var seen = vec3<f32>(0.0);
        if (l.ay > 1.5 * l.ax) {
            // Brushed: the lobe is a fan across the streaks.
            let narrow = sqrt(l.ax);
            for (var i = 0; i < 5; i++) {
                let t = array<f32, 5>(-1.1, -0.45, 0.0, 0.45, 1.1)[i];
                let h = normalize(ns + l.b * (t * l.ay));
                let d = reflect(-wo, h);
                let up = dot(d, ng);
                seen += surroundings(near, normalize(d + ng * max(0.02 - up, 0.0)), narrow) * 0.2;
            }
        } else {
            // Rough lobes lean from the mirror direction to the normal.
            let a = r * r;
            let lean = (1.0 - a) * (sqrt(1.0 - a) + a);
            seen = surroundings(near, normalize(mix(ns, reflect(-wo, ns), lean)), r);
        }
        body += share * seen;
    }
    c += body * (1.0 - coat);
    if (l.clearcoat > 0.0) {
        let rc = sqrt(l.ac);
        c += lobe_share(vec3<f32>(0.04), 1.0, v.z, rc) * l.clearcoat
            * surroundings(near, reflect(-wo, ns), rc);
    }
    return c;
}

// ── Parts ──────────────────────────────────────────────────────────────

struct Out {
    @invariant @builtin(position) pos: vec4<f32>,
    // Centroid: a pixel the surface only grazes must not reach beyond its
    // edge, where there are no cells.
    @location(0) @interpolate(perspective, centroid) world: vec3<f32>,
    @location(1) @interpolate(perspective, centroid) normal: vec3<f32>,
    @location(2) @interpolate(perspective, centroid) local: vec3<f32>,
    @location(3) @interpolate(perspective, centroid) local_n: vec3<f32>,
    @location(4) @interpolate(flat) inst: u32,
};

@vertex
fn vs_part(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) inst: u32) -> Out {
    var o: Out;
    let w = instances[inst].to_world * vec4<f32>(p, 1.0);
    o.pos = view.view_proj * w;
    o.world = w.xyz;
    o.normal = (instances[inst].to_world * vec4<f32>(n, 0.0)).xyz;
    o.local = p;
    o.local_n = n;
    o.inst = inst;
    return o;
}

fn toward_eye(p: vec3<f32>) -> vec3<f32> {
    if (g.cam_origin.w > 0.5) {
        return normalize(g.cam_origin.xyz - p);
    }
    return g.cam_back.xyz;
}

struct Found {
    s: Surface,
    // Shading normal, and the interpolated one; both outward.
    n: vec3<f32>,
    side: vec3<f32>,
    hole: bool,
};

fn surface_here(in: Out) -> Found {
    let inst = instances[in.inst];
    let m = materials[inst.info.y];
    var o: Found;
    o.side = normalize(in.normal);
    // The flat normals, outward: a texture's projection picks a face by
    // them.
    var fw = normalize(cross(dpdx(in.world), dpdy(in.world)));
    fw = select(fw, -fw, dot(fw, in.normal) < 0.0);
    var fl = normalize(cross(dpdx(in.local), dpdy(in.local)));
    fl = select(fl, -fl, dot(fl, in.local_n) < 0.0);
    let at = tex_coord(tex_at(m, in.local, fl, in.world, fw).pt.uv);
    uv_dx = dpdx(at);
    uv_dy = dpdy(at);
    o.s = surface_at(m, in.local, inst.to_world);
    if (m.coat.y > 0.5) {
        // A pattern is finer than a pixel from some distance on: its mean
        // over the pixel.
        let dx = dpdx(in.local);
        let dy = dpdy(in.local);
        for (var i = 0; i < 8; i++) {
            let at = (vec2<f32>(f32(i), f32((i * 5) & 7)) - vec2<f32>(3.5)) / 8.0;
            let q = surface_at(m, in.local + dx * at.x + dy * at.y, inst.to_world);
            let w = 1.0 / f32(i + 1);
            o.s.albedo = mix(o.s.albedo, q.albedo, w);
            o.s.r_along = mix(o.s.r_along, q.r_along, w);
            o.s.r_across = mix(o.s.r_across, q.r_across, w);
        }
    }
    o.n = o.side;
    o.hole = false;
    if (m.tex0.x + m.tex0.y + m.tex0.z > 0.5) {
        if ((inst.info.w & 1u) != 0u) {
            o.hole = alpha_hole(m, in.local, fl, in.world, fw);
        }
        o.s = textured(o.s, m, in.local, fl, in.world, fw, in.local_n, o.side, inst.to_world, 0.0);
        if (o.s.bump.w > 0.5) {
            o.n = o.s.bump.xyz;
        }
    }
    return o;
}

fn step_nearer(n: vec3<f32>, wo: vec3<f32>, pixel: f32) {
    let t = wo - n * dot(wo, n);
    nearer = t * (pixel / max(length(t), 1e-6));
}

// `n` or its opposite, whichever faces wo; `ng` where neither does well.
fn facing(n: vec3<f32>, ng: vec3<f32>, wo: vec3<f32>) -> vec3<f32> {
    let m = select(-n, n, dot(n, wo) >= 0.0);
    return select(m, ng, dot(m, ng) <= 0.0);
}

@fragment
fn fs_part(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let f = surface_here(in);
    let pixel = length(fwidth(in.world));
    if (f.hole || removed(in.world)) {
        discard;
    }
    let wo = toward_eye(in.world);
    step_nearer(f.side, wo, pixel);
    let ng = select(-f.side, f.side, front);
    let n = facing(f.n, ng, wo);
    // An open sheet seen from behind takes the light of the side that faces
    // the eye, where there are cells. (Both sides of a card take the
    // front's. The back of a solid is never drawn.)
    var side = f.side;
    if (!front && view.flags.x != 0u && (instances[in.inst].info.w & 1u) == 0u && find_cell(in.world, ng, false).ok) {
        side = ng;
    }
    let inst = instances[in.inst];
    var p = in.world;
    var near: Near;
    if ((inst.info.w & 2u) != 0u) {
        // A card turned to the camera keeps the light of its place at rest.
        p = (inst.to_object * vec4<f32>(in.local, 1.0)).xyz;
        let m = normalize((inst.to_object * vec4<f32>(in.local_n, 0.0)).xyz);
        near = near_light(p, m, m, false);
    } else if ((inst.info.w & 4u) != 0u) {
        let o = near_finest(p, n, side);
        near = o.near;
        p += side * o.lift;
    } else {
        near = near_light(p, n, side, false);
    }
    return vec4<f32>(shade(p, n, ng, near, f.s, wo), 1.0);
}

// A back face, where it is the nearest surface, is seen through a cut: the
// cut face in front of it takes its place. Depth stays the back face's, so
// that the nearest surface decides, as it does for the tracer's rays.
@fragment
fn fs_cap(in: Out) -> @location(0) vec4<f32> {
    if (removed(in.world)) {
        discard;
    }
    let wo = toward_eye(in.world);
    var o = g.cam_origin.xyz;
    if (g.cam_origin.w < 0.5) {
        o = in.world + wo * dot(g.cam_origin.xyz - in.world, wo);
    }
    let far = dot(o - in.world, wo);
    let cap = cap_crossing(o, -wo, far);
    var s = ground_surface();
    s.albedo = materials[instances[in.inst].info.y].section.rgb;
    var p = in.world;
    var n = -normalize(in.normal);
    if (cap.w > 0.0) {
        p = o - wo * cap.w;
        n = cap.xyz;
    }
    // No cells on a cut face: it lies on the border of what was cut away,
    // open to the sky.
    return vec4<f32>(shade_open(p, n, s, wo), 1.0);
}

fn shade_open(p: vec3<f32>, n: vec3<f32>, s: Surface, wo: vec3<f32>) -> vec3<f32> {
    var e = open_irradiance(n) + sun_irradiance(p, n);
    for (var u = 0u; u < lamp_count(); u++) {
        let m = lamp_at(u);
        let d = m.mid - p;
        let c = dot(normalize(d), n);
        if (m.map != NO_MAP && c > 0.0) {
            e += lamp_light(m, m.mid, p) * (c * lamp_shadow(m, u, m.mid, p, n));
        }
    }
    return s.albedo * e / PI;
}

// Glass, roughly: what it reflects, over what lies behind it, dimmed but
// not bent.
@fragment
fn fs_glass(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let f = surface_here(in);
    let pixel = length(fwidth(in.world));
    if (removed(in.world)) {
        discard;
    }
    let wo = toward_eye(in.world);
    step_nearer(f.side, wo, pixel);
    let ng = select(-f.side, f.side, front);
    let n = facing(f.n, ng, wo);
    let c = max(dot(n, wo), 1e-3);
    let fr = fresnel_dielectric(c, 1.0 / f.s.ior);
    let near = near_light(in.world, n, f.side, false);
    let seen = surroundings(near, reflect(-wo, n), max(f.s.r_across, 0.05));
    let tint = lum(f.s.albedo);
    return vec4<f32>(seen * fr, (1.0 - fr) * sqrt(tint));
}

// ── Ground and backdrop ────────────────────────────────────────────────

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

// A square of ground large enough for every part, for depth only.
@vertex
fn vs_ground(@builtin(vertex_index) i: u32) -> @invariant @builtin(position) vec4<f32> {
    let c = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    )[i];
    return view.view_proj * vec4<f32>(view.square.xy + c * view.square.z, g.ground.w, 1.0);
}

// The pass has a colour target, so the pipeline needs an output; its write
// mask is empty.
@fragment
fn fs_ground() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

@fragment
fn fs_around(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let ndc = vec2<f32>(2.0 * at.x / f32(g.size.x) - 1.0, 1.0 - 2.0 * at.y / f32(g.size.y));
    let x = ndc.x * g.cam_right.w;
    let y = ndc.y * g.cam_up.w;
    var o = g.cam_origin.xyz;
    var d = -g.cam_back.xyz;
    if (g.cam_origin.w > 0.5) {
        d = normalize(d + g.cam_right.xyz * x + g.cam_up.xyz * y);
    } else {
        o += g.cam_right.xyz * x + g.cam_up.xyz * y;
    }
    let t = ground_hit(o, d);
    var p = o + d * min(t, 1e7);
    p.z = g.ground.w;
    let up = vec3<f32>(0.0, 0.0, 1.0);
    let id = mat4x4<f32>(
        vec4<f32>(1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
    );
    let own = (g.params.z & 128u) != 0u;
    let m = materials[select(0u, g.counts.y, own)];
    let uv = tex_coord(tex_at(m, p, up, p, up).pt.uv);
    uv_dx = dpdx(uv);
    uv_dy = dpdy(uv);
    if (t >= INF) {
        var c = backdrop(d);
        if (in_sun(d)) {
            c += g.sun_radiance.rgb;
        }
        return vec4<f32>(c, 1.0);
    }
    var s = ground_surface();
    var n = up;
    if (own) {
        s = surface_at(m, p, id);
        if (m.tex0.x + m.tex0.y + m.tex0.z > 0.5) {
            s = textured(s, m, p, up, p, up, up, up, id, 0.0);
            if (s.bump.w > 0.5) {
                n = s.bump.xyz;
            }
        }
    }
    var c = shade(p, n, up, near_light(p, n, up, true), s, -d);
    if (g.misc.y > 0.0) {
        c = mix(c, g.horizon.rgb, haze(t));
    }
    return vec4<f32>(c, 1.0);
}

// ── Shadow maps ────────────────────────────────────────────────────────

struct Cast {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) local: vec3<f32>,
    @location(2) local_n: vec3<f32>,
    @location(3) @interpolate(flat) inst: u32,
};

@vertex
fn vs_cast(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) inst: u32) -> Cast {
    var o: Cast;
    o.world = (instances[inst].to_world * vec4<f32>(p, 1.0)).xyz;
    let q = sun_uvz(layer.x, o.world);
    o.pos = vec4<f32>(2.0 * q.x - 1.0, 1.0 - 2.0 * q.y, q.z, 1.0);
    o.local = p;
    o.local_n = n;
    o.inst = inst;
    return o;
}

// The same for a lamp's map: depth is the near distance over the distance
// along the face's axis, which keeps its precision at any range.
@vertex
fn vs_cast_lamp(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) inst: u32) -> Cast {
    var o: Cast;
    o.world = (instances[inst].to_world * vec4<f32>(p, 1.0)).xyz;
    let l = lamp_at(layer.x);
    let f = lamp_face(l, layer.y);
    let v = o.world - l.mid;
    o.pos = vec4<f32>(vec2<f32>(dot(v, f.right), dot(v, f.up)) / f.tangent, lamp_near(layer.x), dot(v, f.ahead));
    o.local = p;
    o.local_n = n;
    o.inst = inst;
    return o;
}

// Only where something may be cut away or a texture has holes.
@fragment
fn fs_cast(in: Cast) {
    let inst = instances[in.inst];
    var fw = normalize(cross(dpdx(in.world), dpdy(in.world)));
    let out = (inst.to_world * vec4<f32>(in.local_n, 0.0)).xyz;
    fw = select(fw, -fw, dot(fw, out) < 0.0);
    let fl = (inst.to_object * vec4<f32>(fw, 0.0)).xyz;
    if (removed(in.world)) {
        discard;
    }
    if ((inst.info.w & 1u) != 0u && alpha_hole(materials[inst.info.y], in.local, fl, in.world, fw)) {
        discard;
    }
}

// ── The glowing spheres themselves ─────────────────────────────────────

struct Ball {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) at: vec3<f32>,
    // Radiance toward the eye; the radius drawn.
    @location(2) @interpolate(flat) light: vec4<f32>,
};

@vertex
fn vs_ball(@builtin(vertex_index) k: u32, @builtin(instance_index) i: u32) -> Ball {
    var o: Ball;
    let w = cache[9] + cache[cache[9] + 2u] + 4u * i;
    let l = lamp_at(cache[w + 3u]);
    let c = lamp_row(w).xyz;
    o.at = c;
    let back = toward_eye(c);
    var dist = 0.0;
    if (g.cam_origin.w > 0.5) {
        dist = distance(g.cam_origin.xyz, c);
    }
    if (l.part || l.radius <= 0.0 || (g.cam_origin.w > 0.5 && dist <= 1.01 * l.radius)) {
        o.pos = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        return o;
    }
    // At least a pixel wide; a smaller one is dimmed to what it covers.
    let pixel = 2.0 * g.cam_up.w / f32(g.size.y) * select(1.0, dist, g.cam_origin.w > 0.5);
    let r = max(l.radius, 0.6 * pixel);
    let share = l.radius / r;
    let e = lamp_light(l, c, c + back * max(l.radius, 1.0)) * max(l.radius, 1.0) * max(l.radius, 1.0);
    o.light = vec4<f32>(min(e / (PI * l.radius * l.radius), vec3<f32>(6e4)) * (share * share), r);
    // The outline is a little wider than the sphere, seen from close by.
    let wide = r / sqrt(max(1.0 - select(0.0, r * r / (dist * dist), dist > r), 0.02)) + pixel;
    let f = frame_of(back);
    // Two triangles: corners 0 1 2, 2 1 3.
    let corner = select(k, select(1u, 3u, k == 5u), k > 3u);
    let j = select(corner, 2u, k == 3u);
    let x = select(-1.0, 1.0, (j & 1u) != 0u);
    let y = select(-1.0, 1.0, j > 1u);
    o.world = c + (f[0] * x + f[1] * y) * wide;
    o.pos = view.view_proj * vec4<f32>(o.world, 1.0);
    let front = view.view_proj * vec4<f32>(c + back * l.radius, 1.0);
    o.pos.z = front.z / front.w * o.pos.w;
    return o;
}

// Added to what is there: a lamp does not hide what is behind it.
@fragment
fn fs_ball(in: Ball) -> @location(0) vec4<f32> {
    let back = toward_eye(in.world);
    let v = in.at - in.world;
    let off = length(v - back * dot(v, back));
    let pixel = length(fwidth(in.world)) * 0.7;
    return vec4<f32>(in.light.rgb * clamp((in.light.w - off) / pixel + 0.5, 0.0, 1.0), 0.0);
}
