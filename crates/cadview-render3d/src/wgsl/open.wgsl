// The light of the open surroundings in closed form and small tables: the
// dome above the horizon, the lit ground (or the dome's lower half) below
// it. Included after `scene.wgsl`. The includer declares
//     var<uniform> open_sky: OpenSky;

struct OpenSky {
    // Radiance of everything below the horizon, seen from above it.
    below: vec4<f32>,
    // The integral of sqrt(d.z) (n . d) over the directions d above the
    // horizon, for n.z from -1 to 1 in 32 steps (four to a vec4).
    tilt: array<vec4<f32>, 9>,
};

// Irradiance on a surface with normal n and nothing around it.
fn open_irradiance(n: vec3<f32>) -> vec3<f32> {
    let x = clamp(n.z * 16.0 + 16.0, 0.0, 32.0);
    let i = min(u32(x), 31u);
    let j = i + 1u;
    let root = mix(open_sky.tilt[i >> 2u][i & 3u], open_sky.tilt[j >> 2u][j & 3u], x - f32(i));
    return g.horizon.rgb * (0.5 * PI * (1.0 + n.z))
        + (g.zenith.rgb - g.horizon.rgb) * root
        + open_sky.below.rgb * (0.5 * PI * (1.0 - n.z));
}

// Radiance toward d.
fn open_radiance(d: vec3<f32>) -> vec3<f32> {
    if (d.z >= 0.0) {
        return dome(d);
    }
    return open_sky.below.rgb;
}
