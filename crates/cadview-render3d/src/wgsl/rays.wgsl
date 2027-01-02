// Rays through the scene: the two-level hierarchy, the ground plane, clip
// planes with their cut faces, and the surface a ray meets. Included after
// `scene.wgsl` and `surface.wgsl`. The includer provides
//     fn tex_lod(m: Mat, dist: f32) -> f32
// the mip level for a point at path length dist.

// Distance travelled along the path before the current ray (the camera
// ray's length so far), for the textures' level of detail.
var<private> ray_len: f32 = 0.0;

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
    // The instance hit, and its interpolated normal without a normal map
    // (kind 1); 1 + the clip plane whose cut face was hit (0: none).
    inst: u32,
    ns: vec3<f32>,
    cut: u32,
};

// The plane of the last `cap_crossing`.
var<private> cap_plane: u32;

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
                h.s = textured(h.s, gm, h.p, h.n, h.p, h.n, h.n, h.n, id, tex_lod(gm, ray_len + tg));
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
    h.inst = hit.inst;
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
    h.ns = h.n;
    h.s = surface_at(m, pm, inst.to_world);
    if (m.tex0.x + m.tex0.y + m.tex0.z > 0.5) {
        // The flat normal, outward as the stored normals point (the
        // projection picks a face by it, as the working render does).
        var ngm = normalize(cross(tri.e1.xyz, tri.e2.xyz));
        if (dot(ngm, nm) < 0.0) {
            ngm = -ngm;
        }
        let ngw = normalize((inst.to_world * vec4<f32>(ngm, 0.0)).xyz);
        h.s = textured(h.s, m, pm, ngm, h.p, ngw, nm, h.n, inst.to_world, tex_lod(m, ray_len + hit.t));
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
            h.cut = cap_plane + 1u;
        }
    }
    return h;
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
            cap_plane = i;
        }
    }
    return best;
}

// How much light reaches o along d from distance `tmax`: 0 behind anything
// opaque or the ground, tinted through glass (see `sun_shadow` in
// trace.wgsl). w: 1 if the ray crossed glass.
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
