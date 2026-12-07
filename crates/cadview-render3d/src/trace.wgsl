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

struct Globals {
    // Camera. origin.w: 1 perspective, 0 orthographic. right.w and up.w:
    // half the view's width and height (tangents for perspective, mm for
    // orthographic). back: unit vector toward the viewer.
    cam_origin: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_back: vec4<f32>,
    // width, height, first sample of this pass, samples in this pass.
    size: vec4<u32>,
    // seed, max bounces, flags (1 ground, 2 sun, 4 clip "all", 8 guides,
    // 16 sweep, 32 portals, 64 transmissive parts, 128 ground material),
    // clip planes.
    params: vec4<u32>,
    // Unit direction toward the sun, w: cosine of its angular radius.
    sun_dir: vec4<f32>,
    // Radiance inside the sun's disc, w: its solid angle.
    sun_radiance: vec4<f32>,
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    nadir: vec4<f32>,
    // Ground albedo, w: ground height.
    ground: vec4<f32>,
    // x: clamp on the luminance of indirect contributions (0 = none),
    // y: aerial haze distance of the directly seen ground (0 = none),
    // z: adaptive sampling's target, the standard error of a pixel in 8-bit
    // display levels (0 = off; flag 8 on), w: the exposure (a factor).
    misc: vec4<f32>,
    // x: instances, y: the ground's material (flag 128), z: samples before
    // adaptive sampling may stop a pixel.
    counts: vec4<u32>,
    clip: array<vec4<f32>, 4>,
    // The studio sweep (flag 16): rgb the radiance of the open, lit ground;
    // w the sine of the elevation over which the backdrop seen above the
    // horizon blends from it into the dome.
    sweep: vec4<f32>,
    // x: portals (flag 32).
    portal_count: vec4<u32>,
    // Per portal: corner (w: area), edge u, edge v (a rectangle).
    portals: array<vec4<f32>, 12>,
    // x: entries in the light table, y: where it starts in `data`.
    lights: vec4<u32>,
};

struct Node {
    lo: vec3<f32>,
    first: u32,
    hi: vec3<f32>,
    count: u32,
};

// A triangle in its mesh's frame: first corner and two edges; w holds the
// three vertex indices (bitcast) for the normals.
struct Tri {
    p0: vec4<f32>,
    e1: vec4<f32>,
    e2: vec4<f32>,
};

struct Instance {
    to_object: mat4x4<f32>,
    to_world: mat4x4<f32>,
    // x: root node of the mesh's BVH, y: material index, z: 1 + its entry
    // in the light table if it emits light (0 if not), w: 1 if its colour
    // map cuts holes (alpha test in traversal).
    info: vec4<u32>,
};

struct Mat {
    // rgb base colour, a metallic
    base: vec4<f32>,
    // roughness, transmission, ior, clearcoat
    surface: vec4<f32>,
    // clearcoat roughness, pattern kind (0 flat, 1 bands, 2 brushed), -, -
    coat: vec4<f32>,
    emission: vec4<f32>,
    // pattern axis (mesh frame), w: spacing (bands) or scale (brushed)
    pat_axis: vec4<f32>,
    // pattern origin (mesh frame), w: seed (bitcast)
    pat_origin: vec4<f32>,
    // bands colour, w: strength (bands) or streaks (brushed)
    pat_color: vec4<f32>,
    // x: warp (bands), y: anisotropy (brushed)
    pat_misc: vec4<f32>,
    // section colour of cut faces
    section: vec4<f32>,
    // Image textures (render3d::texture::texturing_rows; zeros for none).
    tex0: vec4<f32>,
    tex1: vec4<f32>,
    tex2: vec4<f32>,
    tex3: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> tlas: array<Node>;
@group(0) @binding(2) var<storage, read> blas: array<Node>;
@group(0) @binding(3) var<storage, read> tris: array<Tri>;
// The vertex normals, then the light table (from g.lights.y): per entry
// four vec4 (see `Light`), then the strings' bulbs (one vec4 each) and the
// emitting parts' triangles in world space (three vec4 each: corner with
// w the running share of the part's area, edge, edge). One buffer, so the
// shader stays within WebGPU's default of eight storage buffers.
@group(0) @binding(4) var<storage, read> data: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> instances: array<Instance>;
@group(0) @binding(6) var<storage, read> materials: array<Mat>;
@group(0) @binding(7) var<storage, read_write> accum: array<vec4<f32>>;
// The denoiser's guides (flag 8), summed over samples, four per pixel:
// (albedo, luminance^2 of the sample), (normal, 1 if it hit), (position,
// footprint) with position and footprint counted only for hits, and the
// radiance of lights the camera saw directly (which the denoiser leaves
// alone; the luminance^2 is of the rest).
@group(0) @binding(8) var<storage, read_write> aux: array<vec4<f32>>;
// The materials' images (render3d::texture): layers of one size.
@group(0) @binding(9) var tex: texture_2d_array<f32>;
@group(0) @binding(10) var tex_samp: sampler;

// Distance travelled along the path before the current ray (the camera
// ray's length so far), for the textures' level of detail.
var<private> ray_len: f32 = 0.0;

const PI: f32 = 3.14159265358979;
const INF: f32 = 3.0e38;
// Traversal stack: the build caps the depth at 40 (bvh::MAX_DEPTH).
const STACK: u32 = 42u;

// ── Random numbers ─────────────────────────────────────────────────────

// cadview_core::scene3d::pcg_hash.
fn pcg(x: u32) -> u32 {
    let state = x * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

var<private> rng: u32;

fn rand() -> f32 {
    rng = pcg(rng);
    return f32(rng >> 8u) * (1.0 / 16777216.0);
}

// ── Patterns (cadview_core::scene3d::value_noise, pattern_albedo) ──────

fn lattice(i: vec3<i32>, seed: u32) -> f32 {
    let u = bitcast<vec3<u32>>(i);
    let h = pcg(u.x ^ pcg(u.y ^ pcg(u.z ^ pcg(seed))));
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn value_noise(p: vec3<f32>, seed: u32) -> f32 {
    let f = floor(p);
    let i = vec3<i32>(f);
    let t = p - f;
    let s = t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let x00 = mix(lattice(i, seed), lattice(i + vec3<i32>(1, 0, 0), seed), s.x);
    let x10 = mix(lattice(i + vec3<i32>(0, 1, 0), seed), lattice(i + vec3<i32>(1, 1, 0), seed), s.x);
    let x01 = mix(lattice(i + vec3<i32>(0, 0, 1), seed), lattice(i + vec3<i32>(1, 0, 1), seed), s.x);
    let x11 = mix(lattice(i + vec3<i32>(0, 1, 1), seed), lattice(i + vec3<i32>(1, 1, 1), seed), s.x);
    return mix(mix(x00, x10, s.y), mix(x01, x11, s.y), s.z);
}

fn streak_noise(m: Mat, p: vec3<f32>, scale: f32, circular: bool) -> f32 {
    let q = p - m.pat_origin.xyz;
    let along = dot(q, m.pat_axis.xyz);
    let across = q - m.pat_axis.xyz * along;
    let k = 1.0 / max(scale, 1e-6);
    let seed = bitcast<u32>(m.pat_origin.w) ^ 0x9e3779b9u;
    if (circular) {
        return value_noise(vec3<f32>(length(across) * k, along * k, 0.0), seed);
    }
    return value_noise(vec3<f32>(across.x * k, across.y * k, across.z * k + along * k * 0.02), seed);
}

fn bands_weight(m: Mat, p: vec3<f32>) -> f32 {
    let q = p - m.pat_origin.xyz;
    let along = dot(q, m.pat_axis.xyz);
    let across = q - m.pat_axis.xyz * along;
    let spacing = max(m.pat_axis.w, 1e-6);
    let k = 1.0 / (4.0 * spacing);
    let n = value_noise(
        vec3<f32>(across.x * k, across.y * k, across.z * k + along * k * 0.125),
        bitcast<u32>(m.pat_origin.w),
    );
    let r = length(across) + m.pat_misc.x * (2.0 * n - 1.0);
    let ph = r / spacing;
    let f = ph - floor(ph);
    return f * f * f;
}

struct Surface {
    albedo: vec3<f32>,
    metallic: f32,
    // Roughness along and across the pattern axis.
    r_along: f32,
    r_across: f32,
    transmission: f32,
    ior: f32,
    clearcoat: f32,
    coat_roughness: f32,
    emission: vec3<f32>,
    // Unit pattern axis in world space (the anisotropy direction).
    axis: vec3<f32>,
    // A normal map's shading normal, world space (w 1), or none (w 0).
    bump: vec4<f32>,
};

// The texture lookup of material m at a surface point: its mesh-frame
// point and normal and its world point and normal (the projection works
// in one of the two), at mip level `lod`.
struct TexAt {
    pt: TexPoint,
    // The frame's normal, and whether the frame is the world.
    n: vec3<f32>,
    world: bool,
};

fn tex_at(m: Mat, pm: vec3<f32>, nm: vec3<f32>, pw: vec3<f32>, nw: vec3<f32>) -> TexAt {
    var o: TexAt;
    o.world = m.tex2.z > 0.5;
    let p = select(pm, pw, o.world);
    o.n = select(nm, nw, o.world);
    o.pt = tex_point(m.tex0, m.tex1, m.tex2, m.tex3, p, o.n);
    return o;
}

fn tex_sample(layer: f32, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    return textureSampleLevel(tex, tex_samp, tex_coord(uv), i32(layer - 0.5), lod);
}

// Is the surface of an alpha-tested material a hole here? (mip 0)
fn alpha_hole(m: Mat, pm: vec3<f32>, nm: vec3<f32>, pw: vec3<f32>, nw: vec3<f32>) -> bool {
    let at = tex_at(m, pm, nm, pw, nw);
    return tex_sample(m.tex0.x, at.pt.uv, 0.0).a < m.tex1.w;
}

// The textures' effect on surface s of material m (see tex_at for the
// points and normals; n_shade the interpolated normal in the same frames
// as nm and nw; dist the ray's length to the point).
fn textured(s_in: Surface, m: Mat, pm: vec3<f32>, nm: vec3<f32>, pw: vec3<f32>, nw: vec3<f32>, ns_mesh: vec3<f32>, ns_world: vec3<f32>, to_world: mat4x4<f32>, dist: f32) -> Surface {
    var s = s_in;
    let at = tex_at(m, pm, nm, pw, nw);
    // Mip level: the pixel's footprint over the size of a texel.
    let lod = max(log2(max(footprint(dist) / max(m.tex3.w, 1e-9), 1.0)), 0.0);
    if (m.tex0.x > 0.5) {
        let c = tex_sample(m.tex0.x, at.pt.uv, lod);
        s.albedo = s.albedo * srgb_decode(c.rgb);
    }
    if (m.tex0.z > 0.5) {
        let r = tex_sample(m.tex0.z, at.pt.uv, lod).g;
        s.r_along = clamp(s.r_along * r, 0.0, 1.0);
        s.r_across = clamp(s.r_across * r, 0.0, 1.0);
    }
    if (m.tex0.y > 0.5) {
        let texel = tex_sample(m.tex0.y, at.pt.uv, lod).rgb;
        let ns = select(ns_mesh, ns_world, at.world);
        var bn = mapped_normal(texel, normalize(ns), at.pt.t, at.pt.b, m.tex2.w);
        if (!at.world) {
            bn = normalize((to_world * vec4<f32>(bn, 0.0)).xyz);
        }
        s.bump = vec4<f32>(bn, 1.0);
    }
    return s;
}

fn surface_at(m: Mat, p_mesh: vec3<f32>, to_world: mat4x4<f32>) -> Surface {
    var s: Surface;
    let base = clamp(m.base.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    s.albedo = base;
    s.metallic = clamp(m.base.a, 0.0, 1.0);
    let r = clamp(m.surface.x, 0.0, 1.0);
    s.r_along = r;
    s.r_across = r;
    s.transmission = clamp(m.surface.y, 0.0, 1.0);
    s.ior = max(m.surface.z, 1.0);
    s.clearcoat = clamp(m.surface.w, 0.0, 1.0);
    s.coat_roughness = clamp(m.coat.x, 0.0, 1.0);
    s.emission = max(m.emission.rgb, vec3<f32>(0.0));
    s.axis = normalize((to_world * vec4<f32>(m.pat_axis.xyz, 0.0)).xyz);
    s.bump = vec4<f32>(0.0);
    let kind = u32(m.coat.y + 0.5);
    if (kind == 1u) {
        let st = clamp(m.pat_color.w, 0.0, 1.0);
        let w = st * bands_weight(m, p_mesh);
        let gr = streak_noise(m, p_mesh, 0.2 * m.pat_axis.w, false);
        s.albedo = mix(base, clamp(m.pat_color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), w) * (1.0 - 0.12 * st * gr);
    } else if (kind == 2u) {
        let st = clamp(m.pat_color.w, 0.0, 1.0);
        let circular = m.pat_misc.z > 0.5;
        if (circular) {
            // cadview_core::scene3d::streak_direction: the tangent of the
            // circle about the axis.
            let t = cross(m.pat_axis.xyz, p_mesh - m.pat_origin.xyz);
            if (dot(t, t) > 1e-12) {
                s.axis = normalize((to_world * vec4<f32>(t, 0.0)).xyz);
            }
        }
        let sn = streak_noise(m, p_mesh, m.pat_axis.w, circular);
        s.albedo = base * (1.0 - 0.25 * st * sn);
        let rr = clamp(r * (1.0 + 0.6 * st * (sn - 0.5)), 0.0, 1.0);
        s.r_across = rr;
        s.r_along = rr * (1.0 - 0.8 * clamp(m.pat_misc.y, 0.0, 1.0));
    } else if (kind == 3u) {
        // cadview_core::scene3d::mottle_weight.
        let q = p_mesh - m.pat_origin.xyz;
        let k = 1.0 / max(m.pat_axis.w, 1e-6);
        let seed = bitcast<u32>(m.pat_origin.w);
        let a = value_noise(q * k, seed ^ 0x2545f491u);
        let b = value_noise(q * (k / 0.37), seed ^ 0x9e3779b9u);
        let w = clamp(m.pat_color.w, 0.0, 1.0) * (0.65 * a + 0.35 * b);
        s.albedo = mix(base, clamp(m.pat_color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), w);
    }
    return s;
}

// ── Environment (cadview_core::scene3d::Environment::radiance) ─────────

fn dome(d: vec3<f32>) -> vec3<f32> {
    if (d.z >= 0.0) {
        return mix(g.horizon.rgb, g.zenith.rgb, sqrt(min(d.z, 1.0)));
    }
    return g.nadir.rgb;
}

fn in_sun(d: vec3<f32>) -> bool {
    return (g.params.z & 2u) != 0u && dot(d, g.sun_dir.xyz) >= g.sun_dir.w;
}

// ── Intersection ───────────────────────────────────────────────────────

// 1 / d with zero components replaced by a tiny number, so slab tests of
// axis-aligned rays stay finite (0 * inf would be NaN).
fn safe_inv(d: vec3<f32>) -> vec3<f32> {
    let tiny = vec3<f32>(1e-30);
    return 1.0 / select(d, tiny, abs(d) < tiny);
}

// Entry distance of the ray into a box, or INF when it misses within tmax.
fn box_hit(o: vec3<f32>, inv_d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>, tmax: f32) -> f32 {
    let t0 = (lo - o) * inv_d;
    let t1 = (hi - o) * inv_d;
    let tn = min(t0, t1);
    let tf = max(t0, t1);
    let enter = max(max(tn.x, tn.y), max(tn.z, 0.0));
    let leave = min(min(tf.x, tf.y), min(tf.z, tmax));
    if (enter <= leave) {
        return enter;
    }
    return INF;
}

fn clip_count() -> u32 {
    return g.params.w;
}

// Is world point p cut away?
fn removed(p: vec3<f32>) -> bool {
    let n = clip_count();
    if (n == 0u) {
        return false;
    }
    let all = (g.params.z & 4u) != 0u;
    var beyond = 0u;
    for (var i = 0u; i < n; i++) {
        let c = g.clip[i];
        if (dot(c.xyz, p) + c.w > 0.0) {
            beyond++;
        }
    }
    if (all) {
        return beyond == n;
    }
    return beyond > 0u;
}

struct Hit {
    t: f32,
    inst: u32,
    tri: u32,
    u: f32,
    v: f32,
};

// Möller-Trumbore in the mesh frame; returns (t, u, v) or t = INF.
fn tri_hit(o: vec3<f32>, d: vec3<f32>, tri: Tri, tmax: f32) -> vec3<f32> {
    let e1 = tri.e1.xyz;
    let e2 = tri.e2.xyz;
    let pv = cross(d, e2);
    let det = dot(e1, pv);
    if (abs(det) < 1e-30) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    let inv = 1.0 / det;
    let tv = o - tri.p0.xyz;
    let u = dot(tv, pv) * inv;
    // A small slack on the edges, so rays through a shared edge do not slip
    // between two triangles (Möller-Trumbore is not watertight).
    let slack = 1e-6;
    if (u < -slack || u > 1.0 + slack) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    let qv = cross(tv, e1);
    let v = dot(d, qv) * inv;
    if (v < -slack || u + v > 1.0 + slack) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    let t = dot(e2, qv) * inv;
    if (t <= 0.0 || t >= tmax) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    return vec3<f32>(t, u, v);
}

// Closest hit (any_hit false) or any hit (true) within tmax, both levels.
// The ray direction is not renormalised in the mesh frame (placements are
// rigid, so t means the same distance in both).
fn trace(o: vec3<f32>, d: vec3<f32>, tmax_in: f32, any_hit: bool) -> Hit {
    var best: Hit;
    best.t = tmax_in;
    best.inst = 0xffffffffu;
    let inv_d = safe_inv(d);
    var stack: array<u32, STACK>;
    var sp = 0u;
    var node = 0u;
    loop {
        let n = tlas[node];
        var next_set = false;
        if (n.count > 0u) {
            // A leaf holds one instance.
            let ii = n.first;
            let inst = instances[ii];
            let lo = (inst.to_object * vec4<f32>(o, 1.0)).xyz;
            let ld = (inst.to_object * vec4<f32>(d, 0.0)).xyz;
            let inv_ld = safe_inv(ld);
            var bstack: array<u32, STACK>;
            var bsp = 0u;
            var bn = inst.info.x;
            loop {
                let m = blas[bn];
                var bnext = false;
                if (m.count > 0u) {
                    for (var k = 0u; k < m.count; k++) {
                        let ti = m.first + k;
                        let h = tri_hit(lo, ld, tris[ti], best.t);
                        if (h.x < best.t) {
                            if (clip_count() > 0u && removed(o + d * h.x)) {
                                continue;
                            }
                            if (inst.info.w == 1u) {
                                let tri = tris[ti];
                                var ngm = normalize(cross(tri.e1.xyz, tri.e2.xyz));
                                // Outward, as the stored normals point.
                                if (dot(ngm, data[bitcast<u32>(tri.p0.w)].xyz) < 0.0) {
                                    ngm = -ngm;
                                }
                                let ngw = normalize((inst.to_world * vec4<f32>(ngm, 0.0)).xyz);
                                if (alpha_hole(materials[inst.info.y], lo + ld * h.x, ngm, o + d * h.x, ngw)) {
                                    continue;
                                }
                            }
                            best.t = h.x;
                            best.inst = ii;
                            best.tri = ti;
                            best.u = h.y;
                            best.v = h.z;
                            if (any_hit) {
                                return best;
                            }
                        }
                    }
                } else {
                    let a = m.first;
                    let ta = box_hit(lo, inv_ld, blas[a].lo, blas[a].hi, best.t);
                    let tb = box_hit(lo, inv_ld, blas[a + 1u].lo, blas[a + 1u].hi, best.t);
                    if (ta < INF && tb < INF) {
                        if (ta <= tb) {
                            bstack[bsp] = a + 1u;
                            bn = a;
                        } else {
                            bstack[bsp] = a;
                            bn = a + 1u;
                        }
                        bsp++;
                        bnext = true;
                    } else if (ta < INF) {
                        bn = a;
                        bnext = true;
                    } else if (tb < INF) {
                        bn = a + 1u;
                        bnext = true;
                    }
                }
                if (!bnext) {
                    var more = false;
                    loop {
                        if (bsp == 0u) {
                            break;
                        }
                        bsp--;
                        bn = bstack[bsp];
                        if (box_hit(lo, inv_ld, blas[bn].lo, blas[bn].hi, best.t) < INF) {
                            more = true;
                            break;
                        }
                    }
                    if (!more) {
                        break;
                    }
                }
            }
        } else {
            let a = n.first;
            let ta = box_hit(o, inv_d, tlas[a].lo, tlas[a].hi, best.t);
            let tb = box_hit(o, inv_d, tlas[a + 1u].lo, tlas[a + 1u].hi, best.t);
            if (ta < INF && tb < INF) {
                if (ta <= tb) {
                    stack[sp] = a + 1u;
                    node = a;
                } else {
                    stack[sp] = a;
                    node = a + 1u;
                }
                sp++;
                next_set = true;
            } else if (ta < INF) {
                node = a;
                next_set = true;
            } else if (tb < INF) {
                node = a + 1u;
                next_set = true;
            }
        }
        if (!next_set) {
            // Children were pushed with the distance at push time; a later,
            // closer hit makes some of them useless, so test again.
            loop {
                if (sp == 0u) {
                    return best;
                }
                sp--;
                node = stack[sp];
                if (box_hit(o, inv_d, tlas[node].lo, tlas[node].hi, best.t) < INF) {
                    break;
                }
            }
        }
    }
    return best;
}

// The root TLAS node is tested before traversal starts.
fn trace_scene(o: vec3<f32>, d: vec3<f32>, tmax: f32, any_hit: bool) -> Hit {
    var none: Hit;
    none.t = tmax;
    none.inst = 0xffffffffu;
    if (g.counts.x == 0u) {
        return none;
    }
    if (box_hit(o, safe_inv(d), tlas[0].lo, tlas[0].hi, tmax) == INF) {
        return none;
    }
    return trace(o, d, tmax, any_hit);
}

// Distance to the ground plane from above, or INF.
fn ground_hit(o: vec3<f32>, d: vec3<f32>) -> f32 {
    if ((g.params.z & 1u) == 0u || d.z >= 0.0 || o.z <= g.ground.w) {
        return INF;
    }
    return (g.ground.w - o.z) / d.z;
}

// Wächter and Binder, "A Fast and Robust Method for Avoiding
// Self-Intersection" (Ray Tracing Gems, 2019): move p off the surface by a
// few units in the last place along n, so the offset scales with |p|.
fn offset_ray(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let of_i = vec3<i32>(256.0 * n);
    let pi = bitcast<vec3<f32>>(bitcast<vec3<i32>>(p) + select(of_i, -of_i, p < vec3<f32>(0.0)));
    return select(pi, p + n * (1.0 / 65536.0), abs(p) < vec3<f32>(1.0 / 32.0));
}

// ── BSDF ───────────────────────────────────────────────────────────────

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Exact Fresnel reflectance of a dielectric for unpolarised light; `eta`
// is n_incident / n_transmitted, `c` = cos of the incident angle.
fn fresnel_dielectric(c_in: f32, eta: f32) -> f32 {
    let c = clamp(c_in, 0.0, 1.0);
    let s2 = eta * eta * (1.0 - c * c);
    if (s2 >= 1.0) {
        return 1.0;
    }
    let ct = sqrt(1.0 - s2);
    let rs = (eta * c - ct) / (eta * c + ct);
    let rp = (c - eta * ct) / (c + eta * ct);
    return 0.5 * (rs * rs + rp * rp);
}

fn schlick(f0: vec3<f32>, c: f32) -> vec3<f32> {
    let k = pow(1.0 - clamp(c, 0.0, 1.0), 5.0);
    return f0 + (vec3<f32>(1.0) - f0) * k;
}

// Anisotropic GGX in a tangent frame (x along t, y along b, z along n).
fn ggx_d(h: vec3<f32>, ax: f32, ay: f32) -> f32 {
    let x = h.x / ax;
    let y = h.y / ay;
    let k = x * x + y * y + h.z * h.z;
    return 1.0 / (PI * ax * ay * k * k);
}

fn ggx_lambda(w: vec3<f32>, ax: f32, ay: f32) -> f32 {
    let z2 = w.z * w.z;
    if (z2 <= 0.0) {
        return INF;
    }
    let a2 = (ax * ax * w.x * w.x + ay * ay * w.y * w.y) / z2;
    return 0.5 * (sqrt(1.0 + a2) - 1.0);
}

fn ggx_g1(w: vec3<f32>, ax: f32, ay: f32) -> f32 {
    return 1.0 / (1.0 + ggx_lambda(w, ax, ay));
}

fn ggx_g2(v: vec3<f32>, l: vec3<f32>, ax: f32, ay: f32) -> f32 {
    return 1.0 / (1.0 + ggx_lambda(v, ax, ay) + ggx_lambda(l, ax, ay));
}

// Heitz, "Sampling the GGX Distribution of Visible Normals" (JCGT 2018).
fn sample_vndf(v: vec3<f32>, ax: f32, ay: f32, u1: f32, u2: f32) -> vec3<f32> {
    let vh = normalize(vec3<f32>(ax * v.x, ay * v.y, v.z));
    let lensq = vh.x * vh.x + vh.y * vh.y;
    var t1 = vec3<f32>(1.0, 0.0, 0.0);
    if (lensq > 0.0) {
        t1 = vec3<f32>(-vh.y, vh.x, 0.0) * inverseSqrt(lensq);
    }
    let t2 = cross(vh, t1);
    let r = sqrt(u1);
    let phi = 2.0 * PI * u2;
    let p1 = r * cos(phi);
    var p2 = r * sin(phi);
    let s = 0.5 * (1.0 + vh.z);
    p2 = (1.0 - s) * sqrt(1.0 - p1 * p1) + s * p2;
    let nh = t1 * p1 + t2 * p2 + vh * sqrt(max(0.0, 1.0 - p1 * p1 - p2 * p2));
    return normalize(vec3<f32>(ax * nh.x, ay * nh.y, max(0.0, nh.z)));
}

// Solid-angle pdf of reflecting v into l by VNDF sampling.
fn vndf_pdf(v: vec3<f32>, l: vec3<f32>, ax: f32, ay: f32) -> f32 {
    if (v.z <= 0.0 || l.z <= 0.0) {
        return 0.0;
    }
    let h = normalize(v + l);
    return ggx_g1(v, ax, ay) * ggx_d(h, ax, ay) / (4.0 * v.z);
}

fn alpha_of(r: f32) -> f32 {
    return max(r * r, 1e-3);
}

// The opaque lobes at one point, in a tangent frame.
struct Lobes {
    t: vec3<f32>,
    b: vec3<f32>,
    n: vec3<f32>,
    albedo: vec3<f32>,
    metallic: f32,
    ax: f32,
    ay: f32,
    ac: f32,
    eta: f32,
    clearcoat: f32,
    p_coat: f32,
    p_spec: f32,
};

fn to_local(l: Lobes, w: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(w, l.t), dot(w, l.b), dot(w, l.n));
}

fn make_lobes(s: Surface, n: vec3<f32>, wo: vec3<f32>) -> Lobes {
    var l: Lobes;
    l.n = n;
    var t = s.axis - n * dot(s.axis, n);
    if (dot(t, t) < 1e-8) {
        // Duff et al., "Building an Orthonormal Basis, Revisited" (2017).
        let sg = select(-1.0, 1.0, n.z >= 0.0);
        let a = -1.0 / (sg + n.z);
        let bb = n.x * n.y * a;
        t = vec3<f32>(1.0 + sg * n.x * n.x * a, sg * bb, -sg * n.x);
    }
    l.t = normalize(t);
    l.b = cross(n, l.t);
    l.albedo = s.albedo;
    l.metallic = s.metallic;
    l.ax = alpha_of(s.r_along);
    l.ay = alpha_of(s.r_across);
    l.ac = alpha_of(s.coat_roughness);
    l.eta = 1.0 / s.ior;
    l.clearcoat = s.clearcoat;
    let nv = max(dot(n, wo), 1e-4);
    l.p_coat = s.clearcoat * fresnel_dielectric(nv, 1.0 / 1.5);
    let fd = fresnel_dielectric(nv, l.eta);
    let spec = mix(vec3<f32>(fd), schlick(s.albedo, nv), s.metallic);
    let diff = s.albedo * (1.0 - s.metallic) * (1.0 - fd);
    let ws = lum(spec);
    let wd = lum(diff);
    l.p_spec = select(ws / (ws + wd), 0.5, ws + wd <= 0.0);
    return l;
}

// BSDF times cos(theta_l), and the pdf of sampling l, for local v and l.
fn eval_lobes(l: Lobes, v: vec3<f32>, w: vec3<f32>) -> vec4<f32> {
    if (v.z <= 0.0 || w.z <= 0.0) {
        return vec4<f32>(0.0);
    }
    let h = normalize(v + w);
    let vh = max(dot(v, h), 0.0);
    // Base: metal or dielectric specular plus diffuse.
    let fd_h = fresnel_dielectric(vh, l.eta);
    let f_spec = mix(vec3<f32>(fd_h), schlick(l.albedo, vh), l.metallic);
    let spec = f_spec * ggx_d(h, l.ax, l.ay) * ggx_g2(v, w, l.ax, l.ay) / (4.0 * v.z * w.z);
    let diff = l.albedo * (1.0 - l.metallic) * (1.0 - fresnel_dielectric(v.z, l.eta)) / PI;
    let coat_v = l.clearcoat * fresnel_dielectric(v.z, 1.0 / 1.5);
    var f = (spec + diff) * (1.0 - coat_v);
    if (l.clearcoat > 0.0) {
        let fc = l.clearcoat * fresnel_dielectric(vh, 1.0 / 1.5);
        f += vec3<f32>(fc * ggx_d(h, l.ac, l.ac) * ggx_g2(v, w, l.ac, l.ac) / (4.0 * v.z * w.z));
    }
    let pdf = l.p_coat * vndf_pdf(v, w, l.ac, l.ac)
        + (1.0 - l.p_coat) * (l.p_spec * vndf_pdf(v, w, l.ax, l.ay) + (1.0 - l.p_spec) * w.z / PI);
    return vec4<f32>(f * w.z, pdf);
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

// What a ray meets first: a part, the ground, or nothing (kind 0).
struct HitInfo {
    // 0 nothing, 1 a part, 2 the ground.
    kind: u32,
    t: f32,
    p: vec3<f32>,
    // Shading and geometric normals, as stored (not yet facing the ray).
    n: vec3<f32>,
    ng: vec3<f32>,
    s: Surface,
    // 1 + the light-table entry of the part hit, if it emits (0 if not).
    emitter: u32,
};

fn ground_surface() -> Surface {
    var s: Surface;
    s.bump = vec4<f32>(0.0);
    s.albedo = g.ground.rgb;
    s.metallic = 0.0;
    s.r_along = 1.0;
    s.r_across = 1.0;
    s.transmission = 0.0;
    s.ior = 1.0;
    s.clearcoat = 0.0;
    s.coat_roughness = 1.0;
    s.emission = vec3<f32>(0.0);
    s.axis = vec3<f32>(1.0, 0.0, 0.0);
    return s;
}

fn find_hit(o: vec3<f32>, d: vec3<f32>) -> HitInfo {
    var h: HitInfo;
    let hit = trace_scene(o, d, INF, false);
    let tg = ground_hit(o, d);
    if (hit.inst == 0xffffffffu && tg == INF) {
        h.kind = 0u;
        return h;
    }
    if (tg < hit.t) {
        h.kind = 2u;
        h.t = tg;
        h.p = o + d * tg;
        h.p.z = g.ground.w;
        h.n = vec3<f32>(0.0, 0.0, 1.0);
        h.ng = h.n;
        if ((g.params.z & 128u) != 0u) {
            // The ground's own material, in world coordinates.
            let id = mat4x4<f32>(
                vec4<f32>(1.0, 0.0, 0.0, 0.0),
                vec4<f32>(0.0, 1.0, 0.0, 0.0),
                vec4<f32>(0.0, 0.0, 1.0, 0.0),
                vec4<f32>(0.0, 0.0, 0.0, 1.0),
            );
            let gm = materials[g.counts.y];
            h.s = surface_at(gm, h.p, id);
            if (gm.tex0.x + gm.tex0.y + gm.tex0.z > 0.5) {
                h.s = textured(h.s, gm, h.p, h.n, h.p, h.n, h.n, h.n, id, ray_len + tg);
                if (h.s.bump.w > 0.5) {
                    h.n = h.s.bump.xyz;
                }
            }
        } else {
            h.s = ground_surface();
        }
        return h;
    }
    h.kind = 1u;
    h.t = hit.t;
    let inst = instances[hit.inst];
    h.emitter = inst.info.z;
    let tri = tris[hit.tri];
    let m = materials[inst.info.y];
    let w0 = 1.0 - hit.u - hit.v;
    let pm = tri.p0.xyz + tri.e1.xyz * hit.u + tri.e2.xyz * hit.v;
    h.p = (inst.to_world * vec4<f32>(pm, 1.0)).xyz;
    h.ng = normalize((inst.to_world * vec4<f32>(cross(tri.e1.xyz, tri.e2.xyz), 0.0)).xyz);
    let i0 = bitcast<u32>(tri.p0.w);
    let i1 = bitcast<u32>(tri.e1.w);
    let i2 = bitcast<u32>(tri.e2.w);
    let nm = data[i0].xyz * w0 + data[i1].xyz * hit.u + data[i2].xyz * hit.v;
    h.n = normalize((inst.to_world * vec4<f32>(nm, 0.0)).xyz);
    h.s = surface_at(m, pm, inst.to_world);
    if (m.tex0.x + m.tex0.y + m.tex0.z > 0.5) {
        // The flat normal, outward as the stored normals point (the
        // projection picks a face by it, as the working render does).
        var ngm = normalize(cross(tri.e1.xyz, tri.e2.xyz));
        if (dot(ngm, nm) < 0.0) {
            ngm = -ngm;
        }
        let ngw = normalize((inst.to_world * vec4<f32>(ngm, 0.0)).xyz);
        h.s = textured(h.s, m, pm, ngm, h.p, ngw, nm, h.n, inst.to_world, ray_len + hit.t);
        if (h.s.bump.w > 0.5) {
            h.n = h.s.bump.xyz;
        }
    }
    // Seen through a cut: the inside of a closed part. Shade it as the cap
    // on the plane the ray last crossed, flat section colour.
    if (clip_count() > 0u && dot(h.ng, d) > 0.0) {
        let cap = cap_crossing(o, d, hit.t);
        if (cap.w > 0.0) {
            h.t = cap.w;
            h.p = o + d * cap.w;
            // The plane's normal points into the removed side, where the
            // ray came from.
            h.ng = cap.xyz;
            h.n = h.ng;
            h.s.albedo = m.section.rgb;
            h.s.metallic = 0.0;
            h.s.r_along = 1.0;
            h.s.r_across = 1.0;
            h.s.transmission = 0.0;
            h.s.ior = 1.0;
            h.s.clearcoat = 0.0;
            h.s.emission = vec3<f32>(0.0);
            h.emitter = 0u;
        }
    }
    return h;
}

// ── The studio sweep ───────────────────────────────────────────────────

// The backdrop seen directly (by the camera, or in a mirror or through
// glass) toward d: the dome, except just above the horizon, where it
// blends up from the open ground's own radiance, as a studio floor curves
// up into the wall, so the floor meets the backdrop without a line. Light
// that reaches surfaces from the dome is not changed.
fn backdrop(d: vec3<f32>) -> vec3<f32> {
    let c = dome(d);
    if ((g.params.z & 16u) == 0u || d.z < 0.0) {
        return c;
    }
    let t = clamp(d.z / max(g.sweep.w, 1e-6), 0.0, 1.0);
    return mix(g.sweep.rgb, c, t * t * (3.0 - 2.0 * t));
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

// As `sun_shadow`, for light that comes from distance `tmax` along d (a
// lamp): only what lies before it casts shadow.
fn shadow_to(o_in: vec3<f32>, d: vec3<f32>, tmax: f32) -> vec4<f32> {
    if (ground_hit(o_in, d) < tmax) {
        return vec4<f32>(0.0);
    }
    if (trace_scene(o_in, d, tmax, true).inst == 0xffffffffu) {
        return vec4<f32>(1.0, 1.0, 1.0, 0.0);
    }
    if ((g.params.z & 64u) == 0u) {
        // No transmissive part in the scene.
        return vec4<f32>(0.0);
    }
    var o = o_in;
    var t = vec3<f32>(1.0);
    var left = tmax;
    for (var k = 0u; k < 16u; k++) {
        let h = find_hit(o, d);
        if (h.kind == 0u || h.t >= left) {
            return vec4<f32>(t, 1.0);
        }
        left -= h.t;
        let tr = h.s.transmission * (1.0 - h.s.metallic);
        if (h.kind == 2u || tr <= 0.0) {
            return vec4<f32>(0.0);
        }
        let entering = dot(h.ng, d) < 0.0;
        // Air to glass both ways: through a wall of parallel faces the
        // way out lets through what the way in did.
        let f = fresnel_dielectric(abs(dot(h.ng, d)), 1.0 / h.s.ior);
        t *= tr * (1.0 - f);
        if (entering) {
            t *= h.s.albedo;
        }
        if (max(t.r, max(t.g, t.b)) < 1e-4) {
            return vec4<f32>(0.0);
        }
        o = offset_ray(h.p, select(h.ng, -h.ng, entering));
    }
    return vec4<f32>(0.0);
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
            let f = 1.0 - exp(-h.t / g.misc.y);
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

// For a ray that hit the inside of a part at t_hit: where it came into the
// kept region through a clip plane (xyz: that plane's unit normal, w: the
// distance), or w = 0 when it did not cross one before the hit.
fn cap_crossing(o: vec3<f32>, d: vec3<f32>, t_hit: f32) -> vec4<f32> {
    let n = clip_count();
    let all = (g.params.z & 4u) != 0u;
    var best = vec4<f32>(0.0);
    var best_t = select(0.0, INF, all);
    for (var i = 0u; i < n; i++) {
        let c = g.clip[i];
        let dn = dot(c.xyz, d);
        // Crossing from beyond (removed side) to the kept side.
        if (dn >= 0.0) {
            continue;
        }
        let t = -(dot(c.xyz, o) + c.w) / dn;
        if (t <= 0.0 || t >= t_hit) {
            continue;
        }
        // Any: the last such crossing; All: the first.
        if ((!all && t > best_t) || (all && t < best_t)) {
            best_t = t;
            best = vec4<f32>(c.xyz, t);
        }
    }
    return best;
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
