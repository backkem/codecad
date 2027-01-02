//! The presentation-quality backend: a progressive path tracer on plain
//! wgpu compute (no ray-tracing extensions, so it can run on WebGPU).
//!
//! - **Geometry.** Every distinct mesh (shared `Arc<RenderMesh>`) gets a
//!   bounding volume hierarchy over its triangles in its own frame, built
//!   once on the CPU ([`crate::bvh`]) and kept while the mesh is in use.
//!   Items are instances: a second hierarchy over their world boxes points
//!   at the mesh hierarchies, and a ray is moved into each mesh's frame by
//!   the item's rigid placement. The ground is an analytic plane.
//! - **Light.** The core's environment ([`cadview_core::scene3d::Environment`]):
//!   a dome reached by sampling the surfaces' BSDFs, and a sun sampled
//!   directly at every surface (next-event estimation), the two combined
//!   by multiple importance sampling (power heuristic).
//! - **Surfaces.** Lambert diffuse under a GGX specular lobe (exact
//!   dielectric Fresnel from the material's index of refraction, Schlick
//!   for metals; anisotropic for brushed patterns), an optional clear coat,
//!   and smooth or rough glass. The patterns are the core's, evaluated per
//!   hit in the mesh frame.
//! - **Paths** end at an escape, at [`TraceSettings::max_bounces`], or by
//!   Russian roulette from the fourth bounce. Indirect contributions (two
//!   or more scattering events) are clamped in luminance at
//!   [`TraceSettings::clamp`] times the luminance of a white surface lit by
//!   the open environment: that removes fireflies (rare paths to the sun
//!   through glass or off glossy metal) and never touches direct light.
//! - **Portals.** Where a scene names openings ([`cadview_core::scene3d::Portal`]),
//!   the dome is also sampled directly through them, weighted against BSDF
//!   sampling by the power heuristic: an interior lit through a window
//!   converges instead of waiting for bounces to find the opening.
//! - **Progress.** Each call adds a pass of samples to a per-pixel running
//!   sum, one sample at a time in sample order, so the result does not
//!   depend on how the samples are split into passes; random numbers come
//!   from PCG hashes of (pixel, sample, seed). A full-screen pass then
//!   divides by the sample count, applies the exposure and the core's tone
//!   curve, and writes the target.
//! - **Denoiser** ([`TraceSettings::denoise`], `denoise.wgsl`): the tracer
//!   also sums, per pixel, guides it knows exactly for every sample
//!   (first-hit albedo, normal and position, followed through mirrors and
//!   clear glass); an edge-avoiding a-trous filter then smooths the
//!   irradiance (radiance over albedo) where the guides agree and the
//!   difference is within the pixel's own noise, and multiplies the albedo
//!   back. Deterministic, a few milliseconds; the running sums are left
//!   untouched, so [`PathTracer::radiance`] stays the unbiased estimate.

use crate::gpu_scene::{
    bound, globals, guides, materials, mesh_key, push_f32, push_u32, shared_wgsl, SceneCache,
    GLOBALS_SIZE, TONE_WGSL, TRI_SIZE,
};
use crate::{Gpu, Progress, Quality, Render3dError, Renderer3d, Target, TARGET_FORMAT};
use cadview_core::scene3d::{Frame3d, MAX_CLIP_PLANES};
use std::sync::Arc;
use wgpu::util::DeviceExt;

/// Default samples per pixel of a headless render. Measured on the nine 3D
/// examples at 960 x 640 against 4096-sample references: 256 samples leave
/// 1.1 to 2.9 levels (8-bit, root mean square) of noise, visible as grain
/// in shadowed and glossy areas; 1024 leave 0.7 to 1.6, visible only inside
/// polished metal bores. 1024 took 1.2 to 2.4 s each on one discrete GPU.
pub const DEFAULT_SPP: u32 = 1024;

/// Settings of one presentation render.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceSettings {
    /// Samples per pixel to reach.
    pub spp: u32,
    /// Seed of the random numbers.
    pub seed: u32,
    /// Most scattering events per path.
    pub max_bounces: u32,
    /// Indirect light is clamped at this many times the luminance of a
    /// white surface lit by the open environment; 0 turns the clamp off.
    pub clamp: f64,
    /// Filter the image with the denoiser (see the module docs). Off by
    /// default here, so tests see the raw estimate; `cad.render` turns it
    /// on for presentation renders.
    pub denoise: bool,
    /// Adaptive sampling: stop a pixel once the standard error of its mean
    /// luminance, as the display shows it (exposed and through the sRGB
    /// curve's slope at the mean), is within this many 8-bit levels, after
    /// at least [`ADAPTIVE_MIN_SAMPLES`] samples or an eighth of `spp`. 0
    /// (the default here) samples every pixel `spp` times.
    pub adaptive: f64,
}

/// The fewest samples before adaptive sampling may stop a pixel.
pub const ADAPTIVE_MIN_SAMPLES: u32 = 32;

/// The adaptive sampling target of `adaptive: true` in `cad.render`: a
/// standard error of one display level. Off unless asked: on the example
/// scenes (ex13 at night, ex14 by day, 480 x 320, 256 samples, lavapipe) it
/// cut tracing time by 3 to 29 % while raising the error against a
/// 1024-sample reference by 15 to 50 %, no better than fewer plain samples.
pub const DEFAULT_ADAPTIVE: f64 = 1.0;

impl Default for TraceSettings {
    fn default() -> Self {
        TraceSettings {
            spp: DEFAULT_SPP,
            seed: 0,
            // Russian roulette ends most paths long before this; the cap
            // matters inside glass, where total internal reflection keeps
            // light going: at 16, a rough glass sphere in the furnace lost
            // 2 % of its light to the cap.
            max_bounces: 64,
            clamp: 10.0,
            denoise: false,
            adaptive: 0.0,
        }
    }
}

/// Scales of the a-trous filter: steps of 1, 2, 4, 8 and 16 pixels, so a
/// pixel can draw on neighbours up to 62 pixels away where the guides agree.
const DENOISE_SCALES: u32 = 5;
/// The filter's edge-stopping widths: luminance difference in standard
/// deviations of the two pixels' noise, normal and albedo differences
/// (unit vectors and linear albedo), and distance from the pixel's tangent
/// plane in pixel footprints per pixel of offset. The luminance width was
/// chosen on the tests in `tests/present.rs` (1, 1.5, 2, 3, 4 tried): 1.5
/// changed a converged image least for the most noise removed; wider ones
/// steepen soft shadows more and blur more where the guides do not see an
/// edge.
const DENOISE_SIGMA: [f32; 4] = [1.5, 0.2, 0.2, 1.0];

/// Where a render's time went.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TraceStats {
    /// Samples per pixel accumulated.
    pub samples: u32,
    /// Compute passes run.
    pub passes: u32,
    /// Triangles and items traced.
    pub triangles: usize,
    pub instances: usize,
    /// Mesh hierarchies built for this frame (the rest came from the cache).
    pub meshes_built: usize,
    /// CPU time building hierarchies (ms).
    pub bvh_ms: f64,
    /// CPU time packing and uploading buffers (ms).
    pub upload_ms: f64,
    /// Wall time of the compute passes, waited for (ms); 0 where the
    /// backend cannot wait (wasm32).
    pub trace_ms: f64,
}

/// Bytes of the denoiser's guides per pixel (four vec4).
const AUX_SIZE: u64 = 64;
/// Aim for compute passes of about this long (native), well under the
/// operating systems' GPU watchdogs.
#[cfg(not(target_arch = "wasm32"))]
const PASS_MS: f64 = 60.0;
/// Most samples per pixel in one pass.
#[cfg(not(target_arch = "wasm32"))]
const MAX_PASS_SPP: u32 = 64;

struct State {
    /// Everything that changes the image, packed; a different key starts
    /// a new accumulation.
    key: Vec<u8>,
    width: u32,
    height: u32,
    /// The globals without the per-pass sample range.
    globals: Vec<u8>,
    globals_buf: wgpu::Buffer,
    accum: wgpu::Buffer,
    resolve_buf: wgpu::Buffer,
    bind: wgpu::BindGroup,
    resolve_bind: wgpu::BindGroup,
    samples: u32,
    /// The denoiser's buffers, when it is on.
    denoise: Option<DenoiseState>,
    /// Keeps the scene buffers alive with the bind group.
    _buffers: Vec<wgpu::Buffer>,
}

/// The denoiser's passes for one accumulation: prepare, the a-trous scales,
/// finish; each a bind group of its own (its own parameters, source and
/// destination). The result lands in `out`.
struct DenoiseState {
    passes: Vec<(DenoiseStage, wgpu::BindGroup)>,
    out: wgpu::Buffer,
    /// The resolve pass reading `out`.
    resolve_bind: wgpu::BindGroup,
    /// Keeps the ping-pong and parameter buffers alive.
    _buffers: Vec<wgpu::Buffer>,
}

#[derive(Clone, Copy)]
enum DenoiseStage {
    Prepare,
    Atrous,
    Finish,
}

/// The path tracer: pipelines, the cache of mesh hierarchies and the
/// current accumulation.
pub struct PathTracer {
    pipeline: wgpu::ComputePipeline,
    resolve: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    resolve_layout: wgpu::BindGroupLayout,
    denoise_layout: wgpu::BindGroupLayout,
    /// prepare, atrous, finish
    denoise_pipelines: [wgpu::ComputePipeline; 3],
    settings: TraceSettings,
    cache: SceneCache,
    state: Option<State>,
    stats: TraceStats,
    pass_spp: u32,
}

/// The first `n` vec4 of `buf`, read back. Waits for the GPU.
fn read_vec4(gpu: Gpu<'_>, buf: &wgpu::Buffer, n: u64) -> Result<Vec<[f32; 4]>, Render3dError> {
    let size = n * 16;
    let read = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("render3d_trace_readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("render3d_trace_readback"),
        });
    enc.copy_buffer_to_buffer(buf, 0, &read, 0, size);
    gpu.queue.submit(Some(enc.finish()));
    let slice = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| Render3dError::Gpu(format!("poll: {e}")))?;
    rx.recv()
        .map_err(|e| Render3dError::Gpu(format!("readback: {e}")))?
        .map_err(|e| Render3dError::Gpu(format!("readback map: {e}")))?;
    let out = slice.get_mapped_range().map(|data| {
        data.as_chunks::<16>()
            .0
            .iter()
            .map(|c| {
                std::array::from_fn(|k| f32::from_le_bytes(c[4 * k..4 * k + 4].try_into().unwrap()))
            })
            .collect::<Vec<_>>()
    });
    read.unmap();
    out.map_err(|e| Render3dError::Gpu(format!("readback view: {e}")))
}

impl PathTracer {
    /// Compile the shaders and build the pipelines on `device`.
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d_trace"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{}\n{}", shared_wgsl(), include_str!("trace.wgsl")).into(),
            ),
        });
        let resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d_resolve"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{TONE_WGSL}\n{}", include_str!("resolve.wgsl")).into(),
            ),
        });
        let storage = |binding, read_only, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let uniform = |visibility| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let cs = wgpu::ShaderStages::COMPUTE;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("render3d_trace"),
            entries: &[
                uniform(cs),
                storage(1, true, cs),
                storage(2, true, cs),
                storage(3, true, cs),
                storage(4, true, cs),
                storage(5, true, cs),
                storage(6, true, cs),
                storage(7, false, cs),
                storage(8, false, cs),
                crate::texture::layout_entries(9, cs)[0],
                crate::texture::layout_entries(9, cs)[1],
            ],
        });
        let denoise_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("render3d_denoise"),
            entries: &[
                uniform(cs),
                storage(1, true, cs),
                storage(2, true, cs),
                storage(3, true, cs),
                storage(4, false, cs),
            ],
        });
        let fs = wgpu::ShaderStages::FRAGMENT;
        let resolve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("render3d_resolve"),
            entries: &[uniform(fs), storage(1, true, fs)],
        });
        let pl = |l: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("render3d_trace"),
                bind_group_layouts: &[Some(l)],
                immediate_size: 0,
            })
        };
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("render3d_trace"),
            layout: Some(&pl(&layout)),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let denoise_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d_denoise"),
            source: wgpu::ShaderSource::Wgsl(include_str!("denoise.wgsl").into()),
        });
        let denoise_pl = pl(&denoise_layout);
        let stage = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("render3d_denoise"),
                layout: Some(&denoise_pl),
                module: &denoise_shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let denoise_pipelines = [stage("prepare"), stage("atrous"), stage("finish")];
        let resolve = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d_resolve"),
            layout: Some(&pl(&resolve_layout)),
            vertex: wgpu::VertexState {
                module: &resolve_shader,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &resolve_shader,
                entry_point: Some("fs_resolve"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: TARGET_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        PathTracer {
            pipeline,
            resolve,
            layout,
            resolve_layout,
            denoise_layout,
            denoise_pipelines,
            settings: TraceSettings::default(),
            cache: SceneCache::default(),
            state: None,
            stats: TraceStats::default(),
            pass_spp: 1,
        }
    }

    /// The settings for the next frames. A new seed, bounce limit, clamp or
    /// denoiser setting starts the accumulation over; a new sample count
    /// only moves the target.
    pub fn set_settings(&mut self, s: TraceSettings) {
        let old = self.settings;
        self.settings = TraceSettings {
            spp: s.spp.max(1),
            ..s
        };
        if (
            old.seed,
            old.max_bounces,
            old.clamp,
            old.denoise,
            old.adaptive,
        ) != (s.seed, s.max_bounces, s.clamp, s.denoise, s.adaptive)
        {
            self.reset();
        }
    }

    pub fn settings(&self) -> TraceSettings {
        self.settings
    }

    /// Where the last frame's time went.
    pub fn stats(&self) -> TraceStats {
        self.stats
    }

    /// Samples per pixel accumulated so far.
    pub fn samples(&self) -> u32 {
        self.state.as_ref().map_or(0, |s| s.samples)
    }

    /// Mesh hierarchies held in the cache.
    pub fn cached_meshes(&self) -> usize {
        self.cache.len()
    }

    /// The mean linear radiance per pixel accumulated so far (before
    /// exposure and tone curve), row-major from the top-left. Empty before
    /// the first frame. Waits for the GPU.
    pub fn radiance(&self, gpu: Gpu<'_>) -> Result<Vec<[f32; 3]>, Render3dError> {
        let Some(st) = &self.state else {
            return Ok(Vec::new());
        };
        // Each pixel's own sample count (adaptive sampling stops some).
        Ok(
            read_vec4(gpu, &st.accum, st.width as u64 * st.height as u64)?
                .into_iter()
                .map(|c| {
                    let n = c[3].max(1.0);
                    [c[0] / n, c[1] / n, c[2] / n]
                })
                .collect(),
        )
    }

    /// The denoised linear radiance per pixel of the last frame (before
    /// exposure and tone curve), or `None` when the denoiser is off or no
    /// frame was drawn. Waits for the GPU.
    pub fn denoised_radiance(&self, gpu: Gpu<'_>) -> Result<Option<Vec<[f32; 3]>>, Render3dError> {
        let Some(st) = &self.state else {
            return Ok(None);
        };
        let Some(dn) = &st.denoise else {
            return Ok(None);
        };
        Ok(Some(
            read_vec4(gpu, &dn.out, st.width as u64 * st.height as u64)?
                .into_iter()
                .map(|c| [c[0], c[1], c[2]])
                .collect(),
        ))
    }

    /// Build the scene buffers and a fresh accumulation for `frame`.
    fn rebuild(&mut self, gpu: Gpu<'_>, frame: &Frame3d<'_>, key: Vec<u8>, globals: Vec<u8>) {
        let scene = self.cache.build(gpu, frame);
        let device = gpu.device;
        let textures = self.cache.textures.as_ref().expect("built with the scene");
        let guides = guides(&self.settings);
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d_trace_globals"),
            size: GLOBALS_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (w, h) = (frame.width, frame.height);
        let accum = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d_trace_accum"),
            size: w as u64 * h as u64 * 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let resolve_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d_trace_resolve"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let denoise = self.settings.denoise;
        // The denoiser's guides (adaptive sampling uses them too): a
        // placeholder when neither is on (the shader does not touch it then).
        let aux = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d_trace_aux"),
            size: if guides {
                w as u64 * h as u64 * AUX_SIZE
            } else {
                AUX_SIZE
            },
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_trace"),
            layout: &self.layout,
            entries: &[
                bound(0, &globals_buf),
                bound(1, &scene.buffers[0]),
                bound(2, &scene.buffers[1]),
                bound(3, &scene.buffers[2]),
                bound(4, &scene.buffers[3]),
                bound(5, &scene.buffers[4]),
                bound(6, &scene.buffers[5]),
                bound(7, &accum),
                bound(8, &aux),
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(&textures.view),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::Sampler(&textures.sampler_level),
                },
            ],
        });
        let resolve_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d_resolve"),
            layout: &self.resolve_layout,
            entries: &[bound(0, &resolve_buf), bound(1, &accum)],
        });
        let denoise = denoise.then(|| {
            let image = |label| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: w as u64 * h as u64 * 16,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            };
            let (a, b) = (image("render3d_denoise_a"), image("render3d_denoise_b"));
            // prepare -> a; scales alternate a -> b -> a ...; finish -> a.
            let mut stages = vec![(DenoiseStage::Prepare, 0u32)];
            stages.extend((0..DENOISE_SCALES).map(|k| (DenoiseStage::Atrous, 1u32 << k)));
            stages.push((DenoiseStage::Finish, 0));
            let mut params = Vec::new();
            let mut passes = Vec::new();
            let mut in_a = false; // where the latest result is
            for (stage, step) in stages {
                let mut p = Vec::with_capacity(32);
                push_u32(&mut p, &[w, h, step, 0]);
                push_f32(&mut p, &DENOISE_SIGMA);
                let pb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("render3d_denoise_params"),
                    contents: &p,
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                // The source is the latest result; prepare reads none (b is
                // bound as a placeholder). Finish ends in a.
                let to_a = match stage {
                    DenoiseStage::Prepare => true,
                    DenoiseStage::Atrous => !in_a,
                    DenoiseStage::Finish => true,
                };
                let (src, dst) = if to_a { (&b, &a) } else { (&a, &b) };
                // An odd number of scales ends in b, so finish reads b.
                debug_assert!(!(matches!(stage, DenoiseStage::Finish) && in_a));
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("render3d_denoise"),
                    layout: &self.denoise_layout,
                    entries: &[
                        bound(0, &pb),
                        bound(1, &accum),
                        bound(2, &aux),
                        bound(3, src),
                        bound(4, dst),
                    ],
                });
                in_a = to_a;
                params.push(pb);
                passes.push((stage, bg));
            }
            let resolve_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("render3d_resolve_denoised"),
                layout: &self.resolve_layout,
                entries: &[bound(0, &resolve_buf), bound(1, &a)],
            });
            params.push(b);
            DenoiseState {
                passes,
                out: a,
                resolve_bind,
                _buffers: params,
            }
        });
        self.stats = TraceStats {
            triangles: scene.triangles,
            instances: scene.instances,
            meshes_built: scene.built,
            bvh_ms: scene.bvh_ms,
            upload_ms: scene.upload_ms,
            ..TraceStats::default()
        };
        self.pass_spp = 1;
        self.state = Some(State {
            key,
            width: w,
            height: h,
            globals,
            globals_buf,
            accum,
            resolve_buf,
            bind,
            resolve_bind,
            samples: 0,
            denoise,
            _buffers: scene.buffers.into_iter().chain([aux]).collect(),
        });
    }

    /// The key of everything that changes the image of `frame`.
    fn key_of(&self, frame: &Frame3d<'_>, globals: &[u8]) -> Vec<u8> {
        let mut k = globals.to_vec();
        k.extend_from_slice(&materials(frame));
        for it in &frame.items {
            k.extend_from_slice(&(mesh_key(it.mesh) as u64).to_le_bytes());
            for c in &it.model {
                for v in c {
                    k.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        k.extend_from_slice(&frame.exposure.to_le_bytes());
        for t in frame.textures {
            k.extend_from_slice(&(Arc::as_ptr(t) as usize as u64).to_le_bytes());
        }
        for l in &frame.lights {
            k.extend_from_slice(&(l.centers.len() as u64).to_le_bytes());
            let spot = l
                .spot
                .map_or([0.0; 5], |(a, co, ci)| [a.x, a.y, a.z, co, ci]);
            let vals = [l.radius, l.intensity[0], l.intensity[1], l.intensity[2]];
            for v in vals.iter().chain(spot.iter()) {
                k.extend_from_slice(&v.to_le_bytes());
            }
            for c in &l.centers {
                for v in [c.x, c.y, c.z] {
                    k.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        k
    }
}

impl Renderer3d for PathTracer {
    fn quality(&self) -> Quality {
        Quality::Presentation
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
        let limit = gpu.device.limits().max_storage_buffer_binding_size;
        let tris: usize = {
            let mut seen = std::collections::HashSet::new();
            frame
                .items
                .iter()
                .filter(|it| seen.insert(mesh_key(it.mesh)))
                .map(|it| it.mesh.triangles.len())
                .sum()
        };
        let per_pixel = if guides(&self.settings) { AUX_SIZE } else { 16 };
        if (tris * TRI_SIZE) as u64 > limit || w as u64 * h as u64 * per_pixel > limit {
            return Err(Render3dError::InvalidOptions(format!(
                "the scene ({tris} triangles at {w}x{h}) exceeds the device's {limit}-byte buffer limit"
            )));
        }
        let globals = globals(frame, &self.settings);
        let key = self.key_of(frame, &globals);
        if self.state.as_ref().is_none_or(|s| s.key != key) {
            self.rebuild(gpu, frame, key, globals);
        }
        let target_spp = self.settings.spp;
        let pass_spp = self.pass_spp;
        let st = self.state.as_mut().expect("built");
        if st.samples < target_spp {
            let n = pass_spp.min(target_spp - st.samples);
            let mut g = st.globals.clone();
            // size.z, size.w: first sample and samples of this pass.
            g[72..76].copy_from_slice(&st.samples.to_le_bytes());
            g[76..80].copy_from_slice(&n.to_le_bytes());
            gpu.queue.write_buffer(&st.globals_buf, 0, &g);
            let mut enc = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("render3d_trace"),
                });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("render3d_trace"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &st.bind, &[]);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
            #[cfg(not(target_arch = "wasm32"))]
            let t = std::time::Instant::now();
            gpu.queue.submit(Some(enc.finish()));
            st.samples += n;
            self.stats.samples = st.samples;
            self.stats.passes += 1;
            #[cfg(not(target_arch = "wasm32"))]
            {
                // Wait, time the pass and size the next one to PASS_MS.
                gpu.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .map_err(|e| Render3dError::Gpu(format!("poll: {e}")))?;
                let ms = t.elapsed().as_secs_f64() * 1e3;
                self.stats.trace_ms += ms;
                let per = (ms / n as f64).max(1e-3);
                self.pass_spp = ((PASS_MS / per) as u32).clamp(1, MAX_PASS_SPP);
            }
        }
        // Resolve: mean, exposure, tone curve; from the denoiser's result
        // (already a mean) when it is on.
        // The accumulation is divided by each pixel's own sample count
        // (adaptive sampling stops some pixels early).
        let mut r = Vec::with_capacity(32);
        let per_pixel = u32::from(st.denoise.is_none());
        push_u32(&mut r, &[w, h, per_pixel, 0]);
        push_f32(&mut r, &[frame.exposure as f32, 0.0, 0.0, 0.0]);
        gpu.queue.write_buffer(&st.resolve_buf, 0, &r);
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render3d_resolve"),
            });
        if let Some(dn) = &st.denoise {
            for (stage, bg) in &dn.passes {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("render3d_denoise"),
                    timestamp_writes: None,
                });
                let k = match stage {
                    DenoiseStage::Prepare => 0,
                    DenoiseStage::Atrous => 1,
                    DenoiseStage::Finish => 2,
                };
                pass.set_pipeline(&self.denoise_pipelines[k]);
                pass.set_bind_group(0, bg, &[]);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
        }
        let resolve_bind = st
            .denoise
            .as_ref()
            .map_or(&st.resolve_bind, |dn| &dn.resolve_bind);
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d_resolve"),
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
            pass.set_pipeline(&self.resolve);
            pass.set_bind_group(0, resolve_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit(Some(enc.finish()));
        Ok(if st.samples >= target_spp {
            Progress::Done
        } else {
            Progress::Partial {
                samples: st.samples,
                target: target_spp,
            }
        })
    }

    fn reset(&mut self) {
        self.state = None;
    }
}
