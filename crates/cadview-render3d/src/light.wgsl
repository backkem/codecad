// The realtime render's cached light: what reaches each node of the light
// cells (light_cells.rs) from the sky and by bouncing between surfaces.
//
// `trace_links` sends RAYS rays from every node over its hemisphere, equal
// solid angles in a 16 x 16 grid, and writes down what each one meets: the
// open sky (nothing is stored but that), the nearest node of the surface it
// hits, or a cut face. That needs the hierarchy, and is done once per scene.
//
// Light then moves along those links without tracing: `sun_nodes` finds the
// direct light at every node, the sun's from the shadow maps, `bounce` lets every
// node gather what the surfaces it sees send back (a few rounds, on every
// fourth ray), and `gather` adds up all rays: irradiance, and the radiance
// from 16 parts of the hemisphere for reflections. `average` joins each node
// with its neighbours, which sent other directions, into the result. Buffer
// passes only, so a light that turns with the camera costs no rays.
//
// The lamps (`wgsl/lamps.wgsl`) are seen from every node by rays of their
// own, once: a bulb is far too small for the 256. So are large emitting
// parts, whose light is then left out of the links that meet them.

@group(1) @binding(0) var<storage, read> cache: array<u32>;
// Per node link_words(): the links, then albedo (rgb packed 10 bits each),
// emission, emission that `emitters_at` samples, irradiance from those
// parts (rgb9e5 each), then per lamp what `see_lamp` found (rgba8).
@group(1) @binding(1) var<storage, read_write> links: array<u32>;
// Per node two radiosities over pi (previous and next round; w 0 for a node
// inside a part), and what the sun and its own emission make of it.
@group(1) @binding(2) var<storage, read_write> state: array<vec4<f32>>;
// Per node: irradiance (rgb; w 1, or 0 for a node inside a part), then the
// mean radiance in 16 parts of the hemisphere, and what it would be in the
// open (rgb9e5).
@group(1) @binding(3) var<storage, read_write> result: array<vec4<u32>>;
struct Pass {
    // First node, nodes, round.
    range: vec4<u32>,
};
@group(1) @binding(4) var<uniform> job: Pass;
@group(1) @binding(5) var<uniform> sun: Sun;
@group(1) @binding(6) var shadow_maps: texture_depth_2d_array;
@group(1) @binding(7) var shadow_cmp: sampler_comparison;
@group(1) @binding(8) var<uniform> open_sky: OpenSky;
// What `gather` found for each node: the first nine rows of `result`, but
// with the light of stray rays apart, in a tenth.
@group(1) @binding(9) var<storage, read_write> gathered: array<vec4<u32>>;

const SIDE: u32 = 16u;
const RAYS: u32 = 256u;
const LINK_HEAD: u32 = 260u;
const GATHER_ROWS: u32 = 10u;

fn link_words() -> u32 {
    return LINK_HEAD + lamp_count();
}

// What a link leads to, in its top two bits: the sky; a node (index in the
// rest); the open ground beyond the cells; something without a node (a cut
// face: clip plane in bits 24 to 25, material below; or nothing: black).
const TO_NODE: u32 = 0x40000000u;
const TO_GROUND: u32 = 0x80000000u;
const TO_CUT: u32 = 0xc0000000u;
const TO_BLACK: u32 = 0xffffffffu;
// On a link to a node of a large emitting part: what it emits counts for
// reflections (SHOWS), and for the irradiance too (LIGHTS) where it is not
// sampled.
const LIGHTS: u32 = 0x20000000u;
const SHOWS: u32 = 0x10000000u;
const NODE_BITS: u32 = 0x0fffffffu;

fn tex_sample(layer: f32, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    return textureSampleLevel(tex, tex_samp, tex_coord(uv), i32(layer - 0.5), lod);
}

// A node stands for its surroundings: the image's mean colour.
fn tex_lod(m: Mat, dist: f32) -> f32 {
    return 16.0;
}

// The equal-area map from the unit square to the hemisphere about +Z
// (Shirley and Chiu's concentric disc, lifted so that solid angle follows
// area).
fn square_to_hemisphere(u: vec2<f32>) -> vec3<f32> {
    let a = 2.0 * u - vec2<f32>(1.0);
    var r = 0.0;
    var phi = 0.0;
    if (abs(a.x) > abs(a.y)) {
        r = a.x;
        phi = 0.25 * PI * a.y / a.x;
    } else if (a.y != 0.0) {
        r = a.y;
        phi = 0.5 * PI - 0.25 * PI * a.x / a.y;
    }
    let k = r * sqrt(max(2.0 - r * r, 0.0));
    return vec3<f32>(k * cos(phi), k * sin(phi), 1.0 - r * r);
}

// Ray `ray` of set `places`: one of 3 x 3 places in its stratum, so that nine
// neighbours together send a grid of 48 x 48.
fn ray_dir(ray: u32, places: u32, n: vec3<f32>) -> vec3<f32> {
    let at = (vec2<f32>(f32(places % 3u), f32(places / 3u)) + vec2<f32>(0.5)) / 3.0;
    let c = (vec2<f32>(f32(ray % SIDE), f32(ray / SIDE)) + at) / f32(SIDE);
    let d = square_to_hemisphere(c);
    let f = frame_of(n);
    return f[0] * d.x + f[1] * d.y + n * d.z;
}

fn pack_albedo(c: vec3<f32>) -> u32 {
    let q = vec3<u32>(round(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * 1023.0));
    return q.x | (q.y << 10u) | (q.z << 20u);
}

fn unpack_albedo(w: u32) -> vec3<f32> {
    return vec3<f32>(vec3<u32>(w, w >> 10u, w >> 20u) & vec3<u32>(1023u)) / 1023.0;
}

// The mean over the hemisphere of the light one GGX reflection at roughness
// r sends back, for Schlick reflectance f0. Fitted to the integral of the
// lobe (within 0.01; `realtime::tests` compares).
fn mean_reflection(f0: vec3<f32>, r: f32) -> vec3<f32> {
    let a = r * r;
    return f0 * (0.955 / (1.0 + (1.8 - 0.45 * a) * a * a)) + vec3<f32>(0.0457 / (1.0 + 3.2 * a + 10.7 * a * a));
}

// The share of light a surface sends back in all directions: its diffuse
// colour, and what it reflects, as if that were diffuse too.
fn sent_back(s: Surface) -> vec3<f32> {
    let k = (s.ior - 1.0) / (s.ior + 1.0);
    let f0 = mix(vec3<f32>(k * k), s.albedo, s.metallic);
    // The mean Fresnel reflectance is about f0 + (1 - f0) / 21 (Schlick).
    let fd = select(k * k + (1.0 - k * k) / 21.0, 0.0, s.ior <= 1.0);
    let glossy = select(mean_reflection(f0, sqrt(s.r_along * s.r_across)), vec3<f32>(0.0), fd == 0.0 && s.metallic == 0.0);
    let base = s.albedo * (1.0 - s.metallic) * (1.0 - fd) + glossy;
    let coated = base * (1.0 - 0.0857 * s.clearcoat) + mean_reflection(vec3<f32>(0.04), s.coat_roughness) * s.clearcoat;
    return coated * (1.0 - s.transmission * (1.0 - s.metallic));
}

fn surface_of(node: LightNode) -> Surface {
    let id = mat4x4<f32>(
        vec4<f32>(1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
    );
    if (node.inst == GROUND_INST) {
        if ((g.params.z & 128u) == 0u) {
            return ground_surface();
        }
        let m = materials[g.counts.y];
        var s = surface_at(m, node.pos, id);
        if (m.tex0.x > 0.5) {
            s = textured(s, m, node.pos, node.n, node.pos, node.n, node.n, node.n, id, 16.0);
        }
        return s;
    }
    let inst = instances[node.inst];
    let m = materials[inst.info.y];
    let p = (inst.to_object * vec4<f32>(node.pos, 1.0)).xyz;
    var s = surface_at(m, p, inst.to_world);
    if (m.tex0.x > 0.5) {
        let n = (inst.to_object * vec4<f32>(node.n, 0.0)).xyz;
        s = textured(s, m, p, n, node.pos, node.n, n, node.n, inst.to_world, 16.0);
    }
    return s;
}

// The link of a ray: what it meets, looking through glass.
fn follow(o_in: vec3<f32>, d: vec3<f32>) -> u32 {
    var o = o_in;
    for (var k = 0u; k < 12u; k++) {
        let h = find_hit(o, d);
        if (h.kind == 0u) {
            return 0u;
        }
        if (h.kind == 2u) {
            let a = find_cell(h.p, vec3<f32>(0.0, 0.0, 1.0), true);
            return select(TO_GROUND, TO_NODE | nearest(a), a.ok);
        }
        let inside = dot(h.ng, d) > 0.0;
        if (h.s.transmission * (1.0 - h.s.metallic) > 0.5) {
            o = offset_ray(h.p, select(-h.ng, h.ng, inside));
            continue;
        }
        let inst = instances[h.inst];
        if (inside) {
            if (inst.info.w != 1u) {
                return TO_BLACK;
            }
            // A card: both of its sides take the front's light.
        } else if (h.cut > 0u) {
            return TO_CUT | ((h.cut - 1u) << 24u) | inst.info.y;
        }
        let a = find_cell(h.p, h.ns, false);
        var glow = 0u;
        let e = inst.info.z;
        if (e > 0u && !part_is_lamp(e - 1u - first_part())) {
            glow = select(SHOWS, SHOWS | LIGHTS, !sampled(e - 1u, o_in));
        }
        return select(TO_BLACK - 1u, TO_NODE | glow | nearest(a), a.ok);
    }
    return TO_BLACK;
}

// The node that stands for a point: the nearest, but where a wall stands on
// a floor, not one under the wall, which knows nothing of the light beside it.
fn nearest(a: Around) -> u32 {
    var b = 0u;
    var best = -1.0;
    for (var k = 0u; k < 4u; k++) {
        let w = select(a.w[k] + 2.0, a.w[k], node_buried(a.ids[k]));
        b = select(b, k, w > best);
        best = max(best, w);
    }
    return a.ids[b];
}

// The light table's entries (gpu_scene.rs) are lights first, then parts.
fn first_part() -> u32 {
    for (var e = 0u; e < g.lights.x; e++) {
        if (data[g.lights.y + 4u * e + 1u].w > 2.5) {
            return e;
        }
    }
    return g.lights.x;
}

// Parts of few triangles are lit from by a closed form at any distance;
// others by points on them, which stand badly for a part close by.
const FEW_TRIS: u32 = 24u;

// Is emitting part e sampled at x, or left to the rays that meet it?
fn sampled(e: u32, x: vec3<f32>) -> bool {
    let r = data[g.lights.y + 4u * e];
    let count = bitcast<u32>(data[g.lights.y + 4u * e + 2u].y);
    return count <= FEW_TRIS || distance(r.xyz, x) > 3.0 * r.w;
}

// Lambert's formula: the irradiance over the radiance at x (normal n) from
// an even triangle, of which only what is above the horizon counts.
fn from_triangle(x: vec3<f32>, n: vec3<f32>, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> f32 {
    let v = array<vec3<f32>, 3>(a - x, b - x, c - x);
    var p: array<vec3<f32>, 4>;
    var count = 0u;
    for (var k = 0u; k < 3u; k++) {
        let q = v[k];
        let r = v[(k + 1u) % 3u];
        let hq = dot(q, n);
        let hr = dot(r, n);
        if (hq > 0.0) {
            p[count] = q;
            count++;
        }
        if ((hq > 0.0) != (hr > 0.0)) {
            p[count] = mix(q, r, hq / (hq - hr));
            count++;
        }
    }
    if (count < 3u) {
        return 0.0;
    }
    var sum = 0.0;
    for (var k = 0u; k < count; k++) {
        let q = normalize(p[k]);
        let r = normalize(p[(k + 1u) % count]);
        let m = cross(q, r);
        let s = length(m);
        if (s > 1e-7) {
            sum += atan2(s, dot(q, r)) * dot(m, n) / s;
        }
    }
    return 0.5 * abs(sum);
}

// Irradiance at a node from the large emitting parts, by points spread over
// each.
fn emitters_at(x: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    let first = first_part();
    for (var e = first; e < g.lights.x; e++) {
        if (part_is_lamp(e - first) || !sampled(e, x)) {
            continue;
        }
        let radiance = data[g.lights.y + 4u * e + 1u].rgb;
        let row = data[g.lights.y + 4u * e + 2u];
        let tris_at = g.lights.y + bitcast<u32>(row.x);
        let count = bitcast<u32>(row.y);
        if (count <= FEW_TRIS) {
            for (var t = 0u; t < count; t++) {
                let at = tris_at + 3u * t;
                let a = data[at].xyz;
                let e1 = data[at + 1u].xyz;
                let e2 = data[at + 2u].xyz;
                let all = from_triangle(x, n, a, a + e1, a + e2);
                if (all <= 0.0) {
                    continue;
                }
                // How much of it is seen: the centres of its four quarters,
                // the first alone where it gives little.
                var seen = vec3<f32>(0.0);
                var rays = 0.0;
                for (var k = 0u; k < select(1u, 4u, all > 0.01); k++) {
                    let b = array<vec2<f32>, 4>(
                        vec2<f32>(1.0 / 3.0),
                        vec2<f32>(1.0 / 6.0),
                        vec2<f32>(2.0 / 3.0, 1.0 / 6.0),
                        vec2<f32>(1.0 / 6.0, 2.0 / 3.0),
                    )[k];
                    let y = a + e1 * b.x + e2 * b.y;
                    let d = length(y - x);
                    if (dot(y - x, n) <= 0.0) {
                        continue;
                    }
                    rays += 1.0;
                    if (!removed(y)) {
                        seen += shadow_to(x, (y - x) / d, d * (1.0 - 1e-3)).rgb;
                    }
                }
                sum += radiance * seen * (all / max(rays, 1.0));
            }
            continue;
        }
        // Many: points at equal steps of the area.
        let points = 32u;
        for (var k = 0u; k < points; k++) {
            let t = (f32(k) + 0.5) / f32(points);
            var lo = 0u;
            var hi = count - 1u;
            while (lo < hi) {
                let m = (lo + hi) / 2u;
                if (t < data[tris_at + 3u * m].w) {
                    hi = m;
                } else {
                    lo = m + 1u;
                }
            }
            let at = tris_at + 3u * lo;
            let e1 = data[at + 1u].xyz;
            let e2 = data[at + 2u].xyz;
            let q = sqrt(fract(0.5 + f32(k) * 0.7548777));
            let r = fract(0.5 + f32(k) * 0.5698403);
            let y = data[at].xyz + e1 * (q - q * r) + e2 * (q * r);
            let v = y - x;
            let d2 = dot(v, v);
            let d = v / sqrt(d2);
            let c = dot(n, d);
            if (c <= 0.0 || removed(y)) {
                continue;
            }
            let nt = cross(e1, e2);
            let cl = abs(dot(nt, d)) / max(length(nt), 1e-30);
            let seen = shadow_to(x, d, sqrt(d2) * (1.0 - 1e-3)).rgb;
            sum += radiance * seen * (c * cl * row.z / (f32(points) * d2));
        }
    }
    return sum;
}

// A point of a node's surroundings on its surface, `k` of 8; the first is
// the node itself.
fn spread(node: LightNode, k: u32) -> vec3<f32> {
    if (k == 0u) {
        return node.pos;
    }
    let f = frame_of(node.n);
    let a = 2.3999632 * f32(k);
    let r = 0.45 * node.size * sqrt(f32(k) / 7.0);
    return node.pos + f[0] * (r * cos(a)) + f[1] * (r * sin(a));
}

// The share of the rays from around a node that reach lamp u (a), and what
// glass leaves of the light on those (rgb).
// Rays go to points across the glowing sphere (or the group's bulbs).
fn see_lamp(node: LightNode, u: u32) -> u32 {
    let l = lamp_at(u);
    let lift = node.n * (1e-3 * node.size);
    let home = offset_ray(node.pos, node.n) + lift;
    var tint = vec3<f32>(0.0);
    var rays = 0.0;
    var open = 0.0;
    for (var k = 0u; k < 8u; k++) {
        var x = home;
        if (k > 0u) {
            // Only where the surface goes on, not behind a wall on it.
            let to = offset_ray(spread(node, k), node.n) + lift;
            let v = to - home;
            let d = length(v);
            if (trace_scene(home, v / d, d, true).inst == 0xffffffffu) {
                x = to;
            }
        }
        let c = bulb_at(l.first + k % l.count);
        let v = c - x;
        let dist = length(v);
        let f = frame_of(v / dist);
        let a = 2.3999632 * f32(k) + 1.0;
        let q = sqrt((f32(k) + 0.5) / 8.0);
        let y = c + (f[0] * cos(a) + f[1] * sin(a)) * (q * l.radius);
        let w = y - x;
        let d = length(w);
        if (dot(w, node.n) <= 1e-3 * d) {
            continue;
        }
        rays += 1.0;
        // Up to the sphere, or out of the glowing part.
        let stop = select(l.radius * sqrt(1.0 - q * q), 1.8 * lamp_near(u), l.part);
        if (d <= stop) {
            tint += vec3<f32>(1.0);
            open += 1.0;
        } else {
            let t = shadow_to(x, w / d, d - stop).rgb;
            tint += t;
            open += select(0.0, 1.0, max(t.r, max(t.g, t.b)) > 0.0);
        }
    }
    if (rays == 0.0) {
        // Behind the node, but a round surface may still face it nearby.
        return select(0u, 0x01ffffffu, dot(normalize(l.mid - node.pos), node.n) > -0.5);
    }
    if (open == 0.0) {
        return 0u;
    }
    return pack4x8unorm(vec4<f32>(tint / open, open / rays));
}

@compute @workgroup_size(64)
fn trace_links(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = job.range.x + id.x / RAYS;
    if (id.x / RAYS >= job.range.y) {
        return;
    }
    let ray = id.x % RAYS;
    let node = node_at(i);
    let o = offset_ray(node.pos, node.n) + node.n * (1e-3 * node.size);
    let base = link_words() * i;
    let gone = node.inst != GROUND_INST && clip_count() > 0u && removed(node.pos);
    if (gone) {
        links[base + ray] = TO_BLACK;
    } else {
        links[base + ray] = follow(o, ray_dir(ray, node_rays(i), node.n));
    }
    if (ray == 0u) {
        let s = surface_of(node);
        var part = false;
        if (node.inst != GROUND_INST) {
            part = instances[node.inst].info.z > 0u;
        }
        let e = pack_rgb9e5(s.emission);
        links[base + RAYS] = pack_albedo(sent_back(s));
        links[base + RAYS + 1u] = select(e, 0u, part);
        links[base + RAYS + 2u] = select(0u, e, part);
    }
    if (ray == RAYS - 1u) {
        links[base + RAYS + 3u] = pack_rgb9e5(select(emitters_at(o, node.n), vec3<f32>(0.0), gone));
    }
    // One lamp per ray: no work piles up on a few.
    if (ray < lamp_count()) {
        links[base + LINK_HEAD + ray] = select(see_lamp(node, ray), 0u, gone);
    }
}

// What the emitting part at the end of link `w` adds, if `kind` (LIGHTS,
// SHOWS) is set on it.
fn glow(w: u32, kind: u32) -> vec3<f32> {
    if ((w & 0xc0000000u) != TO_NODE || (w & kind) == 0u) {
        return vec3<f32>(0.0);
    }
    return unpack_rgb9e5(links[link_words() * (w & NODE_BITS) + RAYS + 2u]);
}

// Irradiance at a node from every lamp, the mean over its surroundings.
fn lamps_at(node: LightNode, base: u32) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    for (var u = 0u; u < lamp_count(); u++) {
        let seen = unpack4x8unorm(links[base + LINK_HEAD + u]);
        if (seen.a <= 0.0) {
            continue;
        }
        let l = lamp_at(u);
        var e = vec3<f32>(0.0);
        for (var k = 0u; k < 4u; k++) {
            let x = spread(node, 2u * k);
            for (var b = 0u; b < l.count; b++) {
                let c = bulb_at(l.first + b);
                e += lamp_light(l, c, x) * max(dot(normalize(c - x), node.n), 0.0);
            }
        }
        sum += e * seen.rgb * (0.25 * seen.a);
    }
    return sum;
}

// Radiance that comes along link `w` of direction d, by the radiosities of
// slot `slot`; w 0 when the link says nothing: it starts or ends inside a
// part, or at a node that does.
fn along(w: u32, d: vec3<f32>, slot: u32) -> vec4<f32> {
    if (w == 0u) {
        return vec4<f32>(dome(d), 1.0);
    }
    if (w >= TO_BLACK - 1u) {
        return vec4<f32>(0.0);
    }
    let kind = w & 0xc0000000u;
    if (kind == TO_NODE) {
        return state[3u * (w & NODE_BITS) + slot];
    }
    if (kind == TO_GROUND) {
        return vec4<f32>(open_sky.below.rgb, 1.0);
    }
    let n = g.clip[(w >> 24u) & 3u].xyz;
    let m = materials[w & 0xffffffu];
    let e = open_irradiance(n) + g.sun_radiance.rgb * (g.sun_radiance.w * max(dot(n, g.sun_dir.xyz), 0.0));
    return vec4<f32>(m.section.rgb * e / PI, 1.0);
}

@compute @workgroup_size(64)
fn sun_nodes(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * 65536u;
    if (i >= cache[4]) {
        return;
    }
    let node = node_at(i);
    let base = link_words() * i;
    let e = sun_irradiance(node.pos, node.n) + lamps_at(node, base) + unpack_rgb9e5(links[base + RAYS + 3u]);
    let albedo = unpack_albedo(links[base + RAYS]);
    let own = unpack_rgb9e5(links[base + RAYS + 1u]) + albedo * e / PI;
    state[3u * i + 2u] = vec4<f32>(own, 0.0);
    // Bounces are added to this round by round, so light is never invented,
    // only what the rounds do not reach is missing.
    state[3u * i] = vec4<f32>(own, 1.0);
}

// Every fourth ray, 2 apart each way.
@compute @workgroup_size(64)
fn bounce(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * 65536u;
    if (i >= cache[4]) {
        return;
    }
    let n = node_normal(i);
    let places = node_rays(i);
    let base = link_words() * i;
    let slot = job.range.z & 1u;
    var e = vec3<f32>(0.0);
    var weight = 0.0;
    for (var y = job.range.z % 2u; y < SIDE; y += 2u) {
        for (var x = (job.range.z / 2u) % 2u; x < SIDE; x += 2u) {
            let ray = y * SIDE + x;
            let d = ray_dir(ray, places, n);
            let w = links[base + ray];
            let l = along(w, d, slot);
            let c = dot(d, n) * l.w;
            e += (l.rgb + glow(w, LIGHTS)) * c;
            weight += c;
        }
    }
    let albedo = unpack_albedo(links[base + RAYS]);
    // The quarter's cosines add up to 32; a node with few rays in the open
    // stays dark, as in `gather`.
    let b = state[3u * i + 2u].rgb + albedo * e / max(weight, 0.3 * 32.0);
    state[3u * i + 1u - slot] = vec4<f32>(b, select(0.0, 1.0, weight > 0.3 * 32.0));
}

// The brightness each ray of the node at hand brings, -1 where it says
// nothing.
var<private> brightness: array<f32, 256>;

// The share of a ray's light that the rays around it bear out: up to four
// times their mean. A ray far brighter than those met something small, which
// the nodes around this one meet or miss by chance. That light is real, so
// it is not dropped but shared with them (`stray_light`).
fn steady(ray: u32) -> f32 {
    let at = vec2<i32>(i32(ray % SIDE), i32(ray / SIDE));
    var sum = 0.0;
    var count = 0.0;
    for (var k = 0; k < 9; k++) {
        let b = at + vec2<i32>(k % 3 - 1, k / 3 - 1);
        if (k == 4 || any(b < vec2<i32>(0)) || any(b >= vec2<i32>(i32(SIDE)))) {
            continue;
        }
        let v = brightness[b.y * i32(SIDE) + b.x];
        if (v >= 0.0) {
            sum += v;
            count += 1.0;
        }
    }
    let here = brightness[ray];
    if (here <= 0.0 || count == 0.0) {
        return 1.0;
    }
    return min(4.0 * sum / (count * here), 1.0);
}

@compute @workgroup_size(64)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * 65536u;
    if (i >= cache[4]) {
        return;
    }
    let n = node_normal(i);
    let places = node_rays(i);
    let base = link_words() * i;
    let slot = job.range.z & 1u;
    var e = vec3<f32>(0.0);
    var open = vec3<f32>(0.0);
    var bins: array<vec3<f32>, 32>;
    // Rays that started inside a part, or ended in one, say nothing: a node
    // where two parts touch has them on one side. The others stand for them.
    var weight = 0.0;
    var total = 0.0;
    // How far neighbouring rays differ: what the sum may be off by.
    var spread = 0.0;
    var last = 0.0;
    var stray = vec3<f32>(0.0);
    for (var ray = 0u; ray < RAYS; ray++) {
        let w = links[base + ray];
        let l = along(w, ray_dir(ray, places, n), slot);
        brightness[ray] = select(-1.0, lum(l.rgb + glow(w, LIGHTS)), l.w > 0.0);
    }
    for (var ray = 0u; ray < RAYS; ray++) {
        let d = ray_dir(ray, places, n);
        let w = links[base + ray];
        let l = along(w, d, slot);
        let c = dot(d, n);
        total += c;
        weight += c * l.w;
        let all = (l.rgb + glow(w, LIGHTS)) * (c * l.w);
        let part = all * steady(ray);
        e += part;
        stray += all - part;
        if ((ray & 1u) == 1u) {
            spread += pow(lum(part) - last, 2.0);
        }
        last = lum(part);
        let sky = open_radiance(d);
        open += sky * c;
        let b = (ray % SIDE) / 4u + 4u * (ray / SIDE / 4u);
        bins[b] += (l.rgb + glow(w, SHOWS)) * l.w;
        bins[16u + b] += sky;
    }
    // Corrected so that a node in the open gets exactly the closed form.
    // A buried node stays dark: a stray ray must not stand for all.
    e *= PI / max(weight, 0.3 * total);
    stray *= PI / max(weight, 0.3 * total);
    open *= PI / total;
    let k = select(vec3<f32>(1.0), open_irradiance(n) / max(open, vec3<f32>(1e-30)), open > vec3<f32>(1e-20));
    let valid = weight > 0.3 * total;
    let doubt = PI * sqrt(spread) / total;
    gathered[GATHER_ROWS * i] = vec4<u32>(bitcast<vec3<u32>>(e * k), select(BURIED, bitcast<u32>(doubt), valid));
    gathered[GATHER_ROWS * i + 9u] = vec4<u32>(pack_rgb9e5(stray * k), 0u, 0u, 0u);
    for (var q = 0u; q < 8u; q++) {
        gathered[GATHER_ROWS * i + 1u + q] = vec4<u32>(
            pack_rgb9e5(bins[4u * q] / 16.0),
            pack_rgb9e5(bins[4u * q + 1u] / 16.0),
            pack_rgb9e5(bins[4u * q + 2u] / 16.0),
            pack_rgb9e5(bins[4u * q + 3u] / 16.0),
        );
    }
    for (var q = 0u; q < (lamp_count() + 3u) / 4u; q++) {
        var seen = vec4<u32>(0u);
        for (var k = 0u; k < 4u; k++) {
            if (4u * q + k < lamp_count()) {
                seen[k] = links[base + LINK_HEAD + 4u * q + k];
            }
        }
        result[result_rows() * i + RESULT_HEAD + q] = seen;
    }
}

// In `gathered`, in place of how far a node's light is in doubt.
const BURIED: u32 = 0xffffffffu;

// The shares of the nodes around node i in a mean: a pair of opposite ones
// a cell away counts half each, one across a cell a quarter.
struct Pair {
    a: u32,
    b: u32,
    w: f32,
};

fn pair_of(i: u32, k: u32) -> Pair {
    var p = Pair(cache[cache[10] + 16u * i + 2u * k], cache[cache[10] + 16u * i + 2u * k + 1u], 0.0);
    if (p.a != 0xffffffffu && gathered[GATHER_ROWS * p.a].w != BURIED && gathered[GATHER_ROWS * p.b].w != BURIED) {
        let d = (node_at(p.a).pos - node_at(p.b).pos) / (2.0 * node_at(i).size);
        p.w = exp2(-dot(d, d));
    }
    return p;
}

// The stray light of node i and its kin (light_cells.rs, `find_kin`).
fn stray_near(i: u32) -> vec3<f32> {
    var sum = unpack_rgb9e5(gathered[GATHER_ROWS * i + 9u].x);
    var count = 1.0;
    for (var k = 0u; k < 8u; k++) {
        let j = cache[cache[10] + 16u * i + 8u + k];
        if (j != 0xffffffffu && gathered[GATHER_ROWS * j].w != BURIED) {
            sum += unpack_rgb9e5(gathered[GATHER_ROWS * j + 9u].x);
            count += 1.0;
        }
    }
    return sum / count;
}

// The same spread over the kin's kin, so that no single node shows.
fn stray_light(i: u32) -> vec3<f32> {
    var sum = stray_near(i);
    var count = 1.0;
    for (var k = 0u; k < 8u; k++) {
        let j = cache[cache[10] + 16u * i + 8u + k];
        if (j != 0xffffffffu && gathered[GATHER_ROWS * j].w != BURIED) {
            sum += stray_near(j);
            count += 1.0;
        }
    }
    return sum / count;
}

fn gathered_light(i: u32) -> vec3<f32> {
    return bitcast<vec3<f32>>(gathered[GATHER_ROWS * i].rgb);
}

// The mean of the light at node i and around it, and of the square of its
// doubt.
fn mean_light(i: u32) -> vec4<f32> {
    let doubt = bitcast<f32>(gathered[GATHER_ROWS * i].w);
    var sum = vec4<f32>(gathered_light(i), doubt * doubt);
    var count = 1.0;
    for (var k = 0u; k < 4u; k++) {
        let p = pair_of(i, k);
        if (p.w > 0.0) {
            let da = bitcast<f32>(gathered[GATHER_ROWS * p.a].w);
            let db = bitcast<f32>(gathered[GATHER_ROWS * p.b].w);
            sum += p.w * vec4<f32>(gathered_light(p.a) + gathered_light(p.b), da * da + db * db);
            count += 2.0 * p.w;
        }
    }
    return sum / count;
}

// What a node gathered, averaged with the nodes around it, and the light of
// the sampled parts. A mean flattens shade that bends, as it does close to
// other surfaces; by how much, a second mean tells. That is put back, except
// where rays met something small and bright, such as the inside of a
// lampshade, and so say little.
@compute @workgroup_size(64)
fn average(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * 65536u;
    if (i >= cache[4]) {
        return;
    }
    let valid = gathered[GATHER_ROWS * i].w != BURIED;
    var e = gathered_light(i);
    var parts: array<vec3<f32>, 32>;
    for (var q = 0u; q < 32u; q++) {
        parts[q] = unpack_rgb9e5(gathered[GATHER_ROWS * i + 1u + q / 4u][q % 4u]);
    }
    if (valid) {
        let mean = mean_light(i);
        var again = mean.rgb;
        var count = 1.0;
        for (var k = 0u; k < 4u; k++) {
            let p = pair_of(i, k);
            if (p.w > 0.0) {
                again += p.w * (mean_light(p.a).rgb + mean_light(p.b).rgb);
                count += 2.0 * p.w;
                for (var q = 0u; q < 32u; q++) {
                    parts[q] += p.w * (unpack_rgb9e5(gathered[GATHER_ROWS * p.a + 1u + q / 4u][q % 4u])
                        + unpack_rgb9e5(gathered[GATHER_ROWS * p.b + 1u + q / 4u][q % 4u]));
                }
            }
        }
        for (var q = 0u; q < 32u; q++) {
            parts[q] /= count;
        }
        let noisy = smoothstep(0.1, 0.25, sqrt(mean.w) / max(lum(mean.rgb), 1e-20));
        e = max(mean.rgb + (mean.rgb - again / count) * (1.0 - noisy), vec3<f32>(0.0)) + stray_light(i);
    }
    let r = result_rows() * i;
    let sampled = unpack_rgb9e5(links[link_words() * i + RAYS + 3u]);
    result[r] = bitcast<vec4<u32>>(vec4<f32>(e + sampled, select(0.0, 1.0, valid)));
    for (var q = 0u; q < 8u; q++) {
        result[r + 1u + q] = vec4<u32>(
            pack_rgb9e5(parts[4u * q]),
            pack_rgb9e5(parts[4u * q + 1u]),
            pack_rgb9e5(parts[4u * q + 2u]),
            pack_rgb9e5(parts[4u * q + 3u]),
        );
    }
}
