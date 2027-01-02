// The realtime render's last step: the resolved linear image, exposed,
// through the core's tone curve into the sRGB target.

@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var<uniform> exposure: vec4<f32>;

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs_tone(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(tone_map(textureLoad(hdr, vec2<i32>(at.xy), 0).rgb * exposure.x), 1.0);
}
