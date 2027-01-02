// Surfaces: the materials' patterns and textures at a point (mirrors
// cadview_core::scene3d, pattern.rs and texture.rs). Included after
// `scene.wgsl`. The includer provides
//     fn tex_sample(layer: f32, uv: vec2<f32>, lod: f32) -> vec4<f32>
// since a compute shader picks a mip level itself and a fragment shader
// uses screen derivatives.

// cadview_core::scene3d::pcg_hash.
fn pcg(x: u32) -> u32 {
    let state = x * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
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

// Is the surface of an alpha-tested material a hole here? (mip 0)
fn alpha_hole(m: Mat, pm: vec3<f32>, nm: vec3<f32>, pw: vec3<f32>, nw: vec3<f32>) -> bool {
    let at = tex_at(m, pm, nm, pw, nw);
    return tex_sample(m.tex0.x, at.pt.uv, 0.0).a < m.tex1.w;
}

// The textures' effect on surface s of material m (see tex_at for the
// points and normals; n_shade the interpolated normal in the same frames
// as nm and nw; lod the mip level where the includer picks one).
fn textured(s_in: Surface, m: Mat, pm: vec3<f32>, nm: vec3<f32>, pw: vec3<f32>, nw: vec3<f32>, ns_mesh: vec3<f32>, ns_world: vec3<f32>, to_world: mat4x4<f32>, lod: f32) -> Surface {
    var s = s_in;
    let at = tex_at(m, pm, nm, pw, nw);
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
