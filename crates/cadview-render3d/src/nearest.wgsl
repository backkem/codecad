// The pyramid over the lamps' shadow maps: in each texel the nearest thing
// to the lamp (the largest near / distance) of the texels it covers one
// level down. `lamp_shadow` in realtime.wgsl bounds its penumbras with it.

@group(0) @binding(0) var maps: texture_depth_2d_array;
@group(0) @binding(1) var finer: texture_2d_array<f32>;
@group(0) @binding(2) var coarser: texture_storage_2d_array<r32float, write>;

// The texels of a level `src` wide that texel `i` of one `to` wide covers.
fn covered(i: u32, src: u32, to: u32) -> vec2<u32> {
    return vec2<u32>(i * src / to, ((i + 1u) * src + to - 1u) / to);
}

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>) {
    let to = textureDimensions(coarser).x;
    if (max(id.x, id.y) >= to) {
        return;
    }
    let src = textureDimensions(maps).x;
    let x = covered(id.x, src, to);
    let y = covered(id.y, src, to);
    var m = 0.0;
    for (var j = y.x; j < y.y; j++) {
        for (var i = x.x; i < x.y; i++) {
            m = max(m, textureLoad(maps, vec2<u32>(i, j), id.z, 0));
        }
    }
    textureStore(coarser, id.xy, id.z, vec4<f32>(m, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8)
fn next(@builtin(global_invocation_id) id: vec3<u32>) {
    let to = textureDimensions(coarser).x;
    if (max(id.x, id.y) >= to) {
        return;
    }
    let src = textureDimensions(finer).x;
    let x = covered(id.x, src, to);
    let y = covered(id.y, src, to);
    var m = 0.0;
    for (var j = y.x; j < y.y; j++) {
        for (var i = x.x; i < x.y; i++) {
            m = max(m, textureLoad(finer, vec2<u32>(i, j), id.z, 0).r);
        }
    }
    textureStore(coarser, id.xy, id.z, vec4<f32>(m, 0.0, 0.0, 0.0));
}
