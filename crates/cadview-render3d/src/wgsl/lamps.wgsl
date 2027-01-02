// The lamps (lamps.rs): point and spot lights, a string's bulbs, and small
// emitting parts. Their table follows the light cells in `cache`, from word
// cache[9]: units, spheres, where the spheres start, where the near
// distances start; four rows a unit; a row a sphere.

struct Lamp {
    // Centre (of a group: the mean), radius of each glowing sphere.
    mid: vec3<f32>,
    radius: f32,
    // Radiant intensity of each sphere.
    intensity: vec3<f32>,
    spot: bool,
    part: bool,
    axis: vec3<f32>,
    cos_outer: f32,
    cos_inner: f32,
    // First shadow map, or NO_MAP.
    map: u32,
    first: u32,
    count: u32,
};

const NO_MAP: u32 = 0xffffffffu;
// Rows of light.wgsl's result before the lamps' shares.
const RESULT_HEAD: u32 = 9u;

fn lamp_count() -> u32 {
    return cache[cache[9]];
}

// Rows per node in light.wgsl's result.
fn result_rows() -> u32 {
    return RESULT_HEAD + (lamp_count() + 3u) / 4u;
}

fn lamp_row(w: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(vec4<u32>(cache[w], cache[w + 1u], cache[w + 2u], cache[w + 3u]));
}

fn lamp_at(u: u32) -> Lamp {
    let w = cache[9] + 4u + 16u * u;
    let a = lamp_row(w);
    let b = lamp_row(w + 4u);
    let c = lamp_row(w + 8u);
    var l: Lamp;
    l.mid = a.xyz;
    l.radius = a.w;
    l.intensity = b.rgb;
    l.spot = (cache[w + 7u] & 1u) != 0u;
    l.part = (cache[w + 7u] & 2u) != 0u;
    l.axis = c.xyz;
    l.cos_outer = c.w;
    l.cos_inner = bitcast<f32>(cache[w + 12u]);
    l.map = cache[w + 13u];
    l.first = cache[w + 14u];
    l.count = cache[w + 15u];
    return l;
}

fn bulb_at(i: u32) -> vec3<f32> {
    return lamp_row(cache[9] + cache[cache[9] + 2u] + 4u * i).xyz;
}

fn lamp_near(u: u32) -> f32 {
    return bitcast<f32>(cache[cache[9] + cache[cache[9] + 3u] + u]);
}

// Is emitting part e of the tracer's light table (counted without the
// lights) one of the lamps?
fn part_is_lamp(e: u32) -> bool {
    return cache[cache[9] + cache[cache[9] + 3u] + lamp_count() + e] != 0u;
}

// What a sphere at c sends toward x, per unit cosine there.
fn lamp_light(l: Lamp, c: vec3<f32>, x: vec3<f32>) -> vec3<f32> {
    let v = x - c;
    let d2 = max(dot(v, v), max(l.radius * l.radius, 1e-6));
    var f = 1.0 / d2;
    if (l.spot) {
        f *= smoothstep(l.cos_outer, l.cos_inner, dot(v, l.axis) / sqrt(d2));
    }
    return l.intensity * f;
}

// ── Shadow maps ────────────────────────────────────────────────────────

// One face: its axes, and the tangent of half its opening. Faces are a
// little wider than they need be, so that filtering stays on them.
struct Face {
    right: vec3<f32>,
    up: vec3<f32>,
    ahead: vec3<f32>,
    tangent: f32,
};

fn lamp_face(l: Lamp, face: u32) -> Face {
    var f: Face;
    if (l.spot && l.cos_outer >= 0.45) {
        let b = frame_of(l.axis);
        f.right = b[0];
        f.up = b[1];
        f.ahead = l.axis;
        f.tangent = 1.02 * sqrt(1.0 - l.cos_outer * l.cos_outer) / l.cos_outer;
        return f;
    }
    let s = select(1.0, -1.0, (face & 1u) != 0u);
    let k = face / 2u;
    f.ahead = s * vec3<f32>(f32(k == 0u), f32(k == 1u), f32(k == 2u));
    f.right = f.ahead.yzx;
    f.up = f.ahead.zxy;
    f.tangent = 1.01;
    return f;
}

// The face that direction v from the lamp falls on.
fn face_of(l: Lamp, v: vec3<f32>) -> u32 {
    if (l.spot && l.cos_outer >= 0.45) {
        return 0u;
    }
    let a = abs(v);
    if (a.x >= a.y && a.x >= a.z) {
        return select(0u, 1u, v.x < 0.0);
    }
    if (a.y >= a.z) {
        return select(2u, 3u, v.y < 0.0);
    }
    return select(4u, 5u, v.z < 0.0);
}
