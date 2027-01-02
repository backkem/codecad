// The scene as the GPU reads it: camera and light (`Globals`), two-level
// bounding volume hierarchy, triangles, placements and materials, with
// their bindings. Filled by `scene.rs`; included by every shader that
// traces rays or shades with the physical materials.

struct Globals {
    // Camera. origin.w: 1 perspective, 0 orthographic. right.w and up.w:
    // half the view's width and height (tangents for perspective, mm for
    // orthographic). back: unit vector toward the viewer.
    cam_origin: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    cam_back: vec4<f32>,
    // width, height, first sample of this pass, samples in this pass.
    size: vec4<u32>,
    // seed, max bounces, flags (1 ground, 2 sun, 4 clip "all", 8 guides,
    // 16 sweep, 32 portals, 64 transmissive parts, 128 ground material),
    // clip planes.
    params: vec4<u32>,
    // Unit direction toward the sun, w: cosine of its angular radius.
    sun_dir: vec4<f32>,
    // Radiance inside the sun's disc, w: its solid angle.
    sun_radiance: vec4<f32>,
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    nadir: vec4<f32>,
    // Ground albedo, w: ground height.
    ground: vec4<f32>,
    // x: clamp on the luminance of indirect contributions (0 = none),
    // y: aerial haze distance of the directly seen ground (0 = none),
    // z: adaptive sampling's target, the standard error of a pixel in 8-bit
    // display levels (0 = off; flag 8 on), w: the exposure (a factor).
    misc: vec4<f32>,
    // x: instances, y: the ground's material (flag 128), z: samples before
    // adaptive sampling may stop a pixel.
    counts: vec4<u32>,
    clip: array<vec4<f32>, 4>,
    // The studio sweep (flag 16): rgb the radiance of the open, lit ground;
    // w the sine of the elevation over which the backdrop seen above the
    // horizon blends from it into the dome.
    sweep: vec4<f32>,
    // x: portals (flag 32).
    portal_count: vec4<u32>,
    // Per portal: corner (w: area), edge u, edge v (a rectangle).
    portals: array<vec4<f32>, 12>,
    // x: entries in the light table, y: where it starts in `data`.
    lights: vec4<u32>,
};

struct Node {
    lo: vec3<f32>,
    first: u32,
    hi: vec3<f32>,
    count: u32,
};

// A triangle in its mesh's frame: first corner and two edges; w holds the
// three vertex indices (bitcast) for the normals.
struct Tri {
    p0: vec4<f32>,
    e1: vec4<f32>,
    e2: vec4<f32>,
};

struct Instance {
    to_object: mat4x4<f32>,
    to_world: mat4x4<f32>,
    // x: root node of the mesh's BVH, y: material index, z: 1 + its entry
    // in the light table if it emits light (0 if not), w: 1 if its colour
    // map cuts holes (alpha test in traversal).
    info: vec4<u32>,
};

struct Mat {
    // rgb base colour, a metallic
    base: vec4<f32>,
    // roughness, transmission, ior, clearcoat
    surface: vec4<f32>,
    // clearcoat roughness, pattern kind (0 flat, 1 bands, 2 brushed), -, -
    coat: vec4<f32>,
    emission: vec4<f32>,
    // pattern axis (mesh frame), w: spacing (bands) or scale (brushed)
    pat_axis: vec4<f32>,
    // pattern origin (mesh frame), w: seed (bitcast)
    pat_origin: vec4<f32>,
    // bands colour, w: strength (bands) or streaks (brushed)
    pat_color: vec4<f32>,
    // x: warp (bands), y: anisotropy (brushed)
    pat_misc: vec4<f32>,
    // section colour of cut faces
    section: vec4<f32>,
    // Image textures (render3d::texture::texturing_rows; zeros for none).
    tex0: vec4<f32>,
    tex1: vec4<f32>,
    tex2: vec4<f32>,
    tex3: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> tlas: array<Node>;
@group(0) @binding(2) var<storage, read> blas: array<Node>;
@group(0) @binding(3) var<storage, read> tris: array<Tri>;
// The vertex normals, then the light table (from g.lights.y): per entry
// four vec4 (see `Light`), then the strings' bulbs (one vec4 each) and the
// emitting parts' triangles in world space (three vec4 each: corner with
// w the running share of the part's area, edge, edge). One buffer, so the
// shader stays within WebGPU's default of eight storage buffers.
@group(0) @binding(4) var<storage, read> data: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> instances: array<Instance>;
@group(0) @binding(6) var<storage, read> materials: array<Mat>;
// The materials' images (render3d::texture): layers of one size.
@group(0) @binding(9) var tex: texture_2d_array<f32>;
@group(0) @binding(10) var tex_samp: sampler;

const PI: f32 = 3.14159265358979;
const INF: f32 = 3.0e38;
// Traversal stack: the build caps the depth at 40 (bvh::MAX_DEPTH).
const STACK: u32 = 42u;
