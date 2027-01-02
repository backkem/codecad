// The presentation render: a progressive path tracer in one compute
// shader, on plain WebGPU (no ray-tracing extensions).
//
// Each invocation owns one pixel and adds `size.w` samples to that
// pixel's running sum in `accum`, one sample at a time, so the sum (and the
// image) is the same however the samples are split into passes. Sample `s`
// of pixel `p` draws its random numbers from PCG hashes of (p, s, seed)
// only: same scene, same samples, same seed, same bytes.
//
// Every decision a second backend must agree on (camera, environment,
// sun, materials and their patterns, exposure, tone curve) comes from
// cadview_core::scene3d and is mirrored here; the formulas are documented
// there. What is this backend's own: the two-level BVH, the BSDF sampling,
// next-event estimation of the sun with multiple importance sampling,
// Russian roulette and the clamp on indirect light.
//
// The scene, surfaces, rays, lobes and surroundings are shared with the
// realtime render (the `wgsl` folder, included before this file).

@group(0) @binding(7) var<storage, read_write> accum: array<vec4<f32>>;
// The denoiser's guides (flag 8), summed over samples, four per pixel:
// (albedo, luminance^2 of the sample), (normal, 1 if it hit), (position,
// footprint) with position and footprint counted only for hits, and the
// radiance of lights the camera saw directly (which the denoiser leaves
// alone; the luminance^2 is of the rest).
@group(0) @binding(8) var<storage, read_write> aux: array<vec4<f32>>;

// ── Textures ───────────────────────────────────────────────────────────

fn tex_sample(layer: f32, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    return textureSampleLevel(tex, tex_samp, tex_coord(uv), i32(layer - 0.5), lod);
}

// Mip level: the pixel's footprint over the size of a texel.
fn tex_lod(m: Mat, dist: f32) -> f32 {
    return max(log2(max(footprint(dist) / max(m.tex3.w, 1e-9), 1.0)), 0.0);
}

// ── Random numbers ─────────────────────────────────────────────────────

var<private> rng: u32;

fn rand() -> f32 {
    rng = pcg(rng);
    return f32(rng >> 8u) * (1.0 / 16777216.0);
}

// Sample a direction (local); returns it with w = 0 when sampling failed.
fn sample_lobes(l: Lobes, v: vec3<f32>) -> vec4<f32> {
    let u0 = rand();
    let u1 = rand();
    let u2 = rand();
    var w: vec3<f32>;
    if (u0 < l.p_coat) {
        let h = sample_vndf(v, l.ac, l.ac, u1, u2);
        w = reflect(-v, h);
    } else if ((u0 - l.p_coat) < (1.0 - l.p_coat) * l.p_spec) {
        let h = sample_vndf(v, l.ax, l.ay, u1, u2);
        w = reflect(-v, h);
    } else {
        // Cosine-weighted hemisphere.
        let r = sqrt(u1);
        let phi = 2.0 * PI * u2;
        w = vec3<f32>(r * cos(phi), r * sin(phi), sqrt(max(0.0, 1.0 - u1)));
    }
    if (w.z <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(w, 1.0);
}

fn power_heuristic(a: f32, b: f32) -> f32 {
    let a2 = a * a;
    let b2 = b * b;
    if (a2 + b2 <= 0.0) {
        return 0.0;
    }
    return a2 / (a2 + b2);
}

// A uniform direction in the sun's cone.
fn sample_sun() -> vec3<f32> {
    let c = g.sun_dir.w;
    let z = 1.0 - rand() * (1.0 - c);
    let r = sqrt(max(0.0, 1.0 - z * z));
    let phi = 2.0 * PI * rand();
    let n = g.sun_dir.xyz;
    let sg = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (sg + n.z);
    let bb = n.x * n.y * a;
    let t = vec3<f32>(1.0 + sg * n.x * n.x * a, sg * bb, -sg * n.x);
    let b = vec3<f32>(bb, sg + n.y * n.y * a, -n.y);
    return normalize(t * (r * cos(phi)) + b * (r * sin(phi)) + n * z);
}

// ── Lights (cadview_core::scene3d::FrameLight) and emitting parts ──────
//
// The light table: one entry per light (a point, a spot, a string of
// bulbs) and per emitting part. Entry i is data[b + 4i .. b + 4i + 3]:
//   0: centre (of the bounding sphere for a string or a part), w: radius
//      (the sphere's, or the bounding sphere's)
//   1: rgb radiant intensity per sphere along the axis (radiance for a
//      part), w: kind (0 point, 1 spot, 2 string, 3 part)
//   2: spot: axis, w: cos of the outer cone; string: x first bulb (from
//      the start of the table, as all indices here), y
//      bulbs (bitcast), z bulb radius; part: x first triangle, y
//      triangles (bitcast), z area
//   3: x: spot: cos of the inner cone, y: strength (luminance of the
//      intensity, times the bulbs or the area)
//
// Next-event estimation picks one entry with a probability proportional to
// strength / max(d^2, radius^2) at the shading point (an estimate of the
// irradiance it gives there), then one bulb of a string the same way and
// one triangle of a part by area, then a direction toward it. A ray that
// meets a light's sphere or an emitting part is weighted against that by
// the power heuristic, as for the sun.

fn light_count() -> u32 {
    return g.lights.x;
}

fn light_row(i: u32, r: u32) -> vec4<f32> {
    return data[g.lights.y + 4u * i + r];
}

fn light_kind(i: u32) -> u32 {
    return u32(light_row(i, 1u).w + 0.5);
}

// The spot fade at the direction from its centre c toward point x
// (cadview_core::scene3d::spot_falloff).
fn spot_at(i: u32, c: vec3<f32>, x: vec3<f32>) -> f32 {
    if (light_kind(i) != 1u) {
        return 1.0;
    }
    let r2 = light_row(i, 2u);
    let v = x - c;
    let l = length(v);
    if (l <= 0.0) {
        return 1.0;
    }
    return smoothstep(r2.w, light_row(i, 3u).x, dot(v / l, r2.xyz));
}

// The selection weight of entry i at x.
fn light_weight(i: u32, x: vec3<f32>) -> f32 {
    let r0 = light_row(i, 0u);
    let v = r0.xyz - x;
    let d2 = max(dot(v, v), max(r0.w * r0.w, 1e-12));
    return light_row(i, 3u).y * spot_at(i, r0.xyz, x) / d2;
}

fn light_weight_sum(x: vec3<f32>) -> f32 {
    var w = 0.0;
    for (var i = 0u; i < light_count(); i++) {
        w += light_weight(i, x);
    }
    return w;
}

// 1 - cos of the half-angle a sphere of radius^2 r2 subtends at distance^2
// d2, in a form that keeps its precision for small spheres far away.
fn cone_one_minus_cos(d2: f32, r2: f32) -> f32 {
    let s2 = r2 / d2;
    return s2 / (1.0 + sqrt(max(0.0, 1.0 - s2)));
}

// A sphere this small, seen from where it is seen, is taken as a point:
// sampled toward its centre (no weighting), never counted when a ray meets
// it. 1 - cos below this is beyond f32's resolution near 1.
const POINT_CONE: f32 = 2e-7;

// The bulb of a string picked at x: weights 1 / max(d^2, radius^2).
fn bulb_weight(p: vec3<f32>, x: vec3<f32>, r: f32) -> f32 {
    let v = p - x;
    return 1.0 / max(dot(v, v), max(r * r, 1e-12));
}

fn bulb_weight_sum(i: u32, x: vec3<f32>) -> f32 {
    let r2 = light_row(i, 2u);
    let first = g.lights.y + bitcast<u32>(r2.x);
    let n = bitcast<u32>(r2.y);
    var w = 0.0;
    for (var k = 0u; k < n; k++) {
        w += bulb_weight(data[first + k].xyz, x, r2.z);
    }
    return w;
}

// A direction in the cone around unit `n` with 1 - cos of its half-angle
// `omc`, uniform in solid angle.
fn sample_cone(n: vec3<f32>, omc: f32) -> vec3<f32> {
    let omz = rand() * omc;
    let z = 1.0 - omz;
    let r = sqrt(max(0.0, omz * (2.0 - omz)));
    let phi = 2.0 * PI * rand();
    let sg = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (sg + n.z);
    let bb = n.x * n.y * a;
    let t = vec3<f32>(1.0 + sg * n.x * n.x * a, sg * bb, -sg * n.x);
    let b = vec3<f32>(bb, sg + n.y * n.y * a, -n.y);
    return normalize(t * (r * cos(phi)) + b * (r * sin(phi)) + n * z);
}

// Entry distance of the ray (o, unit d) into the sphere (c, r), or INF; a
// ray starting inside does not meet it.
fn sphere_hit(o: vec3<f32>, d: vec3<f32>, c: vec3<f32>, r: f32) -> f32 {
    let oc = c - o;
    let b = dot(oc, d);
    let q = dot(oc, oc) - r * r;
    if (q <= 0.0) {
        return INF;
    }
    // r^2 minus the squared distance of the centre from the ray: precise
    // for a small sphere far away, where b^2 - q cancels.
    let perp = oc - d * b;
    let disc = r * r - dot(perp, perp);
    if (disc < 0.0 || b <= 0.0) {
        return INF;
    }
    // The nearer root, without cancellation: q / (b + sqrt(disc)).
    return q / (b + sqrt(disc));
}

// What next-event estimation of the lights adds at a surface: the light
// arriving at `origin` from one sampled light, times the BSDF.
struct LightSample {
    // Direction toward the light and the distance shadow rays go.
    wl: vec3<f32>,
    tmax: f32,
    // Radiance (or, for a point, irradiance per unit cosine) over pdf.
    value: vec3<f32>,
    // Solid-angle pdf for the power heuristic; 0: no weighting (a point).
    pdf: f32,
    ok: bool,
};

fn sample_light(x: vec3<f32>, w_sum: f32) -> LightSample {
    var ls: LightSample;
    ls.ok = false;
    let n = light_count();
    // Pick an entry.
    var u = rand() * w_sum;
    var i = n - 1u;
    var wi = 0.0;
    for (var k = 0u; k < n; k++) {
        wi = light_weight(k, x);
        if (u < wi) {
            i = k;
            break;
        }
        u -= wi;
    }
    wi = light_weight(i, x);
    if (wi <= 0.0) {
        return ls;
    }
    let p_sel = wi / w_sum;
    let kind = light_kind(i);
    let r1 = light_row(i, 1u);
    if (kind == 3u) {
        // An emitting part: a triangle by area, a uniform point on it.
        let r2 = light_row(i, 2u);
        let first = g.lights.y + bitcast<u32>(r2.x);
        let count = bitcast<u32>(r2.y);
        let ut = rand();
        var lo = 0u;
        var hi = count - 1u;
        loop {
            if (lo >= hi) {
                break;
            }
            let mid = (lo + hi) / 2u;
            if (ut < data[first + 3u * mid].w) {
                hi = mid;
            } else {
                lo = mid + 1u;
            }
        }
        let tri = first + 3u * lo;
        let p0 = data[tri].xyz;
        let e1 = data[tri + 1u].xyz;
        let e2 = data[tri + 2u].xyz;
        let su = sqrt(rand());
        let b1 = su * (1.0 - rand());
        let b2 = su - b1;
        let y = p0 + e1 * b1 + e2 * b2;
        if (clip_count() > 0u && removed(y)) {
            return ls;
        }
        let v = y - x;
        let d2 = dot(v, v);
        let dist = sqrt(d2);
        if (dist <= 0.0) {
            return ls;
        }
        ls.wl = v / dist;
        let nt = cross(e1, e2);
        let cl = abs(dot(nt, ls.wl)) / max(length(nt), 1e-30);
        if (cl < 1e-6) {
            return ls;
        }
        ls.pdf = p_sel * d2 / (r2.z * cl);
        ls.value = r1.rgb / ls.pdf;
        // Stop short of the triangle itself.
        ls.tmax = dist * (1.0 - 1e-4);
        ls.ok = true;
        return ls;
    }
    // A sphere: the light's own, or one bulb of a string.
    var c = light_row(i, 0u).xyz;
    var r = light_row(i, 0u).w;
    var p_b = 1.0;
    if (kind == 2u) {
        let r2 = light_row(i, 2u);
        let first = g.lights.y + bitcast<u32>(r2.x);
        let nb = bitcast<u32>(r2.y);
        r = r2.z;
        let bw = bulb_weight_sum(i, x);
        var ub = rand() * bw;
        var b = nb - 1u;
        for (var k = 0u; k < nb; k++) {
            let w = bulb_weight(data[first + k].xyz, x, r);
            if (ub < w) {
                b = k;
                break;
            }
            ub -= w;
        }
        c = data[first + b].xyz;
        p_b = bulb_weight(c, x, r) / bw;
    }
    let f = spot_at(i, c, x);
    if (f <= 0.0) {
        return ls;
    }
    let v = c - x;
    let d2 = dot(v, v);
    let r2s = r * r;
    let omc = select(0.0, cone_one_minus_cos(d2, r2s), d2 > r2s && r > 0.0);
    if (omc < POINT_CONE) {
        // A point (or x inside the sphere): toward the centre, the inverse
        // square law, no weighting.
        let dist = sqrt(d2);
        if (dist <= 0.0) {
            return ls;
        }
        ls.wl = v / dist;
        ls.tmax = dist;
        ls.value = r1.rgb * f / (max(d2, r2s) * p_sel * p_b);
        ls.pdf = 0.0;
        ls.ok = true;
        return ls;
    }
    let dist_c = sqrt(d2);
    ls.wl = sample_cone(v / dist_c, omc);
    let th = sphere_hit(x, ls.wl, c, r);
    ls.tmax = select(dist_c, th, th < INF);
    // Radiance of the sphere: intensity over its projected area.
    let radiance_l = r1.rgb * f / (PI * r2s);
    ls.pdf = p_sel * p_b / (2.0 * PI * omc);
    ls.value = radiance_l / ls.pdf;
    ls.ok = true;
    return ls;
}

// The light-sampling pdf (solid angle) at x of the sphere (c, r) of entry
// i, bulb weight p_b, given the sum of weights at x; 0 where light sampling
// treats it as a point (then a ray that meets it adds nothing).
fn sphere_light_pdf(i: u32, x: vec3<f32>, w_sum: f32, c: vec3<f32>, r: f32, p_b: f32) -> f32 {
    let v = c - x;
    let d2 = dot(v, v);
    let r2s = r * r;
    let omc = select(0.0, cone_one_minus_cos(d2, r2s), d2 > r2s && r > 0.0);
    if (omc < POINT_CONE || w_sum <= 0.0) {
        return 0.0;
    }
    return light_weight(i, x) / w_sum * p_b / (2.0 * PI * omc);
}

// Light from the lights' spheres a ray (o, d) passes before distance tmax,
// each weighted against light sampling at o (prev_pdf: the BSDF's pdf of
// d, 0 for the camera or a delta event; w_sum: the weights' sum at o).
fn spheres_seen(o: vec3<f32>, d: vec3<f32>, tmax: f32, prev_pdf: f32, w_sum: f32) -> vec3<f32> {
    var c_out = vec3<f32>(0.0);
    for (var i = 0u; i < light_count(); i++) {
        let kind = light_kind(i);
        if (kind == 3u) {
            continue;
        }
        let r0 = light_row(i, 0u);
        let r1 = light_row(i, 1u);
        if (kind == 2u) {
            if (sphere_hit(o, d, r0.xyz, r0.w) >= tmax && dot(r0.xyz - o, r0.xyz - o) > r0.w * r0.w) {
                continue;
            }
            let r2 = light_row(i, 2u);
            let first = g.lights.y + bitcast<u32>(r2.x);
            let nb = bitcast<u32>(r2.y);
            let rb = r2.z;
            if (rb <= 0.0) {
                continue;
            }
            var bw = -1.0;
            for (var k = 0u; k < nb; k++) {
                let c = data[first + k].xyz;
                if (sphere_hit(o, d, c, rb) >= tmax) {
                    continue;
                }
                var wgt = 1.0;
                if (prev_pdf > 0.0) {
                    if (bw < 0.0) {
                        bw = bulb_weight_sum(i, o);
                    }
                    let pl = sphere_light_pdf(i, o, w_sum, c, rb, bulb_weight(c, o, rb) / bw);
                    if (pl <= 0.0) {
                        continue;
                    }
                    wgt = power_heuristic(prev_pdf, pl);
                }
                c_out += r1.rgb / (PI * rb * rb) * wgt;
            }
            continue;
        }
        let r = r0.w;
        if (r <= 0.0 || sphere_hit(o, d, r0.xyz, r) >= tmax) {
            continue;
        }
        let f = spot_at(i, r0.xyz, o);
        if (f <= 0.0) {
            continue;
        }
        var wgt = 1.0;
        if (prev_pdf > 0.0) {
            let pl = sphere_light_pdf(i, o, w_sum, r0.xyz, r, 1.0);
            if (pl <= 0.0) {
                continue;
            }
            wgt = power_heuristic(prev_pdf, pl);
        }
        c_out += r1.rgb * f / (PI * r * r) * wgt;
    }
    return c_out;
}

// The light-sampling pdf (solid angle) at x of the point a ray (from x,
// direction d) met at distance t on emitting entry i, its geometric normal
// ng.
fn emitter_pdf(i: u32, x: vec3<f32>, w_sum: f32, d: vec3<f32>, t: f32, ng: vec3<f32>) -> f32 {
    let cl = abs(dot(ng, d));
    if (w_sum <= 0.0 || cl < 1e-6) {
        return 0.0;
    }
    let area = light_row(i, 2u).z;
    return light_weight(i, x) / w_sum * t * t / (area * cl);
}

// ── Paths ──────────────────────────────────────────────────────────────

var<private> radiance: vec3<f32>;
// What of `radiance` is lights' spheres seen directly by the camera.
var<private> direct_light: vec3<f32>;

// Add a contribution reached after `bounces` scattering events. Light
// after two or more (indirect light) is clamped in luminance, which is
// where fireflies come from (a rare path to the sun through glass or off
// glossy metal); direct light and what the camera sees are never clamped.
fn add(c: vec3<f32>, bounces: u32) {
    var v = max(c, vec3<f32>(0.0));
    let cl = g.misc.x;
    if (bounces >= 2u && cl > 0.0) {
        let y = lum(v);
        if (y > cl) {
            v = v * (cl / y);
        }
    }
    radiance += v;
}

fn camera_ray(px: vec2<f32>) -> array<vec3<f32>, 2> {
    let w = f32(g.size.x);
    let h = f32(g.size.y);
    let ndc = vec2<f32>(2.0 * px.x / w - 1.0, 1.0 - 2.0 * px.y / h);
    let x = ndc.x * g.cam_right.w;
    let y = ndc.y * g.cam_up.w;
    if (g.cam_origin.w > 0.5) {
        let d = normalize(-g.cam_back.xyz + g.cam_right.xyz * x + g.cam_up.xyz * y);
        return array<vec3<f32>, 2>(g.cam_origin.xyz, d);
    }
    let o = g.cam_origin.xyz + g.cam_right.xyz * x + g.cam_up.xyz * y;
    return array<vec3<f32>, 2>(o, -g.cam_back.xyz);
}

// ── Portals: where the dome's light comes into an interior ─────────────

fn portal_count() -> u32 {
    if ((g.params.z & 32u) == 0u) {
        return 0u;
    }
    return g.portal_count.x;
}

// Solid-angle pdf of portal sampling producing direction d from o: one
// portal chosen uniformly, then a uniform point on it.
fn portal_pdf(o: vec3<f32>, d: vec3<f32>) -> f32 {
    let np = portal_count();
    var pdf = 0.0;
    for (var k = 0u; k < np; k++) {
        let q = g.portals[3u * k];
        let u = g.portals[3u * k + 1u].xyz;
        let v = g.portals[3u * k + 2u].xyz;
        let nrm = cross(u, v);
        let area = q.w;
        let den = dot(nrm, d);
        if (abs(den) < 1e-12) {
            continue;
        }
        let t = dot(nrm, q.xyz - o) / den;
        if (t <= 0.0) {
            continue;
        }
        let x = o + d * t - q.xyz;
        let a = dot(x, u) / dot(u, u);
        let b = dot(x, v) / dot(v, v);
        if (a < 0.0 || a > 1.0 || b < 0.0 || b > 1.0) {
            continue;
        }
        let cosl = abs(den) / length(nrm);
        pdf += t * t / (area * cosl);
    }
    return pdf / f32(max(np, 1u));
}

// ── Shadows through glass ──────────────────────────────────────────────

// How much of the sun reaches o along d: 0 behind anything opaque or the
// ground; through glass (and other transmissive surfaces) the share each
// crossing lets through, `transmission (1 - F)` with F the Fresnel
// reflectance of air to glass at that angle, times the tint on the way in.
// The ray is not bent. So a thin glass wall casts the faint shadow it
// should, but the focused caustic of a thick glass body is not drawn
// (plain path tracing finds it only by rare paths, which the clamp on
// indirect light mostly removed anyway). w: 1 if the ray crossed glass.
fn sun_shadow(o_in: vec3<f32>, d: vec3<f32>) -> vec4<f32> {
    return shadow_to(o_in, d, INF);
}

// ── Guides for the denoiser ────────────────────────────────────────────

var<private> aux_albedo: vec3<f32>;
var<private> aux_normal: vec3<f32>;
var<private> aux_pos: vec3<f32>;
var<private> aux_fp: f32;
var<private> aux_hit: f32;

// World size of one pixel at path length `len` from the camera.
fn footprint(len: f32) -> f32 {
    let k = 2.0 * g.cam_up.w / f32(g.size.y);
    if (g.cam_origin.w > 0.5) {
        return len * k;
    }
    return k;
}

// The guides of one sample, from its first hit `h` of the camera ray
// (o, d): albedo, normal and position of the first surface that is not a
// mirror or clear glass. Through those it follows the mirror direction or
// the refraction (deterministically, no random numbers), tinting the albedo,
// so what is seen in them keeps its edges. Uses no random numbers, so the
// image does not change when the guides are recorded.
fn record_aux(o_in: vec3<f32>, d_in: vec3<f32>, h_in: HitInfo) {
    var o = o_in;
    var d = d_in;
    var h = h_in;
    var tint = vec3<f32>(1.0);
    var len = 0.0;
    var first_n = vec3<f32>(0.0);
    var first_p = vec3<f32>(0.0);
    var first_fp = 0.0;
    for (var k = 0u; k < 4u; k++) {
        if (h.kind == 0u) {
            aux_albedo = tint;
            if (k > 0u) {
                // Seen in a mirror or through glass: the dome. Keep the
                // first surface's normal and place.
                aux_normal = first_n;
                aux_pos = first_p;
                aux_fp = first_fp;
                aux_hit = 1.0;
            }
            return;
        }
        len += h.t;
        let s = h.s;
        let entering = dot(h.ng, d) < 0.0;
        let ngo = select(-h.ng, h.ng, entering);
        var ns = select(-h.n, h.n, dot(h.n, -d) >= 0.0);
        if (dot(ns, ngo) <= 0.0) {
            ns = ngo;
        }
        if (k == 0u) {
            first_n = ns;
            first_p = h.p;
            first_fp = footprint(len);
        }
        let glass = s.transmission * (1.0 - s.metallic) >= 0.5 && s.r_across < 0.1;
        let mirror = s.metallic >= 0.5 && s.transmission < 0.5 && max(s.r_along, s.r_across) < 0.32;
        if (!(glass || mirror) || k == 3u) {
            var a = s.albedo;
            if (any(s.emission > vec3<f32>(0.0))) {
                a = vec3<f32>(1.0);
            }
            aux_albedo = tint * a;
            aux_normal = ns;
            aux_pos = h.p;
            aux_fp = footprint(len);
            aux_hit = 1.0;
            return;
        }
        var wi: vec3<f32>;
        if (glass) {
            let eta = select(s.ior, 1.0 / s.ior, entering);
            wi = refract(d, ns, eta);
            if (dot(wi, wi) < 1e-12 || dot(wi, ngo) >= 0.0) {
                wi = reflect(d, ns);
                o = offset_ray(h.p, ngo);
            } else {
                if (entering) {
                    tint *= s.albedo;
                }
                o = offset_ray(h.p, -ngo);
            }
        } else {
            wi = reflect(d, ns);
            tint *= s.albedo;
            o = offset_ray(h.p, ngo);
        }
        d = wi;
        h = find_hit(o, d);
    }
}

fn trace_path(px: vec2<f32>) {
    let ray = camera_ray(px);
    var o = ray[0];
    var d = ray[1];
    var throughput = vec3<f32>(1.0);
    // Pdf of the BSDF sample that made this ray (0: a delta event or the
    // camera), for weighting a sun it hits against sun sampling.
    var prev_pdf = 0.0;
    // Since the last surface that sampled the sun (`armed`), only
    // refractions through glass: the sun seen at the end of such a chain
    // was already counted by that surface's shadow ray, which passes
    // through glass.
    var armed = false;
    var through_glass = false;
    // The sum of the light table's weights where the BSDF sample that made
    // this ray was drawn (for weighting a light the ray meets).
    var prev_w = 0.0;
    let lit = light_count() > 0u;
    let max_bounces = g.params.y;
    ray_len = 0.0;
    for (var bounce = 0u; bounce <= max_bounces; bounce++) {
        let h = find_hit(o, d);
        ray_len += select(h.t, 0.0, h.kind == 0u);
        if (bounce == 0u && (g.params.z & 8u) != 0u) {
            record_aux(o, d, h);
        }
        if (lit && !through_glass) {
            // The lights' spheres in front of what the ray hit. Seen at the
            // end of a chain of refractions from a surface that sampled the
            // lights, they were counted by its shadow ray (as for the sun).
            let t_end = select(h.t, INF, h.kind == 0u);
            let seen = throughput * spheres_seen(o, d, t_end, prev_pdf, prev_w);
            add(seen, bounce);
            if (bounce == 0u) {
                direct_light += max(seen, vec3<f32>(0.0));
            }
        }
        if (h.kind == 0u) {
            var c = dome(d);
            if (prev_pdf == 0.0) {
                c = backdrop(d);
            } else if (portal_count() > 0u) {
                c *= power_heuristic(prev_pdf, portal_pdf(o, d));
            }
            if (in_sun(d) && !through_glass) {
                var w = 1.0;
                if (prev_pdf > 0.0) {
                    w = power_heuristic(prev_pdf, 1.0 / g.sun_radiance.w);
                }
                c += g.sun_radiance.rgb * w;
            }
            add(throughput * c, bounce);
            return;
        }
        let p = h.p;
        let n = h.n;
        let ng = h.ng;
        let s = h.s;
        if (h.kind == 2u && prev_pdf == 0.0 && g.misc.y > 0.0) {
            // Aerial haze on the ground seen directly: it fades into the
            // horizon colour with distance (Environment::haze).
            let f = haze(h.t);
            add(throughput * g.horizon.rgb * f, bounce);
            throughput *= 1.0 - f;
        }
        let wo = -d;
        let entering = dot(ng, d) < 0.0;
        // Normals facing the side the ray came from.
        let ngo = select(-ng, ng, entering);
        var ns = select(-n, n, dot(n, wo) >= 0.0);
        if (dot(ns, ngo) <= 0.0) {
            ns = ngo;
        }
        if (h.emitter > 0u) {
            // An emitting part, also sampled directly: weighted (see
            // `spheres_seen` for the chain through glass).
            if (!through_glass) {
                var wgt = 1.0;
                if (prev_pdf > 0.0) {
                    wgt = power_heuristic(prev_pdf, emitter_pdf(h.emitter - 1u, o, prev_w, d, h.t, ng));
                }
                add(throughput * s.emission * wgt, bounce);
            }
        } else {
            add(throughput * s.emission, bounce);
        }
        if (bounce == max_bounces) {
            return;
        }

        // Glass: Fresnel picks reflection or refraction; a delta event.
        // Rough glass picks a microfacet normal first (visible normals).
        // Single scattering on the microfacets would lose the light they
        // shadow and the light a facet sends to the wrong side of the
        // surface (31 % of a white sphere's light in the furnace at
        // roughness 0.6). Light that is not lost scatters again on the
        // microsurface and leaves, so here a facet that sends light the
        // wrong way is drawn again (up to four times) and no shadowing
        // weight is applied: every path goes on with its energy, along the
        // single-scattering lobe. The lobe's shape at grazing angles is
        // approximate; its energy is right.
        if (rand() < s.transmission * (1.0 - s.metallic)) {
            let eta = select(s.ior, 1.0 / s.ior, entering);
            let a = alpha_of(s.r_across);
            let rough = s.r_across > 0.03;
            var tl: Lobes;
            tl.n = ns;
            var tt = vec3<f32>(1.0, 0.0, 0.0);
            if (abs(ns.x) > 0.9) {
                tt = vec3<f32>(0.0, 1.0, 0.0);
            }
            tl.t = normalize(tt - ns * dot(tt, ns));
            tl.b = cross(ns, tl.t);
            var wi: vec3<f32>;
            var through = false;
            var valid = false;
            for (var tries = 0u; tries < 4u; tries++) {
                var mn = ns;
                if (rough) {
                    let hl = sample_vndf(to_local(tl, wo), a, a, rand(), rand());
                    mn = tl.t * hl.x + tl.b * hl.y + ns * hl.z;
                }
                let fr = fresnel_dielectric(dot(wo, mn), eta);
                through = false;
                if (rand() < fr) {
                    wi = reflect(d, mn);
                } else {
                    wi = refract(d, mn, eta);
                    if (dot(wi, wi) < 1e-12) {
                        wi = reflect(d, mn);
                    } else {
                        through = true;
                    }
                }
                valid = select(dot(wi, ngo) > 0.0, dot(wi, ngo) < 0.0, through);
                if (valid || !rough) {
                    break;
                }
            }
            if (!valid) {
                return;
            }
            if (through) {
                if (entering) {
                    throughput *= s.albedo;
                }
                o = offset_ray(p, -ngo);
                through_glass = through_glass || armed;
            } else {
                o = offset_ray(p, ngo);
                armed = false;
                through_glass = false;
            }
            d = wi;
            prev_pdf = 0.0;
        } else {
            let lobes = make_lobes(s, ns, wo);
            let vl = to_local(lobes, wo);
            let origin = offset_ray(p, ngo);
            // Next-event estimation of the sun, weighted against BSDF
            // sampling by the power heuristic. A shadow ray passes through
            // glass (see `sun_shadow`); light that reached the sun that way
            // is counted here only, with weight 1.
            if ((g.params.z & 2u) != 0u) {
                let wl = sample_sun();
                if (dot(wl, ngo) > 0.0 && dot(wl, ns) > 0.0) {
                    let sh = sun_shadow(origin, wl);
                    if (any(sh.rgb > vec3<f32>(0.0))) {
                        let e = eval_lobes(lobes, vl, to_local(lobes, wl));
                        let pl = 1.0 / g.sun_radiance.w;
                        let wgt = select(power_heuristic(pl, e.w), 1.0, sh.w > 0.0);
                        add(throughput * e.rgb * sh.rgb * g.sun_radiance.rgb * (wgt / pl), bounce + 1u);
                    }
                }
            }
            armed = true;
            through_glass = false;
            // Next-event estimation of the dome through the portals, if the
            // scene names any (an interior lit through its windows).
            let np = portal_count();
            if (np > 0u) {
                let k = min(u32(rand() * f32(np)), np - 1u);
                let q = g.portals[3u * k];
                let u = g.portals[3u * k + 1u].xyz;
                let v = g.portals[3u * k + 2u].xyz;
                let x = q.xyz + u * rand() + v * rand();
                let dv = x - origin;
                let wl = normalize(dv);
                if (dot(wl, ngo) > 0.0 && dot(wl, ns) > 0.0) {
                    let pl = portal_pdf(origin, wl);
                    let blocked = pl <= 0.0
                        || trace_scene(origin, wl, INF, true).inst != 0xffffffffu
                        || ground_hit(origin, wl) < INF;
                    if (!blocked) {
                        let e = eval_lobes(lobes, vl, to_local(lobes, wl));
                        let wgt = power_heuristic(pl, e.w);
                        add(throughput * e.rgb * dome(wl) * (wgt / pl), bounce + 1u);
                    }
                }
            }
            // Next-event estimation of the lights and emitting parts. Shadow
            // rays stop at every part (a lamp's own housing included) and
            // pass through glass, tinted, as the sun's do.
            prev_w = 0.0;
            if (lit) {
                let wsum = light_weight_sum(origin);
                prev_w = wsum;
                if (wsum > 0.0) {
                    let ls = sample_light(origin, wsum);
                    if (ls.ok && dot(ls.wl, ngo) > 0.0 && dot(ls.wl, ns) > 0.0) {
                        let sh = shadow_to(origin, ls.wl, ls.tmax);
                        if (any(sh.rgb > vec3<f32>(0.0))) {
                            let e = eval_lobes(lobes, vl, to_local(lobes, ls.wl));
                            var wgt = 1.0;
                            if (ls.pdf > 0.0 && sh.w == 0.0) {
                                wgt = power_heuristic(ls.pdf, e.w);
                            }
                            add(throughput * e.rgb * sh.rgb * ls.value * wgt, bounce + 1u);
                        }
                    }
                }
            }
            let smp = sample_lobes(lobes, vl);
            if (smp.w == 0.0) {
                return;
            }
            let e = eval_lobes(lobes, vl, smp.xyz);
            if (e.w <= 0.0) {
                return;
            }
            let wi = lobes.t * smp.x + lobes.b * smp.y + lobes.n * smp.z;
            if (dot(wi, ngo) <= 0.0) {
                return;
            }
            throughput *= e.rgb / e.w;
            prev_pdf = e.w;
            o = origin;
            d = wi;
        }
        // Russian roulette from the fourth bounce on.
        if (bounce >= 3u) {
            let q = min(max(throughput.r, max(throughput.g, throughput.b)), 0.95);
            if (rand() >= q) {
                return;
            }
            throughput /= q;
        }
    }
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= g.size.x || id.y >= g.size.y) {
        return;
    }
    let pixel = id.y * g.size.x + id.x;
    var sum = accum[pixel];
    let guides = (g.params.z & 8u) != 0u;
    var a0 = vec4<f32>(0.0);
    var a1 = vec4<f32>(0.0);
    var a2 = vec4<f32>(0.0);
    var a3 = vec4<f32>(0.0);
    if (guides) {
        a0 = aux[4u * pixel];
        a1 = aux[4u * pixel + 1u];
        a2 = aux[4u * pixel + 2u];
        a3 = aux[4u * pixel + 3u];
    }
    let seed = pcg(g.params.x);
    let tol = g.misc.z;
    for (var k = 0u; k < g.size.w; k++) {
        let sample = g.size.z + k;
        // Adaptive sampling: a pixel stops once the standard error of its
        // mean luminance, as the display shows it (exposed, through the sRGB
        // curve's slope at the mean; the tone curve only compresses), is
        // within `tol` 8-bit levels. Decided before each sample from the
        // pixel's own sums, so the image does not depend on how the samples
        // are split into passes.
        if (tol > 0.0 && sum.w >= f32(g.counts.z)) {
            let n = sum.w;
            let m = lum(sum.rgb) / n;
            let v = max(a3.w / n - m * m, 0.0);
            let x = max(m * g.misc.w, 0.0031308);
            let slope = 1.055 / 2.4 * pow(x, -0.5833333);
            if (255.0 * slope * g.misc.w * sqrt(v / n) <= tol) {
                break;
            }
        }
        rng = pcg(pixel ^ pcg(sample ^ seed));
        radiance = vec3<f32>(0.0);
        direct_light = vec3<f32>(0.0);
        aux_albedo = vec3<f32>(1.0);
        aux_normal = vec3<f32>(0.0);
        aux_pos = vec3<f32>(0.0);
        aux_fp = 0.0;
        aux_hit = 0.0;
        let px = vec2<f32>(f32(id.x) + rand(), f32(id.y) + rand());
        trace_path(px);
        // A sample that went wrong (not finite) counts as black.
        let ok = all(radiance == radiance) && all(abs(radiance) < vec3<f32>(1e30));
        let r = select(vec3<f32>(0.0), radiance, ok);
        sum += vec4<f32>(r, 1.0);
        if (guides) {
            let dl = select(vec3<f32>(0.0), min(direct_light, r), ok);
            let l = lum(r - dl);
            a0 += vec4<f32>(aux_albedo, l * l);
            a1 += vec4<f32>(aux_normal, aux_hit);
            a2 += vec4<f32>(aux_pos * aux_hit, aux_fp * aux_hit);
            // w: the second moment of luminance, for adaptive sampling.
            let lr = lum(r);
            a3 += vec4<f32>(dl, lr * lr);
        }
    }
    accum[pixel] = sum;
    if (guides) {
        aux[4u * pixel] = a0;
        aux[4u * pixel + 1u] = a1;
        aux[4u * pixel + 2u] = a2;
        aux[4u * pixel + 3u] = a3;
    }
}
