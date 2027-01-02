//! Many frames of one scene (native): what a film is rendered with. The
//! scene and the renderer are made once; from frame to frame only the
//! camera changes, so meshes, pipelines and whatever else a renderer keeps
//! about a scene stay.
//!
//! A sequence has a renderer of its own, so renders made in between (a
//! `cad.render` while a film is exported) do not disturb each other. They
//! share the device: a sequence holds it for one camera at a time.

use crate::headless::{on_shared, render_frame_rgba, trace_settings};
use crate::raster::RasterRenderer;
use crate::realtime::RealtimeRenderer;
use crate::trace::PathTracer;
use crate::{Gpu, Quality, Render3dError, RenderOptions3d, Renderer3d};
use cadview_core::scene3d::{build_frame, encode_srgb, srgb_to_linear, Camera3d, Scene3d};

/// A renderer that draws one camera after the other.
trait FrameRenderer: Renderer3d + Send {
    /// Get ready for the next camera. `sample` counts the cameras that are
    /// averaged into one frame, from 0. The default does nothing: most
    /// renderers only need the new camera.
    fn next(&mut self, _opts: &RenderOptions3d, _sample: u32) {}
}

impl FrameRenderer for RasterRenderer {}

/// Its cached light belongs to the scene, not to the camera: no reset.
impl FrameRenderer for RealtimeRenderer {}

impl FrameRenderer for PathTracer {
    /// Every frame has the same random numbers, so what noise is left stands
    /// still; the samples of one frame have different ones, so it averages
    /// out.
    fn next(&mut self, opts: &RenderOptions3d, sample: u32) {
        let mut settings = trace_settings(opts);
        settings.seed = settings.seed.wrapping_add(sample);
        self.set_settings(settings);
        self.reset();
    }
}

/// The renderer for a quality. A new backend plugs in here (and with an
/// `impl FrameRenderer` above).
fn renderer(quality: Quality, gpu: Gpu<'_>) -> Box<dyn FrameRenderer> {
    match quality {
        Quality::Working => Box::new(RasterRenderer::new(gpu.device)),
        Quality::Realtime => Box::new(RealtimeRenderer::new(gpu)),
        Quality::Presentation => Box::new(PathTracer::new(gpu.device)),
    }
}

/// Renders a scene from one camera after the other, on the process-wide GPU
/// device.
pub struct Sequence {
    scene: Scene3d,
    opts: RenderOptions3d,
    renderer: Box<dyn FrameRenderer>,
    /// GPU adapter description.
    adapter: String,
    encode: Vec<u8>,
}

impl Sequence {
    /// `opts.fit` is not looked at: cameras are used as given. Slow when the
    /// renderer's shaders have to be compiled.
    pub fn new(mut scene: Scene3d, opts: &RenderOptions3d) -> Result<Sequence, Render3dError> {
        opts.validate()?;
        if let Some(bg) = opts.background {
            scene.background = cadview_core::scene3d::Background::Solid(bg);
        }
        let (renderer, adapter) = on_shared(|gpu| Ok(renderer(opts.quality, gpu)))?;
        Ok(Sequence {
            scene,
            opts: opts.clone(),
            renderer,
            adapter,
            encode: (0..LEVELS)
                .map(|i| encode_srgb(i as f64 / (LEVELS - 1) as f64))
                .collect(),
        })
    }

    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    /// One frame as sRGB RGBA8: the average, in linear light, of the
    /// pictures from `cameras`. `go_on` is asked before each camera; when it
    /// says no, the frame is given up (`None`).
    pub fn frame(
        &mut self,
        cameras: &[Camera3d],
        go_on: impl Fn() -> bool,
    ) -> Result<Option<Vec<u8>>, Render3dError> {
        if let [camera] = cameras {
            return if go_on() {
                self.draw(camera, 0).map(Some)
            } else {
                Ok(None)
            };
        }
        let linear: [f32; 256] = std::array::from_fn(|i| srgb_to_linear(i as u8) as f32);
        let mut sum: Vec<f32> = Vec::new();
        for (i, camera) in cameras.iter().enumerate() {
            if !go_on() {
                return Ok(None);
            }
            let px = self.draw(camera, i as u32)?;
            sum.resize(px.len(), 0.0);
            for (s, p) in sum.iter_mut().zip(&px) {
                *s += linear[*p as usize];
            }
        }
        // Alpha is 255 in every picture, 1 in linear light, 255 again.
        let scale = (LEVELS - 1) as f32 / cameras.len().max(1) as f32;
        Ok(Some(
            sum.iter()
                .map(|s| self.encode[((s * scale + 0.5) as usize).min(LEVELS - 1)])
                .collect(),
        ))
    }

    fn draw(&mut self, camera: &Camera3d, sample: u32) -> Result<Vec<u8>, Render3dError> {
        self.scene.camera = *camera;
        let (width, height) = self.opts.pixel_size();
        let mut frame = build_frame(&self.scene, width, height);
        frame.pixel_ratio = self.opts.pixel_ratio;
        self.renderer.next(&self.opts, sample);
        let renderer: &mut dyn Renderer3d = &mut *self.renderer;
        on_shared(|gpu| render_frame_rgba(gpu, renderer, &frame)).map(|(px, _)| px)
    }
}

/// Steps of the table from linear light back to sRGB: fine enough that an
/// average of equal values gives that value again.
const LEVELS: usize = 1 << 16;
