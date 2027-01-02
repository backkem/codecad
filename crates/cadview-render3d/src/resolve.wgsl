// The path tracer's last step: the mean of the accumulated samples, times
// the exposure, through the core's tone curve into the sRGB target (the
// hardware encodes the linear output).

struct Resolve {
    // width, height, 1: divide by the pixel's sample count (accum.w; 0 for
    // the denoiser's result, already a mean), -
    size: vec4<u32>,
    // x: exposure
    scale: vec4<f32>,
};

@group(0) @binding(0) var<uniform> r: Resolve;
@group(0) @binding(1) var<storage, read> accum: array<vec4<f32>>;

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs_resolve(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let x = min(u32(pos.x), r.size.x - 1u);
    let y = min(u32(pos.y), r.size.y - 1u);
    let a = accum[y * r.size.x + x];
    let n = select(1.0, max(a.w, 1.0), r.size.z == 1u);
    let c = a.rgb / n * r.scale.x;
    return vec4<f32>(tone_map(c), 1.0);
}
