// Finding the cached light of a surface point (light_cells.rs, which
// documents the cells and has the same lookup in Rust). The includer
// declares
//     var<storage, read> cache: array<u32>;
// laid out as: header (0..2 lattice origin, 3 size of a level 0 cell, 4
// nodes, 5 first word of the table, 6 its index mask, 7 finest level, 8 the
// level parts start at, 9 where the lamps' table starts, 10 where the nodes'
// neighbours start), the nodes from word 16, the hash table, twice eight
// neighbours per node. A cache with no nodes has no table.

const NO_CELL: u32 = 0xffffffffu;
const GROUND_INST: u32 = 0xffffffffu;

struct LightNode {
    pos: vec3<f32>,
    n: vec3<f32>,
    inst: u32,
    size: f32,
};

fn unpack_normal(w: u32) -> vec3<f32> {
    let x = f32(bitcast<i32>(w << 16u) >> 16u) / 32767.0;
    let y = f32(bitcast<i32>(w) >> 16u) / 32767.0;
    var n = vec3<f32>(x, y, 1.0 - abs(x) - abs(y));
    if (n.z < 0.0) {
        let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xy >= vec2<f32>(0.0));
        n = vec3<f32>((1.0 - abs(n.yx)) * s, n.z);
    }
    return normalize(n);
}

fn node_normal(i: u32) -> vec3<f32> {
    return unpack_normal(cache[16u + 8u * i + 3u]);
}

fn node_at(i: u32) -> LightNode {
    let w = 16u + 8u * i;
    var o: LightNode;
    o.pos = vec3<f32>(bitcast<f32>(cache[w]), bitcast<f32>(cache[w + 1u]), bitcast<f32>(cache[w + 2u]));
    o.n = unpack_normal(cache[w + 3u]);
    o.inst = cache[w + 4u];
    o.size = bitcast<f32>(cache[w + 5u]);
    return o;
}

// Does a node lie under another part?
fn node_buried(i: u32) -> bool {
    return (cache[16u + 8u * i + 6u] & 2u) != 0u;
}

// Which of nine sets of ray directions a node sends.
fn node_rays(i: u32) -> u32 {
    return cache[16u + 8u * i + 6u] >> 8u;
}

// light_cells::side_of.
fn side_of(n: vec3<f32>) -> u32 {
    let a = abs(n) * vec3<f32>(1.001, 1.0, 1.002);
    if (a.z >= a.x && a.z >= a.y) {
        return 4u + select(0u, 1u, n.z < 0.0);
    }
    if (a.x >= a.y) {
        return select(0u, 1u, n.x < 0.0);
    }
    return 2u + select(0u, 1u, n.y < 0.0);
}

// The four nodes around a point and their weights; ok false where no cell
// is.
struct Around {
    ids: vec4<u32>,
    w: vec4<f32>,
    ok: bool,
};

fn find_cell(p: vec3<f32>, n: vec3<f32>, on_ground: bool) -> Around {
    var o: Around;
    o.ok = false;
    if (cache[4] == 0u) {
        return o;
    }
    let side = side_of(n);
    var r = p - vec3<f32>(bitcast<f32>(cache[0]), bitcast<f32>(cache[1]), bitcast<f32>(cache[2]));
    // (u, v, depth) along the side's axis.
    if (side < 2u) {
        r = r.yzx;
    } else if (side < 4u) {
        r = r.zxy;
    }
    if (any(r < vec3<f32>(0.0))) {
        return o;
    }
    let table = cache[5];
    let mask = cache[6];
    let size0 = bitcast<f32>(cache[3]);
    for (var level = select(cache[8], 0u, on_ground); level <= cache[7]; level++) {
        let s = size0 / f32(1u << level);
        let c = vec3<u32>(floor(r / vec3<f32>(s, s, 0.25 * s)));
        if (any(c.xy > vec2<u32>(0xffffu)) || c.z > 0xfffffu) {
            return o;
        }
        let k0 = c.x | (c.y << 16u);
        let k1 = c.z | (side << 20u) | (level << 23u) | 0x80000000u;
        var h = (k0 * 0x9e3779b1u) ^ (k1 * 0x85ebca77u);
        h ^= h >> 15u;
        h *= 0x2545f491u;
        h ^= h >> 13u;
        var row = 0u;
        loop {
            h &= mask;
            row = table + 8u * h;
            let k = cache[row + 1u];
            if (k == 0u) {
                return o;
            }
            if (k == k1 && cache[row] == k0) {
                break;
            }
            h++;
        }
        if ((cache[row + 3u] & 1u) != 0u) {
            continue;
        }
        let b = unpack4x8unorm(cache[row + 2u]);
        let f = clamp((fract(r.xy / s) - b.xy) / (b.zw - b.xy), vec2<f32>(0.0), vec2<f32>(1.0));
        o.ids = vec4<u32>(cache[row + 4u], cache[row + 5u], cache[row + 6u], cache[row + 7u]);
        o.w = vec4<f32>((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
        o.ok = true;
        return o;
    }
    return o;
}
