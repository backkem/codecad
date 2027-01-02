//! The realtime render: the presentation render's scene, materials and
//! light in one raster pass per frame.
//!
//! Light that does not depend on the camera is worked out once per scene
//! and kept on the surfaces ([`crate::light_cells`]): `light.wgsl` sends rays
//! from every node, notes what each meets, and lets light move along those
//! links. Lamps stand still, so their shadow maps are drawn once per scene
//! too ([`crate::lamps`]). What is left per frame (`realtime.wgsl`):
//!
//! 1. **Shadow maps** of the sun, one for each of up to 32 points on its
//!    disc, drawn again only when the sun or the scene moves (the studio's
//!    key light turns with the camera).
//! 2. **The light cache** for that sun: its light at every node, a few
//!    rounds of bounces along the links, one pass to add up. No rays.
//! 3. **Surfaces** into a linear half-float target with 4x MSAA: a depth
//!    pass, then shading with the tracer's own materials and lobes, cut
//!    faces, ground and backdrop, then glass.
//! 4. **Tone curve** on the resolved image, as the tracer does.
//!
//! A frame depends on the scene and the camera only, never on earlier
//! frames, once the links are complete; until then [`Renderer3d::render`]
//! returns `Partial`.
//!
//! The light and the shadow maps belong to the scene at rest
//! ([`Frame3d::at_rest`]): they hold the finest of a part's authored levels
//! and a camera-facing card as it is placed. So they last as long as the
//! scene does, wherever the camera goes; a frame that draws a coarser level
//! takes the light of the finest. Nothing has to be reset between frames.
//!
//! Not the tracer's light yet: what smooth metal and glass mirror is the
//! blurred surroundings, and glass does not bend or tint what is behind it
//! and casts no shadow in the sun (lamps do shine through it, tinted).

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

use cadview_core::scene3d::{mat_vec, Environment, Frame3d, Material, RenderMesh, MAX_CLIP_PLANES};
use cadview_core::solid::{Point3, Vec3};
use wgpu::util::DeviceExt;

use crate::gpu_scene::{
    bound, buffer_entry, globals, level_irradiance, mat_f32, materials, mesh_key, push_f32,
    push_u32, shared_wgsl, timed, v4, SceneBuffers, SceneCache, INSTANCE_SIZE, INSTANCE_TURNED,
    TONE_WGSL,
};
use crate::lamps::Lamps;
use crate::light_cells::{CellSettings, LightCells};
use crate::raster::{MeshBuffers, SAMPLE_COUNT};
use crate::trace::TraceSettings;
use crate::{Gpu, Progress, Quality, Render3dError, Renderer3d, Target, TARGET_FORMAT};

const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;
/// Points on the sun's disc, each with a shadow map: for a soft box, and
/// for a small sun (whose maps are then twice as fine for the same memory).
const SOFT_LIGHTS: usize = 32;
const SHARP_LIGHTS: usize = 8;
/// Above this angular radius (radians) the sun is a soft box.
const SOFT_RADIUS: f64 = 0.035;
/// Side of a shadow map for a soft box (pixels); twice that for a small sun.
const SHADOW_SIZE: u32 = 1024;
const LAMP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Words of `light.wgsl`'s links per node, and one more per lamp; bytes of
/// its state and of its result, and 16 more per four lamps; rays per node.
const LINK_WORDS: u64 = 260;
const RAYS: u32 = 256;
const STATE_BYTES: u64 = 48;
const RESULT_BYTES: u64 = 144;
/// The header word of the light cells that says where the lamps start.
const LAMPS_AT: usize = 9;
/// Nodes whose rays one pass traces.
const NODES_PER_PASS: u32 = 2048;
/// Rounds of bounces.
const ROUNDS: u32 = 10;
const LUT_SIZE: [u32; 2] = [128, 32];
/// Bytes between the dynamic uniform slots that name the shadow map.
const LAYER_STRIDE: u64 = 256;

/// Settings of the realtime render.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RealtimeSettings {
    pub cells: CellSettings,
    /// Work out the light cache. Off: the open sky's light everywhere, with
    /// the sun's shadows but no occlusion and no bounced light.
    pub cache: bool,
    /// Draw a frame while the cache is being filled (with the open sky's
    /// light). Off for headless renders, which wait for it.
    pub preview: bool,
}

impl Default for RealtimeSettings {
    fn default() -> Self {
        RealtimeSettings {
            cells: CellSettings::default(),
            cache: true,
            preview: false,
        }
    }
}

/// What the last frame needed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RealtimeStats {
    /// Light cells and nodes of the scene.
    pub cells: usize,
    pub nodes: usize,
    /// Lamps (bulbs of a long string count in groups).
    pub lamps: usize,
    /// CPU time covering the surfaces with cells (ms).
    pub cells_ms: f64,
    /// CPU time building hierarchies and packing the scene (ms).
    pub scene_ms: f64,
    /// Wall time tracing the links, waited for (ms; 0 in the browser).
    pub links_ms: f64,
    /// This frame drew shadow maps and moved the sun's light.
    pub relit: bool,
}

/// The sun as its shadow maps see it.
struct SunMaps {
    /// `Sun` in `wgsl/sun.wgsl`.
    bytes: Vec<u8>,
    count: usize,
    size: u32,
}

struct Shadows {
    size: u32,
    layers: Vec<wgpu::TextureView>,
    all: wgpu::TextureView,
}

/// Everything that depends on the scene but not on the camera.
struct Scene {
    key: Vec<u8>,
    buffers: SceneBuffers,
    nodes: u32,
    /// Nodes whose links are traced.
    traced: u32,
    cache: wgpu::Buffer,
    links: wgpu::Buffer,
    state: wgpu::Buffer,
    gathered: wgpu::Buffer,
    result: wgpu::Buffer,
    lamps: Lamps,
    /// Where the lamps are in `cache` (bytes).
    lamps_at: u64,
    lamp_maps: LampMaps,
    /// Per instance: every item of the scene at rest.
    kinds: Vec<Kind>,
    /// What casts shadows, whatever the camera.
    cast: Draws,
    /// What the last frame drew, and the instances in it: other authored
    /// levels from other places.
    draws: Draws,
    drawn: Vec<u32>,
    /// The world boxes of what casts shadows.
    casters: Vec<[Vec3; 8]>,
}

/// The lamps' shadow maps, drawn once.
struct LampMaps {
    layers: Vec<wgpu::TextureView>,
    all: wgpu::TextureView,
    /// The pyramid over them, and each of its levels.
    nearest: wgpu::TextureView,
    levels: Vec<wgpu::TextureView>,
    drawn: bool,
}

impl LampMaps {
    fn new(device: &wgpu::Device, lamps: &Lamps) -> LampMaps {
        let t = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d_lamp_maps"),
            size: wgpu::Extent3d {
                width: lamps.map_size.max(1),
                height: lamps.map_size.max(1),
                depth_or_array_layers: lamps.layers.max(1),
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: LAMP_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = |first, count, dimension| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(dimension),
                base_array_layer: first,
                array_layer_count: count,
                ..Default::default()
            })
        };
        let side = (lamps.map_size / 2).max(1);
        let levels = side.ilog2() + 1;
        let pyramid = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d_lamp_nearest"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: lamps.layers.max(1),
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let level = |first, count| {
            pyramid.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                base_mip_level: first,
                mip_level_count: count,
                ..Default::default()
            })
        };
        LampMaps {
            nearest: level(0, None),
            levels: (0..levels).map(|i| level(i, Some(1))).collect(),
            layers: (0..lamps.layers)
                .map(|i| view(i, Some(1), wgpu::TextureViewDimension::D2))
                .collect(),
            all: view(0, None, wgpu::TextureViewDimension::D2Array),
            drawn: false,
        }
    }
}

struct Group {
    mesh: usize,
    instances: std::ops::Range<u32>,
    alpha: bool,
    /// Its back faces are never seen, unless it is cut.
    closed: bool,
}

/// Does the mesh bound a solid: every edge used once each way, the normals
/// outward?
fn closed(mesh: &RenderMesh) -> bool {
    let mut ids = HashMap::new();
    let id: Vec<u32> = (mesh.positions.iter())
        .map(|p| {
            // 0.0 and -0.0 are one place.
            let k = [p.x, p.y, p.z].map(|v| (v + 0.0).to_bits());
            let next = ids.len() as u32;
            *ids.entry(k).or_insert(next)
        })
        .collect();
    let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
    let mut volume = 0.0;
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| mesh.positions[i as usize] - Point3::ORIGIN);
        volume += a.dot(b.cross(c));
        for k in 0..3 {
            let (a, b) = (id[t[k] as usize], id[t[(k + 1) % 3] as usize]);
            if a != b {
                *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            }
        }
    }
    volume > 0.0 && edges.values().all(|n| *n == 0)
}

/// Items grouped by mesh, opaque and glass apart.
struct Draws {
    ids: wgpu::Buffer,
    opaque: Vec<Group>,
    glass: Vec<Group>,
}

/// What an instance is drawn as.
struct Kind {
    mesh: Arc<RenderMesh>,
    /// Index among the scene's items.
    index: usize,
    glass: bool,
    /// Some instance of the mesh has holes.
    alpha: bool,
    closed: bool,
}

impl Draws {
    /// Instances `list` (ascending), those of a mesh together.
    fn new(device: &wgpu::Device, kinds: &[Kind], list: &[u32]) -> Draws {
        let mut groups: BTreeMap<(bool, usize), Vec<u32>> = BTreeMap::new();
        let mut order: HashMap<usize, usize> = HashMap::new();
        for &i in list {
            let k = &kinds[i as usize];
            let next = order.len();
            let at = *order.entry(mesh_key(&k.mesh)).or_insert(next);
            groups.entry((k.glass, at)).or_default().push(i);
        }
        let mut ids: Vec<u8> = Vec::new();
        let (mut opaque, mut glass) = (Vec::new(), Vec::new());
        for ((is_glass, _), list) in groups {
            let first = (ids.len() / 4) as u32;
            push_u32(&mut ids, &list);
            let k = &kinds[list[0] as usize];
            let g = Group {
                mesh: mesh_key(&k.mesh),
                instances: first..first + list.len() as u32,
                alpha: k.alpha,
                closed: k.closed,
            };
            if is_glass {
                glass.push(g);
            } else {
                opaque.push(g);
            }
        }
        if ids.is_empty() {
            push_u32(&mut ids, &[0]);
        }
        Draws {
            ids: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("render3d_realtime_ids"),
                contents: &ids,
                usage: wgpu::BufferUsages::VERTEX,
            }),
            opaque,
            glass,
        }
    }
}

struct Scratch {
    width: u32,
    height: u32,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    hdr: wgpu::TextureView,
}

struct Pipelines {
    depth: wgpu::RenderPipeline,
    depth_front: wgpu::RenderPipeline,
    part: wgpu::RenderPipeline,
    part_front: wgpu::RenderPipeline,
    cap: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    ground: wgpu::RenderPipeline,
    around: wgpu::RenderPipeline,
    cast: wgpu::RenderPipeline,
    cast_holes: wgpu::RenderPipeline,
    cast_lamp: wgpu::RenderPipeline,
    cast_lamp_holes: wgpu::RenderPipeline,
    ball: wgpu::RenderPipeline,
    tone: wgpu::RenderPipeline,
    links: wgpu::ComputePipeline,
    sun_nodes: wgpu::ComputePipeline,
    bounce: wgpu::ComputePipeline,
    gather: wgpu::ComputePipeline,
    average: wgpu::ComputePipeline,
    nearest: [wgpu::ComputePipeline; 2],
}

/// The realtime renderer: pipelines, the scene's cached light, and the
/// targets of the last size drawn.
pub struct RealtimeRenderer {
    p: Pipelines,
    draw_scene: wgpu::BindGroupLayout,
    draw_light: wgpu::BindGroupLayout,
    cast_light: wgpu::BindGroupLayout,
    tone_layout: wgpu::BindGroupLayout,
    trace_scene: wgpu::BindGroupLayout,
    trace_light: wgpu::BindGroupLayout,
    solve_scene: wgpu::BindGroupLayout,
    solve_light: wgpu::BindGroupLayout,
    nearest_maps: [wgpu::BindGroupLayout; 2],
    shadow_cmp: wgpu::Sampler,
    lamp_cmp: wgpu::Sampler,
    lut: wgpu::TextureView,
    lut_samp: wgpu::Sampler,
    settings: RealtimeSettings,
    cache: SceneCache,
    meshes: MeshBuffers,
    scene: Option<Scene>,
    shadows: Option<Shadows>,
    /// What the shadow maps and the cached light were made for.
    lit: Option<Vec<u8>>,
    scratch: Option<Scratch>,
    stats: RealtimeStats,
}

/// A film is rendered on a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
const _: () = {
    const fn send<T: Send>() {}
    send::<RealtimeRenderer>();
};

/// Is `m` see-through? Drawn blended, and ignored by light.
fn is_glass(m: &Material) -> bool {
    m.transmission * (1.0 - m.metallic) > 0.5
}

/// Radiance of what lies below the horizon, seen from above it: the lit
/// open ground, or the dome's lower half without one.
fn below(frame: &Frame3d<'_>) -> [f64; 3] {
    match frame.ground {
        Some(g) => {
            let e = level_irradiance(frame);
            std::array::from_fn(|k| g.color[k].clamp(0.0, 1.0) * e[k] / PI)
        }
        None => frame.environment.dome.ground,
    }
}

/// The integral of `sqrt(d.z) (n . d)+` over the directions above the
/// horizon, for a normal with this z.
fn root_irradiance(nz: f64) -> f64 {
    let nx = (1.0 - nz * nz).max(0.0).sqrt();
    let n = 400;
    let mut sum = 0.0;
    for i in 0..n {
        // z = t^2 evens out the square root.
        let t = (i as f64 + 0.5) / n as f64;
        let z = t * t;
        let (a, b) = (nx * (1.0 - z * z).sqrt(), nz * z);
        // The integral over azimuth of (a cos phi + b)+.
        let ring = if b >= a {
            2.0 * PI * b
        } else if b <= -a {
            0.0
        } else {
            let phi = (-b / a).acos();
            2.0 * (a * phi.sin() + b * phi)
        };
        sum += t * ring * 2.0 * t / n as f64;
    }
    sum
}

/// `OpenSky` in `wgsl/open.wgsl`.
fn open_sky(frame: &Frame3d<'_>) -> Vec<u8> {
    static TILT: OnceLock<[f32; 36]> = OnceLock::new();
    let tilt = TILT.get_or_init(|| {
        std::array::from_fn(|i| root_irradiance((i as f64 / 16.0 - 1.0).min(1.0)) as f32)
    });
    let mut b = Vec::with_capacity(160);
    push_f32(&mut b, &v4(below(frame), 0.0));
    push_f32(&mut b, tilt);
    b
}

/// Two tables over roughness (rows) as RGBA: the dome's blur toward a
/// direction of elevation z = 2 x - 1 (the share of the lobe above the
/// horizon, and its mean of sqrt(z)), and the share of light a GGX surface
/// reflects at cosine x, as factors of Schlick's f0 and f90.
fn lut() -> &'static [[f32; 4]] {
    static LUT: OnceLock<Vec<[f32; 4]>> = OnceLock::new();
    LUT.get_or_init(|| {
        const N: u32 = 256;
        let [w, h] = LUT_SIZE;
        // Hammersley points.
        let points: Vec<(f64, f64)> = (0..N)
            .map(|i| {
                (
                    (i as f64 + 0.5) / N as f64,
                    i.reverse_bits() as f64 / 2f64.powi(32),
                )
            })
            .collect();
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            let r = y as f64 / (h - 1) as f64;
            let a = (r * r).max(1e-3);
            // Half vectors about +Z, distributed as GGX.
            let half: Vec<Vec3> = points
                .iter()
                .map(|(u, v)| {
                    let c = ((1.0 - u) / (1.0 + (a * a - 1.0) * u)).sqrt();
                    let s = (1.0 - c * c).max(0.0).sqrt();
                    let phi = 2.0 * PI * v;
                    Vec3::new(s * phi.cos(), s * phi.sin(), c)
                })
                .collect();
            for x in 0..w {
                let t = x as f64 / (w - 1) as f64;
                // The dome about d, seen along d.
                let z = 2.0 * t - 1.0;
                let d = Vec3::new((1.0 - z * z).max(0.0).sqrt(), 0.0, z);
                let (tx, ty) = (Vec3::new(-d.z, 0.0, d.x), Vec3::new(0.0, 1.0, 0.0));
                let (mut above, mut root, mut weight) = (0.0, 0.0, 0.0);
                // The share reflected at cosine t.
                let nv = t.max(1e-3);
                let v = Vec3::new((1.0 - nv * nv).max(0.0).sqrt(), 0.0, nv);
                let (mut scale, mut bias) = (0.0, 0.0);
                let lambda = |c: f64| {
                    let t2 = (1.0 - c * c).max(0.0) / (c * c);
                    0.5 * ((1.0 + a * a * t2).sqrt() - 1.0)
                };
                for m in &half {
                    // View along the normal: l = 2 (m.z) m - z.
                    let c = 2.0 * m.z * m.z - 1.0;
                    if c > 0.0 {
                        let l = tx.scale(2.0 * m.z * m.x) + ty.scale(2.0 * m.z * m.y) + d.scale(c);
                        weight += c;
                        if l.z > 0.0 {
                            above += c;
                            root += c * l.z.sqrt();
                        }
                    }
                    let vm = v.dot(*m);
                    let lz = 2.0 * vm * m.z - nv;
                    if vm > 0.0 && lz > 0.0 {
                        let g2 = 1.0 / (1.0 + lambda(nv) + lambda(lz));
                        let k = g2 * vm / (m.z * nv);
                        let f = (1.0 - vm).powi(5);
                        scale += k * (1.0 - f);
                        bias += k * f;
                    }
                }
                let n = N as f64;
                out.push([
                    (above / weight) as f32,
                    (root / weight) as f32,
                    (scale / n) as f32,
                    (bias / n) as f32,
                ]);
            }
        }
        out
    })
}

/// A half float as an f32.
#[cfg(not(target_arch = "wasm32"))]
fn from_half(h: u16) -> f32 {
    let s = if h & 0x8000 == 0 { 1.0 } else { -1.0 };
    let (e, m) = (i32::from(h >> 10 & 31), f32::from(h & 0x3ff));
    s * if e == 0 {
        m / 16_777_216.0
    } else {
        (1.0 + m / 1024.0) * 2f32.powi(e - 15)
    }
}

/// An f32 (finite, below 65504) as a half float, rounded to nearest.
fn half(v: f32) -> u16 {
    let s = if v.is_sign_negative() { 0x8000 } else { 0 };
    let a = v.abs();
    if a < 6.103_515_6e-5 {
        return s | (a * 16_777_216.0).round() as u16;
    }
    let bits = a.to_bits() + 0x1000;
    s | (((bits >> 23) - 112) << 10 | (bits >> 13) & 0x3ff) as u16
}

/// The sun's disc as points with a shadow map each, covering `casters`.
fn sun_maps(frame: &Frame3d<'_>, casters: &[[Vec3; 8]]) -> SunMaps {
    let sun = frame.environment.sun;
    let radius = sun.map_or(0.0, |s| s.cos_radius.clamp(-1.0, 1.0).acos());
    let (count, size) = match sun {
        None => (0, 1),
        Some(_) if radius > SOFT_RADIUS => (SOFT_LIGHTS, SHADOW_SIZE),
        Some(_) => (SHARP_LIGHTS, 2 * SHADOW_SIZE),
    };
    let mut maps = vec![[0.0f32; 4]; 96];
    let mut dirs = [[0.0f32; 4]; 32];
    let mut texel = 0.0f64;
    if let Some(s) = sun {
        let c = s.direction;
        // Any frame across the light; z up where it can be.
        let side = if c.z.abs() < 0.99 { Vec3::Z } else { Vec3::X };
        let t = side.cross(c).normalized().unwrap_or(Vec3::X);
        let b = c.cross(t);
        let golden = PI * (3.0 - 5f64.sqrt());
        // Directions uniform in solid angle, on a sunflower spiral.
        let lights: Vec<Vec3> = (0..count)
            .map(|i| {
                let z = 1.0 - (i as f64 + 0.5) / count as f64 * (1.0 - s.cos_radius);
                let r = (1.0 - z * z).max(0.0).sqrt();
                let phi = golden * i as f64;
                t.scale(r * phi.cos()) + b.scale(r * phi.sin()) + c.scale(z)
            })
            .collect();
        // One scale for every map, so a texel is the same everywhere.
        let extents: Vec<([Vec3; 3], [[f64; 2]; 3])> = lights
            .iter()
            .map(|l| {
                let u = b.cross(*l).normalized().unwrap_or(t);
                let axes = [u, l.cross(u), l.scale(-1.0)];
                let mut e = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
                for p in casters.iter().flatten() {
                    for (k, a) in axes.iter().enumerate() {
                        let v = a.dot(*p);
                        e[k] = [e[k][0].min(v), e[k][1].max(v)];
                    }
                }
                if casters.is_empty() {
                    e = [[0.0, 1.0]; 3];
                }
                (axes, e)
            })
            .collect();
        let widest = extents
            .iter()
            .flat_map(|(_, e)| [e[0][1] - e[0][0], e[1][1] - e[1][0]])
            .fold(1e-6, f64::max);
        // Two texels of margin each side.
        texel = widest / (size - 4) as f64;
        let scale = 1.0 / (texel * size as f64);
        for (i, (axes, e)) in extents.iter().enumerate() {
            for k in 0..2 {
                let mid = 0.5 * (e[k][0] + e[k][1]);
                let a = axes[k].scale(scale);
                maps[3 * i + k] = v4([a.x, a.y, a.z], 0.5 - mid * scale);
            }
            let range = (e[2][1] - e[2][0]).max(1e-6) * 1.002;
            let a = axes[2].scale(1.0 / range);
            let near = e[2][0] - 0.001 * range;
            maps[3 * i + 2] = v4([a.x, a.y, a.z], -near / range);
            dirs[i] = v4([lights[i].x, lights[i].y, lights[i].z], range);
        }
    }
    let mut bytes = Vec::with_capacity(129 * 16);
    maps.iter()
        .chain(&dirs)
        .for_each(|r| push_f32(&mut bytes, r));
    // Neighbours on the disc are about this far apart (radians).
    let gap = radius * (PI / count.max(1) as f64).sqrt();
    push_f32(
        &mut bytes,
        &[
            count as f32,
            texel as f32,
            gap as f32,
            (1.0 / (texel * size as f64).max(1e-30)) as f32,
        ],
    );
    SunMaps { bytes, count, size }
}

/// What the cached links depend on: geometry, materials, cuts and ground.
fn scene_key(frame: &Frame3d<'_>, settings: &RealtimeSettings, lamps: &Lamps) -> Vec<u8> {
    let mut k = materials(frame);
    k.extend(lamps.key());
    for it in &frame.items {
        k.extend_from_slice(&(mesh_key(it.mesh) as u64).to_le_bytes());
        push_f32(&mut k, &mat_f32(&it.model));
    }
    for t in frame.textures {
        k.extend_from_slice(&(Arc::as_ptr(t) as usize as u64).to_le_bytes());
    }
    for c in &frame.clip_planes {
        push_f32(&mut k, &c.map(|v| v as f32));
    }
    k.push(u8::from(
        frame.clip_mode == cadview_core::scene3d::ClipMode::All,
    ));
    if let Some(g) = frame.ground {
        push_f32(&mut k, &v4(g.color, g.z));
    }
    k.extend_from_slice(&settings.cells.finest.to_le_bytes());
    k.extend_from_slice(&(settings.cells.max_nodes as u64).to_le_bytes());
    k.push(u8::from(settings.cache));
    k
}

/// What the light in the scene depends on: the sun, the dome, the lamps'
/// brightness.
fn light_key(frame: &Frame3d<'_>) -> Vec<u8> {
    let mut k = Vec::new();
    let d: &Environment = &frame.environment.dome;
    for c in [d.zenith, d.horizon, d.ground] {
        push_f32(&mut k, &v4(c, 0.0));
    }
    if let Some(s) = frame.environment.sun {
        push_f32(
            &mut k,
            &v4([s.direction.x, s.direction.y, s.direction.z], s.cos_radius),
        );
        push_f32(&mut k, &v4(s.radiance, 1.0));
    }
    for l in &frame.lights {
        push_f32(&mut k, &v4(l.intensity, 0.0));
    }
    k
}

/// Wait for the GPU, on native targets.
fn wait(device: &wgpu::Device) -> Result<(), Render3dError> {
    #[cfg(not(target_arch = "wasm32"))]
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| Render3dError::Gpu(format!("poll: {e}")))?;
    let _ = device;
    Ok(())
}

impl RealtimeRenderer {
    /// Compile the shaders and build every pipeline on `device`.
    pub fn new(gpu: Gpu<'_>) -> Self {
        let device = gpu.device;
        let module = |label, parts: &[&str]| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(parts.join("\n").into()),
            })
        };
        let shared = shared_wgsl();
        let common = [
            shared.as_str(),
            include_str!("wgsl/pack.wgsl"),
            include_str!("wgsl/cells.wgsl"),
            include_str!("wgsl/lamps.wgsl"),
            include_str!("wgsl/open.wgsl"),
            include_str!("wgsl/sun.wgsl"),
        ];
        let draw = module(
            "render3d_realtime",
            &[&common[..], &[include_str!("realtime.wgsl")]].concat(),
        );
        let light = module(
            "render3d_light",
            &[&common[..], &[include_str!("light.wgsl")]].concat(),
        );
        let tone = module("render3d_tone", &[TONE_WGSL, include_str!("tone.wgsl")]);

        let fs = wgpu::ShaderStages::FRAGMENT;
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let cs = wgpu::ShaderStages::COMPUTE;
        let uni = wgpu::BufferBindingType::Uniform;
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let texture = |binding, stages, sample_type, dim| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stages,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: dim,
                multisampled: false,
            },
            count: None,
        };
        let maps = |stages| {
            [
                texture(
                    6,
                    stages,
                    wgpu::TextureSampleType::Depth,
                    wgpu::TextureViewDimension::D2Array,
                ),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: stages,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ]
        };
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let images = crate::texture::layout_entries(9, vf | cs);
        let draw_scene = layout(
            "render3d_realtime_scene",
            &[
                buffer_entry(0, vf, uni),
                buffer_entry(5, vf, ro),
                buffer_entry(6, fs, ro),
                crate::texture::layout_entries(9, fs)[0],
                crate::texture::layout_entries(9, fs)[1],
            ],
        );
        let lut_samp_entry = wgpu::BindGroupLayoutEntry {
            binding: 10,
            visibility: fs,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let draw_light = layout(
            "render3d_realtime_light",
            &[
                buffer_entry(0, vf, ro),
                buffer_entry(3, fs, ro),
                buffer_entry(5, fs, uni),
                maps(fs)[0],
                maps(fs)[1],
                buffer_entry(8, fs, uni),
                texture(
                    9,
                    fs,
                    wgpu::TextureSampleType::Float { filterable: true },
                    wgpu::TextureViewDimension::D2,
                ),
                lut_samp_entry,
                buffer_entry(11, vf, uni),
                texture(
                    13,
                    fs,
                    wgpu::TextureSampleType::Depth,
                    wgpu::TextureViewDimension::D2Array,
                ),
                wgpu::BindGroupLayoutEntry {
                    binding: 14,
                    visibility: fs,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                texture(
                    15,
                    fs,
                    wgpu::TextureSampleType::Float { filterable: false },
                    wgpu::TextureViewDimension::D2Array,
                ),
            ],
        );
        let cast_light = layout(
            "render3d_realtime_cast",
            &[
                buffer_entry(0, wgpu::ShaderStages::VERTEX, ro),
                buffer_entry(5, wgpu::ShaderStages::VERTEX, uni),
                wgpu::BindGroupLayoutEntry {
                    binding: 12,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: uni,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        );
        let tone_layout = layout(
            "render3d_tone",
            &[
                texture(
                    0,
                    fs,
                    wgpu::TextureSampleType::Float { filterable: false },
                    wgpu::TextureViewDimension::D2,
                ),
                buffer_entry(1, fs, uni),
            ],
        );
        let mut scene_entries = vec![buffer_entry(0, cs, uni)];
        scene_entries.extend((1..=6).map(|b| buffer_entry(b, cs, ro)));
        scene_entries.extend(images.map(|mut e| {
            e.visibility = cs;
            e
        }));
        let trace_scene = layout("render3d_links_scene", &scene_entries);
        let trace_light = layout(
            "render3d_links",
            &[
                buffer_entry(0, cs, ro),
                buffer_entry(1, cs, rw),
                buffer_entry(4, cs, uni),
            ],
        );
        let solve_scene = layout(
            "render3d_solve_scene",
            &[buffer_entry(0, cs, uni), buffer_entry(6, cs, ro)],
        );
        let solve_light = layout(
            "render3d_solve",
            &[
                buffer_entry(0, cs, ro),
                buffer_entry(1, cs, rw),
                buffer_entry(2, cs, rw),
                buffer_entry(3, cs, rw),
                buffer_entry(4, cs, uni),
                buffer_entry(5, cs, uni),
                maps(cs)[0],
                maps(cs)[1],
                buffer_entry(8, cs, uni),
                buffer_entry(9, cs, rw),
            ],
        );
        let coarser = wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: cs,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::R32Float,
                view_dimension: wgpu::TextureViewDimension::D2Array,
            },
            count: None,
        };
        let plain = wgpu::TextureSampleType::Float { filterable: false };
        let arrays = wgpu::TextureViewDimension::D2Array;
        let nearest_maps = [
            layout(
                "render3d_nearest_first",
                &[
                    texture(0, cs, wgpu::TextureSampleType::Depth, arrays),
                    coarser,
                ],
            ),
            layout(
                "render3d_nearest_next",
                &[texture(1, cs, plain, arrays), coarser],
            ),
        ];
        let pl = |sets: &[&wgpu::BindGroupLayout]| {
            let sets: Vec<Option<&wgpu::BindGroupLayout>> = sets.iter().map(|s| Some(*s)).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("render3d_realtime"),
                bind_group_layouts: &sets,
                immediate_size: 0,
            })
        };
        let draw_pl = pl(&[&draw_scene, &draw_light]);
        let cast_pl = pl(&[&draw_scene, &cast_light]);
        let tone_pl = pl(&[&tone_layout]);
        let trace_pl = pl(&[&trace_scene, &trace_light]);
        let solve_pl = pl(&[&solve_scene, &solve_light]);

        let compute_in =
            |module: &wgpu::ShaderModule, label, layout: &wgpu::PipelineLayout, entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };

        let compute =
            |label, layout: &wgpu::PipelineLayout, entry| compute_in(&light, label, layout, entry);
        let nearest = module("render3d_nearest", &[include_str!("nearest.wgsl")]);

        let vertex = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let instance = wgpu::vertex_attr_array![2 => Uint32];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: 24,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vertex,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 4,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &instance,
            }),
        ];
        struct Desc<'a> {
            label: &'a str,
            layout: &'a wgpu::PipelineLayout,
            module: &'a wgpu::ShaderModule,
            vs: &'a str,
            fs: Option<&'a str>,
            mesh: bool,
            cull: Option<wgpu::Face>,
            depth: Option<wgpu::DepthStencilState>,
            target: Option<wgpu::ColorTargetState>,
            samples: u32,
        }
        let build = |d: Desc<'_>| {
            let targets = [d.target];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(d.label),
                layout: Some(d.layout),
                vertex: wgpu::VertexState {
                    module: d.module,
                    entry_point: Some(d.vs),
                    compilation_options: Default::default(),
                    buffers: if d.mesh { &buffers } else { &[] },
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: d.cull,
                    ..Default::default()
                },
                depth_stencil: d.depth,
                multisample: wgpu::MultisampleState {
                    count: d.samples,
                    ..Default::default()
                },
                fragment: d.fs.map(|f| wgpu::FragmentState {
                    module: d.module,
                    entry_point: Some(f),
                    compilation_options: Default::default(),
                    targets: if targets[0].is_some() { &targets } else { &[] },
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // The stencil tells parts (1) from the surroundings (0).
        // `back` settles ties between coplanar surfaces: parts before cut
        // faces before the ground, as the tracer's strict comparisons do.
        let depth = |write, compare, stencil_compare, pass_op, back: u8| {
            let face = wgpu::StencilFaceState {
                compare: stencil_compare,
                fail_op: wgpu::StencilOperation::Keep,
                depth_fail_op: wgpu::StencilOperation::Keep,
                pass_op,
            };
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: wgpu::StencilState {
                    front: face,
                    back: face,
                    read_mask: 0xff,
                    write_mask: 0xff,
                },
                bias: wgpu::DepthBiasState {
                    constant: 8 * i32::from(back),
                    slope_scale: f32::from(back),
                    clamp: 0.0,
                },
            })
        };
        use wgpu::{CompareFunction as Cmp, StencilOperation as Op};
        let hdr = |blend| {
            Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::SrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let part = |label, vs, fs, mesh, cull, depth, target| {
            build(Desc {
                label,
                layout: &draw_pl,
                module: &draw,
                vs,
                fs,
                mesh,
                cull,
                depth,
                target,
                samples: SAMPLE_COUNT,
            })
        };
        let solid = depth(true, Cmp::LessEqual, Cmp::Always, Op::Replace, 0);
        let none = Some(wgpu::ColorTargetState {
            format: HDR_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::empty(),
        });
        let cast = |label, vs, fs, format, compare| {
            build(Desc {
                label,
                layout: &cast_pl,
                module: &draw,
                vs,
                fs,
                mesh: true,
                cull: None,
                depth: Some(wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                target: None,
                samples: 1,
            })
        };
        let p = Pipelines {
            depth: part(
                "render3d_realtime_depth",
                "vs_part",
                None,
                true,
                None,
                solid.clone(),
                None,
            ),
            depth_front: part(
                "render3d_realtime_depth_front",
                "vs_part",
                None,
                true,
                Some(wgpu::Face::Back),
                solid.clone(),
                None,
            ),
            part: part(
                "render3d_realtime_part",
                "vs_part",
                Some("fs_part"),
                true,
                None,
                solid.clone(),
                hdr(None),
            ),
            part_front: part(
                "render3d_realtime_part_front",
                "vs_part",
                Some("fs_part"),
                true,
                Some(wgpu::Face::Back),
                solid.clone(),
                hdr(None),
            ),
            cap: part(
                "render3d_realtime_cap",
                "vs_part",
                Some("fs_cap"),
                true,
                Some(wgpu::Face::Front),
                depth(true, Cmp::Less, Cmp::Always, Op::Replace, 1),
                hdr(None),
            ),
            glass: part(
                "render3d_realtime_glass",
                "vs_part",
                Some("fs_glass"),
                true,
                None,
                depth(false, Cmp::LessEqual, Cmp::Always, Op::Keep, 0),
                hdr(Some(wgpu::BlendState {
                    color: over,
                    alpha: wgpu::BlendComponent::REPLACE,
                })),
            ),
            ground: part(
                "render3d_realtime_ground",
                "vs_ground",
                Some("fs_ground"),
                false,
                None,
                depth(true, Cmp::Less, Cmp::Always, Op::Replace, 2),
                none,
            ),
            around: part(
                "render3d_realtime_around",
                "vs_full",
                Some("fs_around"),
                false,
                None,
                depth(false, Cmp::Always, Cmp::Equal, Op::Keep, 0),
                hdr(None),
            ),
            cast: cast(
                "render3d_realtime_cast",
                "vs_cast",
                None,
                SHADOW_FORMAT,
                Cmp::Less,
            ),
            cast_holes: cast(
                "render3d_realtime_cast_holes",
                "vs_cast",
                Some("fs_cast"),
                SHADOW_FORMAT,
                Cmp::Less,
            ),
            cast_lamp: cast(
                "render3d_realtime_cast_lamp",
                "vs_cast_lamp",
                None,
                LAMP_FORMAT,
                Cmp::Greater,
            ),
            cast_lamp_holes: cast(
                "render3d_realtime_cast_lamp_holes",
                "vs_cast_lamp",
                Some("fs_cast"),
                LAMP_FORMAT,
                Cmp::Greater,
            ),
            ball: part(
                "render3d_realtime_ball",
                "vs_ball",
                Some("fs_ball"),
                false,
                None,
                depth(false, Cmp::LessEqual, Cmp::Always, Op::Keep, 0),
                hdr(Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent::OVER,
                })),
            ),
            tone: build(Desc {
                label: "render3d_realtime_tone",
                layout: &tone_pl,
                module: &tone,
                vs: "vs_full",
                fs: Some("fs_tone"),
                mesh: false,
                cull: None,
                depth: None,
                target: Some(wgpu::ColorTargetState {
                    format: TARGET_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
                samples: 1,
            }),
            links: compute("render3d_links", &trace_pl, "trace_links"),
            sun_nodes: compute("render3d_sun_nodes", &solve_pl, "sun_nodes"),
            bounce: compute("render3d_bounce", &solve_pl, "bounce"),
            gather: compute("render3d_gather", &solve_pl, "gather"),
            average: compute("render3d_average", &solve_pl, "average"),
            nearest: [(0, "first"), (1, "next")].map(|(i, entry)| {
                compute_in(
                    &nearest,
                    "render3d_nearest",
                    &pl(&[&nearest_maps[i]]),
                    entry,
                )
            }),
        };
        let linear = |compare| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("render3d_realtime"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                compare,
                ..Default::default()
            })
        };
        let [w, h] = LUT_SIZE;
        let table = device.create_texture_with_data(
            gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("render3d_realtime_lut"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &lut()
                .iter()
                .flatten()
                .flat_map(|v| half(*v).to_le_bytes())
                .collect::<Vec<u8>>(),
        );
        RealtimeRenderer {
            p,
            draw_scene,
            draw_light,
            cast_light,
            tone_layout,
            trace_scene,
            trace_light,
            solve_scene,
            solve_light,
            nearest_maps,
            shadow_cmp: linear(Some(Cmp::LessEqual)),
            lamp_cmp: linear(Some(Cmp::GreaterEqual)),
            lut: table.create_view(&wgpu::TextureViewDescriptor::default()),
            lut_samp: linear(None),
            settings: RealtimeSettings::default(),
            cache: SceneCache::default(),
            meshes: MeshBuffers::default(),
            scene: None,
            shadows: None,
            lit: None,
            scratch: None,
            stats: RealtimeStats::default(),
        }
    }

    pub fn set_settings(&mut self, s: RealtimeSettings) {
        self.settings = s;
    }

    /// What the last frame needed.
    pub fn stats(&self) -> RealtimeStats {
        self.stats
    }

    /// The linear radiance per pixel of the last frame, before exposure and
    /// tone curve. Waits for the GPU.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn radiance(&self, gpu: Gpu<'_>) -> Result<Vec<[f32; 3]>, Render3dError> {
        let Some(s) = &self.scratch else {
            return Ok(Vec::new());
        };
        let row = (s.width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let read = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d_hdr_readback"),
            size: u64::from(row) * u64::from(s.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render3d_hdr_readback"),
            });
        enc.copy_texture_to_buffer(
            s.hdr.texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            s.hdr.texture().size(),
        );
        gpu.queue.submit(Some(enc.finish()));
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        wait(gpu.device)?;
        rx.recv()
            .map_err(|e| Render3dError::Gpu(format!("readback: {e}")))?
            .map_err(|e| Render3dError::Gpu(format!("readback map: {e}")))?;
        let out = slice.get_mapped_range().map(|data| {
            data.chunks(row as usize)
                .flat_map(|r| r[..8 * s.width as usize].as_chunks::<8>().0)
                .map(|c| {
                    std::array::from_fn(|k| from_half(u16::from_le_bytes([c[2 * k], c[2 * k + 1]])))
                })
                .collect::<Vec<[f32; 3]>>()
        });
        read.unmap();
        out.map_err(|e| Render3dError::Gpu(format!("readback view: {e}")))
    }

    /// The scene of `frame`, its light cells and empty links.
    fn load(
        &mut self,
        gpu: Gpu<'_>,
        frame: &Frame3d<'_>,
        key: Vec<u8>,
        lamps: Lamps,
    ) -> Result<(), Render3dError> {
        let device = gpu.device;
        let buffers = self.cache.build(gpu, frame);
        self.stats = RealtimeStats {
            scene_ms: buffers.bvh_ms + buffers.upload_ms,
            ..RealtimeStats::default()
        };
        // As many nodes as the device's buffers hold.
        let limits = device.limits();
        let room = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
            / (4 * (LINK_WORDS + lamps.units.len() as u64));
        let mut settings = self.settings.cells;
        settings.max_nodes = settings.max_nodes.min(room as usize * 3 / 4);
        let (cells, ms) = timed(|| {
            if self.settings.cache {
                LightCells::build(frame, &settings)
            } else {
                LightCells::default()
            }
        });
        let nodes = cells.nodes.len() as u64;
        if nodes > room {
            return Err(Render3dError::InvalidOptions(format!(
                "the scene needs {nodes} light nodes, the device's buffers hold {room}"
            )));
        }
        self.stats.lamps = lamps.units.len();
        self.stats.cells = cells.leaves;
        self.stats.nodes = nodes as usize;
        self.stats.cells_ms = ms;
        let empty = |label, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.max(64),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let mut alpha: HashMap<usize, bool> = HashMap::new();
        let mut solids: HashMap<usize, bool> = HashMap::new();
        for it in &frame.items {
            let k = mesh_key(it.mesh);
            solids.entry(k).or_insert_with(|| closed(it.mesh));
            *alpha.entry(k).or_default() |=
                crate::texture::alpha_tested(&it.material, frame.textures);
        }
        let kinds: Vec<Kind> = (frame.items.iter())
            .map(|it| Kind {
                mesh: it.mesh.clone(),
                index: it.index,
                glass: is_glass(&it.material),
                alpha: alpha[&mesh_key(it.mesh)],
                closed: solids[&mesh_key(it.mesh)],
            })
            .collect();
        let mut casters = Vec::new();
        let mut finest = Vec::new();
        for (i, it) in frame.items.iter().enumerate().filter(|(_, it)| !it.spare) {
            finest.push(i as u32);
            if let (false, Some(b)) = (kinds[i].glass, it.mesh.bounds) {
                casters.push(std::array::from_fn(|c| {
                    let pick =
                        |bit: usize, lo: f64, hi: f64| if c >> bit & 1 == 0 { lo } else { hi };
                    let p = [
                        pick(0, b.min.x, b.max.x),
                        pick(1, b.min.y, b.max.y),
                        pick(2, b.min.z, b.max.z),
                        1.0,
                    ];
                    let w = mat_vec(&it.model, p);
                    Vec3::new(w[0], w[1], w[2])
                }));
            }
        }
        let make = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let mut table = cells.bytes();
        let lamps_at = table.len() as u64;
        table[4 * LAMPS_AT..4 * LAMPS_AT + 4].copy_from_slice(&(lamps_at as u32 / 4).to_le_bytes());
        push_u32(&mut table, &lamps.words());
        self.scene = Some(Scene {
            key,
            buffers,
            nodes: nodes as u32,
            traced: 0,
            cache: make(
                "render3d_light_cells",
                &table,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            ),
            links: empty(
                "render3d_light_links",
                nodes * 4 * (LINK_WORDS + lamps.units.len() as u64),
            ),
            state: empty("render3d_light_state", nodes * STATE_BYTES),
            gathered: empty("render3d_light_gathered", nodes * (RESULT_BYTES + 16)),
            result: empty(
                "render3d_light_result",
                nodes * (RESULT_BYTES + 16 * lamps.units.len().div_ceil(4) as u64),
            ),
            lamp_maps: LampMaps::new(device, &lamps),
            lamps,
            lamps_at,
            cast: Draws::new(device, &kinds, &finest),
            draws: Draws::new(device, &kinds, &finest),
            drawn: finest,
            kinds,
            casters,
        });
        self.lit = None;
        Ok(())
    }

    /// Trace the links of the next nodes.
    fn trace(&mut self, gpu: Gpu<'_>, globals: &wgpu::Buffer) -> Result<(), Render3dError> {
        let device = gpu.device;
        let st = self.scene.as_mut().expect("loaded");
        let n = NODES_PER_PASS.min(st.nodes - st.traced);
        let mut job = Vec::new();
        push_u32(&mut job, &[st.traced, n, 0, 0]);
        let job = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d_links"),
            contents: &job,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let images = self.cache.textures.as_ref().expect("built with the scene");
        let mut entries = vec![bound(0, globals)];
        entries.extend((1..).zip(&st.buffers.buffers).map(|(i, b)| bound(i, b)));
        entries.push(wgpu::BindGroupEntry {
            binding: 9,
            resource: wgpu::BindingResource::TextureView(&images.view),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 10,
            resource: wgpu::BindingResource::Sampler(&images.sampler_level),
        });
        let scene = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_links_scene"),
            layout: &self.trace_scene,
            entries: &entries,
        });
        let light = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_links"),
            layout: &self.trace_light,
            entries: &[bound(0, &st.cache), bound(1, &st.links), bound(4, &job)],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("render3d_links"),
        });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("render3d_links"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.p.links);
            pass.set_bind_group(0, &scene, &[]);
            pass.set_bind_group(1, &light, &[]);
            pass.dispatch_workgroups((n * RAYS).div_ceil(64), 1, 1);
        }
        let (done, ms) = timed(|| {
            gpu.queue.submit(Some(enc.finish()));
            wait(device)
        });
        done?;
        self.stats.links_ms += ms;
        st.traced += n;
        Ok(())
    }
}

/// The uniform blocks of one frame.
struct Blocks {
    globals: wgpu::Buffer,
    sun: wgpu::Buffer,
    sky: wgpu::Buffer,
    view: wgpu::Buffer,
    layers: wgpu::Buffer,
}

impl RealtimeRenderer {
    fn targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if (self.scratch.as_ref()).is_some_and(|s| (s.width, s.height) == (width, height)) {
            return;
        }
        let make = |label, format, samples, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let attach = wgpu::TextureUsages::RENDER_ATTACHMENT;
        self.scratch = Some(Scratch {
            width,
            height,
            color: make("render3d_hdr_msaa", HDR_FORMAT, SAMPLE_COUNT, attach),
            depth: make(
                "render3d_realtime_depth",
                DEPTH_FORMAT,
                SAMPLE_COUNT,
                attach,
            ),
            hdr: make(
                "render3d_hdr",
                HDR_FORMAT,
                1,
                attach | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            ),
        });
    }

    fn shadow_maps(&mut self, device: &wgpu::Device, sun: &SunMaps) {
        let layers = sun.count.max(1) as u32;
        if (self.shadows.as_ref())
            .is_some_and(|s| s.size == sun.size && s.layers.len() == layers as usize)
        {
            return;
        }
        let t = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d_shadow_maps"),
            size: wgpu::Extent3d {
                width: sun.size,
                height: sun.size,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = |first, count, dimension| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(dimension),
                base_array_layer: first,
                array_layer_count: count,
                ..Default::default()
            })
        };
        self.shadows = Some(Shadows {
            size: sun.size,
            layers: (0..layers)
                .map(|i| view(i, Some(1), wgpu::TextureViewDimension::D2))
                .collect(),
            all: view(0, None, wgpu::TextureViewDimension::D2Array),
        });
    }

    /// Draw `groups` with the bound pipeline.
    fn draw<'a>(&self, pass: &mut wgpu::RenderPass<'_>, groups: impl Iterator<Item = &'a Group>) {
        for g in groups {
            let m = self.meshes.get(g.mesh);
            pass.set_vertex_buffer(0, m.vertices.slice(..));
            pass.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..m.index_count, 0, g.instances.clone());
        }
    }

    /// What this frame draws: its own authored levels, and the instances with
    /// its camera-facing cards turned, if it has any.
    fn follow(
        &mut self,
        device: &wgpu::Device,
        frame: &Frame3d<'_>,
        rest: &Frame3d<'_>,
    ) -> Option<wgpu::Buffer> {
        let st = self.scene.as_mut().expect("loaded");
        let mut turned: Option<Vec<u8>> = None;
        let mut list = Vec::with_capacity(frame.items.len());
        for it in &frame.items {
            let Ok(i) = st.kinds.binary_search_by_key(&it.index, |k| k.index) else {
                continue;
            };
            list.push(i as u32);
            let still = &rest.items[i].model;
            if it.model != *still {
                let all = turned.get_or_insert_with(|| st.buffers.instance_bytes.clone());
                let at = i * INSTANCE_SIZE;
                let mut b = Vec::new();
                push_f32(&mut b, &mat_f32(still));
                push_f32(&mut b, &mat_f32(&it.model));
                all[at..at + b.len()].copy_from_slice(&b);
                all[at + INSTANCE_SIZE - 4] |= INSTANCE_TURNED as u8;
            }
        }
        if list != st.drawn {
            st.draws = Draws::new(device, &st.kinds, &list);
            st.drawn = list;
        }
        turned.map(|contents| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("render3d_realtime_turned"),
                contents: &contents,
                usage: wgpu::BufferUsages::STORAGE,
            })
        })
    }

    /// The lamps' shadow maps.
    fn draw_lamp_maps(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        blocks: &Blocks,
        scene_bind: &wgpu::BindGroup,
        cutting: bool,
    ) {
        let st = self.scene.as_ref().expect("loaded");
        let mut jobs = vec![0u8; st.lamp_maps.layers.len() * LAYER_STRIDE as usize];
        for (i, u) in st.lamps.units.iter().enumerate() {
            let Some(first) = u.map else { continue };
            for face in 0..u.faces() {
                let at = (first + face) as usize * LAYER_STRIDE as usize;
                jobs[at..at + 4].copy_from_slice(&(i as u32).to_le_bytes());
                jobs[at + 4..at + 8].copy_from_slice(&face.to_le_bytes());
            }
        }
        let jobs = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("render3d_realtime_lamp_faces"),
            contents: &jobs,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = self.cast_bind(device, blocks, &jobs);
        for (i, view) in st.lamp_maps.layers.iter().enumerate() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d_lamp_map"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, scene_bind, &[]);
            pass.set_bind_group(1, &bind, &[(i as u64 * LAYER_STRIDE) as u32]);
            pass.set_vertex_buffer(1, st.cast.ids.slice(..));
            let plain = |g: &&Group| !g.alpha && !cutting;
            pass.set_pipeline(&self.p.cast_lamp);
            self.draw(&mut pass, st.cast.opaque.iter().filter(plain));
            pass.set_pipeline(&self.p.cast_lamp_holes);
            self.draw(&mut pass, st.cast.opaque.iter().filter(|g| !plain(g)));
        }
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("render3d_nearest"),
            timestamp_writes: None,
        });
        let maps = &st.lamp_maps;
        for (i, to) in maps.levels.iter().enumerate() {
            let (k, from) = match i {
                0 => (0, &maps.all),
                _ => (1, &maps.levels[i - 1]),
            };
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d_nearest"),
                layout: &self.nearest_maps[k],
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: k as u32,
                        resource: wgpu::BindingResource::TextureView(from),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(to),
                    },
                ],
            });
            let n = ((st.lamps.map_size / 2) >> i).max(1).div_ceil(8);
            pass.set_pipeline(&self.p.nearest[k]);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(n, n, st.lamps.layers);
        }
    }

    /// What a pass that draws a shadow map reads; `jobs` says which.
    fn cast_bind(
        &self,
        device: &wgpu::Device,
        blocks: &Blocks,
        jobs: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_realtime_cast"),
            layout: &self.cast_light,
            entries: &[
                bound(0, &self.scene.as_ref().expect("loaded").cache),
                bound(5, &blocks.sun),
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: jobs,
                        offset: 0,
                        size: wgpu::BufferSize::new(16),
                    }),
                },
            ],
        })
    }

    /// The shadow maps, and the light cache for this sun and sky.
    fn relight(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        blocks: &Blocks,
        scene_bind: &wgpu::BindGroup,
        lights: usize,
        cutting: bool,
    ) {
        let st = self.scene.as_ref().expect("loaded");
        let shadows = self.shadows.as_ref().expect("made");
        let bind = self.cast_bind(device, blocks, &blocks.layers);
        for (i, view) in shadows.layers.iter().enumerate() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d_shadow_map"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if i >= lights {
                continue;
            }
            pass.set_bind_group(0, scene_bind, &[]);
            pass.set_bind_group(1, &bind, &[(i as u64 * LAYER_STRIDE) as u32]);
            pass.set_vertex_buffer(1, st.cast.ids.slice(..));
            let plain = |g: &&Group| !g.alpha && !cutting;
            pass.set_pipeline(&self.p.cast);
            self.draw(&mut pass, st.cast.opaque.iter().filter(plain));
            pass.set_pipeline(&self.p.cast_holes);
            self.draw(&mut pass, st.cast.opaque.iter().filter(|g| !plain(g)));
        }
        if st.nodes == 0 {
            return;
        }
        let scene = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_solve_scene"),
            layout: &self.solve_scene,
            entries: &[bound(0, &blocks.globals), bound(6, &st.buffers.buffers[5])],
        });
        // Workgroups of 64, 65536 nodes to a row.
        let x = st.nodes.min(65536).div_ceil(64);
        let y = st.nodes.div_ceil(65536);
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("render3d_solve"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, &scene, &[]);
        let stages = std::iter::once((&self.p.sun_nodes, 0))
            .chain((0..ROUNDS).map(|r| (&self.p.bounce, r)))
            .chain([(&self.p.gather, ROUNDS), (&self.p.average, ROUNDS)]);
        for (pipeline, round) in stages {
            let mut job = Vec::new();
            push_u32(&mut job, &[0, st.nodes, round, 0]);
            let job = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("render3d_solve"),
                contents: &job,
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let light = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d_solve"),
                layout: &self.solve_light,
                entries: &[
                    bound(0, &st.cache),
                    bound(1, &st.links),
                    bound(2, &st.state),
                    bound(3, &st.result),
                    bound(4, &job),
                    bound(5, &blocks.sun),
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::TextureView(&shadows.all),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::Sampler(&self.shadow_cmp),
                    },
                    bound(8, &blocks.sky),
                    bound(9, &st.gathered),
                ],
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(1, &light, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}

impl Renderer3d for RealtimeRenderer {
    fn quality(&self) -> Quality {
        Quality::Realtime
    }

    fn render(
        &mut self,
        gpu: Gpu<'_>,
        frame: &Frame3d<'_>,
        target: Target<'_>,
    ) -> Result<Progress, Render3dError> {
        let (w, h) = (target.width, target.height);
        if w == 0 || h == 0 || w != frame.width || h != frame.height {
            return Err(Render3dError::InvalidOptions(format!(
                "target {w}x{h} must match the frame {}x{}",
                frame.width, frame.height
            )));
        }
        if frame.clip_planes.len() > MAX_CLIP_PLANES {
            return Err(Render3dError::InvalidOptions(format!(
                "at most {MAX_CLIP_PLANES} clip planes, got {}",
                frame.clip_planes.len()
            )));
        }
        let device = gpu.device;
        // Light belongs to the scene, not to what this camera makes of it.
        let rest = frame.at_rest();
        let lamps = Lamps::of(&rest);
        let key = scene_key(&rest, &self.settings, &lamps);
        if self.scene.as_ref().is_none_or(|s| s.key != key) {
            self.load(gpu, &rest, key, lamps)?;
        } else if let Some(s) = &mut self.scene {
            // Brighter or dimmer lamps: the maps stay where they are.
            let old = s.lamps.words();
            for (u, new) in s.lamps.units.iter_mut().zip(&lamps.units) {
                u.intensity = new.intensity;
            }
            let words = s.lamps.words();
            if words != old {
                let mut b = Vec::new();
                push_u32(&mut b, &words);
                gpu.queue.write_buffer(&s.cache, s.lamps_at, &b);
            }
        }
        self.meshes
            .prepare(device, rest.items.iter().map(|i| i.mesh));
        let turned = self.follow(device, frame, &rest);
        let uniform = |label, contents: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        let global_bytes = globals(&rest, &TraceSettings::default());
        let globals_buf = uniform("render3d_realtime_globals", &global_bytes);
        let (traced, nodes) = {
            let s = self.scene.as_ref().expect("loaded");
            (s.traced, s.nodes)
        };
        if traced < nodes {
            self.trace(gpu, &globals_buf)?;
        }
        let st = self.scene.as_ref().expect("loaded");
        let ready = st.traced >= st.nodes;
        let progress = if ready {
            Progress::Done
        } else {
            Progress::Partial {
                samples: st.traced,
                target: st.nodes,
            }
        };
        if !ready && !self.settings.preview {
            return Ok(progress);
        }
        let sun = sun_maps(frame, &st.casters);
        self.targets(device, w, h);
        self.shadow_maps(device, &sun);
        let st = self.scene.as_ref().expect("loaded");

        let mut view = Vec::new();
        push_f32(&mut view, &mat_f32(&frame.view_projection));
        push_u32(&mut view, &[u32::from(ready && st.nodes > 0), 0, 0, 0]);
        let square = frame.ground.map_or([0.0; 4], |g| {
            [
                (g.center[0] - g.half_size) as f32,
                (g.center[1] - g.half_size) as f32,
                (2.0 * g.half_size) as f32,
                0.0,
            ]
        });
        push_f32(&mut view, &square);
        let mut layers = vec![0u8; SOFT_LIGHTS * LAYER_STRIDE as usize];
        for i in 0..SOFT_LIGHTS {
            let at = i * LAYER_STRIDE as usize;
            layers[at..at + 4].copy_from_slice(&(i as u32).to_le_bytes());
        }
        let blocks = Blocks {
            globals: globals_buf,
            sun: uniform("render3d_realtime_sun", &sun.bytes),
            sky: uniform("render3d_realtime_sky", &open_sky(frame)),
            view: uniform("render3d_realtime_view", &view),
            layers: uniform("render3d_realtime_layers", &layers),
        };
        let images = self.cache.textures.as_ref().expect("built with the scene");
        let scene_bind = |instances: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d_realtime_scene"),
                layout: &self.draw_scene,
                entries: &[
                    bound(0, &blocks.globals),
                    bound(5, instances),
                    bound(6, &st.buffers.buffers[5]),
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: wgpu::BindingResource::TextureView(&images.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: wgpu::BindingResource::Sampler(&images.sampler),
                    },
                ],
            })
        };
        let cast_bind = scene_bind(&st.buffers.buffers[4]);
        let scene_bind = match &turned {
            Some(t) => scene_bind(t),
            None => cast_bind.clone(),
        };
        let shadows = self.shadows.as_ref().expect("made");
        let light_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_realtime_light"),
            layout: &self.draw_light,
            entries: &[
                bound(0, &st.cache),
                bound(3, &st.result),
                bound(5, &blocks.sun),
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&shadows.all),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&self.shadow_cmp),
                },
                bound(8, &blocks.sky),
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(&self.lut),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::Sampler(&self.lut_samp),
                },
                bound(11, &blocks.view),
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: wgpu::BindingResource::TextureView(&st.lamp_maps.all),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: wgpu::BindingResource::Sampler(&self.lamp_cmp),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: wgpu::BindingResource::TextureView(&st.lamp_maps.nearest),
                },
            ],
        });
        let cutting = !frame.clip_planes.is_empty();
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("render3d_realtime"),
        });
        let mut lit = light_key(frame);
        lit.push(u8::from(ready));
        let relit = self.lit.as_ref() != Some(&lit);
        if relit {
            self.relight(device, &mut enc, &blocks, &cast_bind, sun.count, cutting);
        }
        if !st.lamp_maps.drawn && !st.lamp_maps.layers.is_empty() {
            self.draw_lamp_maps(device, &mut enc, &blocks, &cast_bind, cutting);
        }

        let s = self.scratch.as_ref().expect("made");
        let depth = |first: bool| {
            Some(wgpu::RenderPassDepthStencilAttachment {
                view: &s.depth,
                depth_ops: Some(wgpu::Operations {
                    load: if first {
                        wgpu::LoadOp::Clear(1.0)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: Some(wgpu::Operations {
                    load: if first {
                        wgpu::LoadOp::Clear(0)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                }),
            })
        };
        // Depth first, so each pixel is shaded once. Cut faces and holes
        // discard, so they are left to the next pass.
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d_realtime_depth"),
                color_attachments: &[],
                depth_stencil_attachment: depth(true),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if !cutting {
                pass.set_bind_group(0, &scene_bind, &[]);
                pass.set_bind_group(1, &light_bind, &[]);
                pass.set_stencil_reference(1);
                pass.set_vertex_buffer(1, st.draws.ids.slice(..));
                let solid = || st.draws.opaque.iter().filter(|g| !g.alpha);
                pass.set_pipeline(&self.p.depth_front);
                self.draw(&mut pass, solid().filter(|g| g.closed));
                pass.set_pipeline(&self.p.depth);
                self.draw(&mut pass, solid().filter(|g| !g.closed));
            }
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d_realtime_surfaces"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &s.color,
                    depth_slice: None,
                    resolve_target: Some(&s.hdr),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: depth(false),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &scene_bind, &[]);
            pass.set_bind_group(1, &light_bind, &[]);
            pass.set_vertex_buffer(1, st.draws.ids.slice(..));
            pass.set_stencil_reference(1);
            if cutting {
                pass.set_pipeline(&self.p.part_front);
                self.draw(&mut pass, st.draws.opaque.iter());
                pass.set_pipeline(&self.p.cap);
                self.draw(&mut pass, st.draws.opaque.iter());
            } else {
                pass.set_pipeline(&self.p.part_front);
                self.draw(&mut pass, st.draws.opaque.iter().filter(|g| g.closed));
                pass.set_pipeline(&self.p.part);
                self.draw(&mut pass, st.draws.opaque.iter().filter(|g| !g.closed));
            }
            pass.set_stencil_reference(0);
            if frame.ground.is_some() {
                pass.set_pipeline(&self.p.ground);
                pass.draw(0..6, 0..1);
            }
            pass.set_pipeline(&self.p.around);
            pass.draw(0..3, 0..1);
            let balls: usize = st.lamps.units.iter().map(|u| u.spheres.len()).sum();
            if balls > 0 {
                pass.set_pipeline(&self.p.ball);
                pass.draw(0..6, 0..balls as u32);
            }
            if !st.draws.glass.is_empty() {
                pass.set_pipeline(&self.p.glass);
                self.draw(&mut pass, st.draws.glass.iter());
            }
        }
        {
            let mut e = Vec::new();
            push_f32(&mut e, &[frame.exposure as f32, 0.0, 0.0, 0.0]);
            let e = uniform("render3d_tone", &e);
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d_tone"),
                layout: &self.tone_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&s.hdr),
                    },
                    bound(1, &e),
                ],
            });
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d_tone"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.p.tone);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit(Some(enc.finish()));
        self.stats.relit = relit;
        self.lit = Some(lit);
        if let Some(s) = &mut self.scene {
            s.lamp_maps.drawn = true;
        }
        Ok(progress)
    }

    /// Forget the scene's cached light.
    fn reset(&mut self) {
        self.scene = None;
        self.lit = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `root_irradiance` against its closed forms: straight up, the integral
    /// of 2 pi z^1.5 dz; sideways, half of it on each side; straight down, 0.
    #[test]
    fn the_tilt_table_matches_closed_forms() {
        assert!((root_irradiance(1.0) - 2.0 * PI / 2.5).abs() < 1e-4);
        assert!(root_irradiance(-1.0).abs() < 1e-9);
        // 2 * the integral of sqrt(z) sqrt(1 - z^2) dz = B(3/4, 3/2).
        assert!((root_irradiance(0.0) - 0.958_511).abs() < 1e-3);
    }

    /// The reflected share in `lut` averaged over the hemisphere, against the
    /// fit in `light.wgsl`.
    #[test]
    fn the_mean_reflection_fit_follows_the_table() {
        let [w, h] = LUT_SIZE;
        for y in 0..h {
            let a = (f64::from(y) / f64::from(h - 1)).powi(2);
            let (mut scale, mut bias) = (0.0, 0.0);
            for x in 0..w {
                // The integral of 2 c f(c) dc.
                let c = f64::from(x) / f64::from(w - 1);
                let t = lut()[(y * w + x) as usize];
                let weight = 2.0 * c / f64::from(w - 1) * if x == w - 1 { 0.5 } else { 1.0 };
                scale += weight * f64::from(t[2]);
                bias += weight * f64::from(t[3]);
            }
            let fit = (
                0.955 / (1.0 + (1.8 - 0.45 * a) * a * a),
                0.0457 / (1.0 + 3.2 * a + 10.7 * a * a),
            );
            assert!((scale - fit.0).abs() < 0.012, "{y}: {scale} {fit:?}");
            assert!((bias - fit.1).abs() < 0.004, "{y}: {bias} {fit:?}");
        }
    }

    #[test]
    fn halves_round_trip() {
        for v in [0.0f32, 1.0, 0.1, 3.5e-5, 1234.5, 6.0e-8] {
            let (got, want) = (from_half(half(v)), v);
            assert!((got - want).abs() <= 6e-4 * want + 3e-8, "{v}: {got}");
        }
    }
}
