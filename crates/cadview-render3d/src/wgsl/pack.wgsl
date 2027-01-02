// Packing for the light cache.

// Shared-exponent RGB (9 bits each, 5 bits of exponent), as the texture
// format of that name.
fn pack_rgb9e5(c_in: vec3<f32>) -> u32 {
    let c = clamp(c_in, vec3<f32>(0.0), vec3<f32>(65408.0));
    let m = max(c.r, max(c.g, c.b));
    if (m < 3.1e-5) {
        // Below the smallest exponent: in its steps.
        let q = vec3<u32>(round(c * 16777216.0));
        return q.r | (q.g << 9u) | (q.b << 18u);
    }
    var e = floor(log2(m)) + 1.0;
    if (round(m * exp2(9.0 - e)) > 511.0) {
        e += 1.0;
    }
    e = max(e, -15.0);
    let q = vec3<u32>(round(c * exp2(9.0 - e)));
    return q.r | (q.g << 9u) | (q.b << 18u) | (u32(e + 15.0) << 27u);
}

fn unpack_rgb9e5(w: u32) -> vec3<f32> {
    let q = vec3<f32>(vec3<u32>(w, w >> 9u, w >> 18u) & vec3<u32>(511u));
    return q * exp2(f32(w >> 27u) - 24.0);
}

// Tangent and bitangent of unit n, continuous but for a seam at n.z = -1.
// Duff et al., "Building an Orthonormal Basis, Revisited" (2017).
fn frame_of(n: vec3<f32>) -> mat2x3<f32> {
    let sg = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (sg + n.z);
    let b = n.x * n.y * a;
    return mat2x3<f32>(
        vec3<f32>(1.0 + sg * n.x * n.x * a, sg * b, -sg * n.x),
        vec3<f32>(b, sg + n.y * n.y * a, -n.y),
    );
}
