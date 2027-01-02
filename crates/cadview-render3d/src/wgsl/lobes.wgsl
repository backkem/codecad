// The surfaces' reflection: Fresnel, GGX and the opaque lobes. Included
// after `scene.wgsl` and `surface.wgsl`.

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
