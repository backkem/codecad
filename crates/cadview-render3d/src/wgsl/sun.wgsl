// The sun's direct light: its disc as up to 32 equal small lights, each
// with a shadow map of its own, so penumbras and highlights have the
// disc's true size. Included after `scene.wgsl`. The includer declares
//     var<uniform> sun: Sun;
//     var shadow_maps: texture_depth_2d_array;
//     var shadow_cmp: sampler_comparison;

const SUN_MAX: u32 = 32u;

struct Sun {
    // World to (u, v, depth) of each light's map, rows of a 3x4 matrix.
    maps: array<vec4<f32>, 96>,
    // Unit directions toward the lights; w: the depth range (mm).
    dirs: array<vec4<f32>, 32>,
    // x: lights (0: no sun), y: size of a map's texel (mm), z: the distance
    // between neighbouring lights on the disc (radians), w: texels per mm
    // times 1 / map size, i.e. uv per mm.
    info: vec4<f32>,
};

var<private> sun_seen: array<f32, 32>;

fn sun_uvz(i: u32, p: vec3<f32>) -> vec3<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(sun.maps[3u * i], q), dot(sun.maps[3u * i + 1u], q), dot(sun.maps[3u * i + 2u], q));
}

fn sun_tap(i: u32, q: vec3<f32>, slope: vec2<f32>, by: vec2<f32>) -> f32 {
    return textureSampleCompareLevel(shadow_maps, shadow_cmp, q.xy + by, i32(i), clamp(q.z + dot(slope, by), 0.0, 1.0));
}

// How much of each light reaches p (normal n toward the lit side), into
// `sun_seen`.
//
// One light's shadow has a hard edge; its neighbour's lies a little
// further. Where only some lights are hidden, each map is filtered as wide
// as that step, which the mean distance to what hides them gives, so the
// steps join to a smooth penumbra.
fn see_sun(p: vec3<f32>, n: vec3<f32>) {
    let count = u32(sun.info.x);
    let texel = sun.info.y;
    // Off the surface by about a texel, more where light grazes it.
    let size = f32(textureDimensions(shadow_maps).x);
    var hidden = 0.0;
    var seen = false;
    var gap = 0.0;
    for (var i = 0u; i < count; i++) {
        sun_seen[i] = 1.0;
        let c = dot(n, sun.dirs[i].xyz);
        if (c <= 0.0) {
            sun_seen[i] = 0.0;
            continue;
        }
        let q = sun_uvz(i, p + n * texel * (0.4 + 1.1 * sqrt(1.0 - c * c)));
        if (any(q.xy < vec2<f32>(0.0)) || any(q.xy > vec2<f32>(1.0))) {
            seen = true;
            continue;
        }
        let at = vec2<i32>(clamp(q.xy * size, vec2<f32>(0.0), vec2<f32>(size - 1.0)));
        let d = textureLoad(shadow_maps, at, i32(i), 0);
        if (d < min(q.z, 1.0)) {
            sun_seen[i] = 0.0;
            hidden += 1.0;
            gap += (q.z - d) * sun.dirs[i].w;
        } else {
            seen = true;
        }
    }
    // All or nothing: no penumbra here, and nothing to reach past a thin
    // part for.
    if (hidden == 0.0 || !seen) {
        return;
    }
    let stride = gap / hidden * sun.info.z;
    let r = max(0.6 * stride, 0.75 * texel) * sun.info.w;
    for (var i = 0u; i < count; i++) {
        let c = dot(n, sun.dirs[i].xyz);
        if (c <= 0.0) {
            continue;
        }
        let q = sun_uvz(i, p + n * texel * (0.4 + 1.1 * sqrt(1.0 - c * c)));
        if (any(q.xy < vec2<f32>(0.0)) || any(q.xy > vec2<f32>(1.0))) {
            continue;
        }
        // The surface itself is nearer or farther at the other taps: its
        // depth changes by this much per uv, along its own plane.
        let across = vec2<f32>(dot(n, sun.maps[3u * i].xyz), dot(n, sun.maps[3u * i + 1u].xyz));
        let slope = across / (max(c, 0.1) * sun.dirs[i].w * sun.info.w * sun.info.w);
        var s = sun_tap(i, q, slope, vec2<f32>(0.0));
        s += sun_tap(i, q, slope, r * vec2<f32>(0.95, 0.31));
        s += sun_tap(i, q, slope, r * vec2<f32>(0.0, 1.0));
        s += sun_tap(i, q, slope, r * vec2<f32>(-0.95, 0.31));
        s += sun_tap(i, q, slope, r * vec2<f32>(-0.59, -0.81));
        s += sun_tap(i, q, slope, r * vec2<f32>(0.59, -0.81));
        sun_seen[i] = s / 6.0;
    }
}

// Irradiance of the sun at p, every light weighted by its cosine.
fn sun_irradiance(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let count = u32(sun.info.x);
    if (count == 0u) {
        return vec3<f32>(0.0);
    }
    see_sun(p, n);
    var e = 0.0;
    for (var i = 0u; i < count; i++) {
        e += sun_seen[i] * max(dot(n, sun.dirs[i].xyz), 0.0);
    }
    return g.sun_radiance.rgb * (g.sun_radiance.w * e / f32(count));
}
