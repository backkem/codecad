//! A camera that moves: one camera per frame of a film, sampled from
//! whatever computes it. A video export and a viewer that plays the path
//! both take their cameras from here, so a moment looks the same in both.

use super::camera::Camera3d;
use super::scene::Scene3d;
use super::shade::LightFrame;

/// Most frames a path may have: ten minutes at 30 a second.
pub const MAX_PATH_FRAMES: usize = 18_000;
/// Most cameras per frame.
pub const MAX_PATH_SAMPLES: usize = 32;
/// Most cameras in all.
pub const MAX_PATH_CAMERAS: usize = 72_000;

/// The cameras of a film, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraPath {
    fps: f64,
    samples: usize,
    cameras: Vec<Camera3d>,
}

impl CameraPath {
    /// A path of `cameras.len() / samples` frames at `fps` frames a second.
    /// With `samples` above 1, that many cameras in a row, spread over the
    /// time the shutter is open, make one frame.
    pub fn new(fps: f64, samples: usize, cameras: Vec<Camera3d>) -> Result<CameraPath, String> {
        if !(fps.is_finite() && fps > 0.0) {
            return Err(format!("fps must be a number above 0, got {fps}"));
        }
        if !(1..=MAX_PATH_SAMPLES).contains(&samples) {
            return Err(format!(
                "a frame is 1 to {MAX_PATH_SAMPLES} cameras, got {samples}"
            ));
        }
        if cameras.is_empty() || !cameras.len().is_multiple_of(samples) {
            return Err(format!(
                "{} cameras do not make whole frames of {samples}",
                cameras.len()
            ));
        }
        let frames = cameras.len() / samples;
        if frames > MAX_PATH_FRAMES {
            return Err(format!("at most {MAX_PATH_FRAMES} frames, got {frames}"));
        }
        if cameras.len() > MAX_PATH_CAMERAS {
            return Err(format!(
                "at most {MAX_PATH_CAMERAS} cameras, got {}",
                cameras.len()
            ));
        }
        Ok(CameraPath {
            fps,
            samples,
            cameras,
        })
    }

    pub fn fps(&self) -> f64 {
        self.fps
    }

    pub fn frames(&self) -> usize {
        self.cameras.len() / self.samples
    }

    /// Cameras per frame.
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// Seconds. Frame `i` shows from `i / fps` until the next one, so the
    /// last frame starts one frame before the end.
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.fps
    }

    /// The frame on show at `seconds`: the first before the start, the last
    /// from the end on.
    pub fn frame_at(&self, seconds: f64) -> usize {
        // A time computed as `i / fps` is frame i, whichever way it rounded.
        let frame = (seconds * self.fps + 1e-6).floor().max(0.0);
        (frame as usize).min(self.frames() - 1)
    }

    /// The cameras of a frame, [`Self::samples`] of them.
    pub fn frame(&self, frame: usize) -> &[Camera3d] {
        &self.cameras[frame * self.samples..(frame + 1) * self.samples]
    }

    /// The one camera that stands for a frame: the middle one.
    pub fn camera(&self, frame: usize) -> Camera3d {
        self.frame(frame)[self.samples / 2]
    }
}

impl Scene3d {
    /// Fix in the world every light that turns with the camera, where it
    /// stands for `camera`. The picture from `camera` does not change; from
    /// then on the camera can move and the light stays.
    pub fn hold_lights(&mut self, camera: &Camera3d) {
        let world = |d| camera.to_world(d);
        if self.lighting.frame == LightFrame::Camera {
            self.lighting.key_direction = world(self.lighting.key_direction);
            self.lighting.fill_direction = world(self.lighting.fill_direction);
            self.lighting.frame = LightFrame::World;
        }
        if let Some(sun) = self.environment.sun.as_mut() {
            if sun.frame == LightFrame::Camera {
                sun.direction = world(sun.direction);
                sun.frame = LightFrame::World;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::testing::vclose;
    use crate::scene3d::{build_frame, NamedView, Projection, Sun};
    use crate::solid::{Point3, Vec3};

    fn at(x: f64) -> Camera3d {
        let eye = Point3::new(x, -1000.0, 1600.0);
        Camera3d::placed(
            eye,
            Point3::new(x, 0.0, 1600.0),
            Projection::Perspective,
            1.0,
            Vec3::Z,
        )
        .unwrap()
    }

    #[test]
    fn frames_by_time() {
        let p = CameraPath::new(30.0, 1, (0..90).map(|i| at(i as f64)).collect()).unwrap();
        assert_eq!((p.frames(), p.duration()), (90, 3.0));
        for i in 0..90 {
            let t = i as f64 / 30.0;
            assert_eq!(p.frame_at(t), i);
            assert_eq!(p.frame_at(t + 0.02), i);
            assert!((p.camera(i).eye().x - i as f64).abs() < 1e-9);
        }
        assert_eq!(
            (p.frame_at(-1.0), p.frame_at(3.0), p.frame_at(99.0)),
            (0, 89, 89)
        );
    }

    #[test]
    fn several_cameras_a_frame() {
        let p = CameraPath::new(25.0, 3, (0..6).map(|i| at(i as f64)).collect()).unwrap();
        assert_eq!((p.frames(), p.samples()), (2, 3));
        assert!((p.frame(1)[0].eye().x - 3.0).abs() < 1e-9);
        assert!((p.camera(1).eye().x - 4.0).abs() < 1e-9);
    }

    #[test]
    fn bad_paths_are_refused() {
        let cams = |n: usize| vec![at(0.0); n];
        for (fps, samples, n) in [
            (0.0, 1, 1),
            (f64::NAN, 1, 1),
            (30.0, 1, 0),
            (30.0, 2, 3),
            (30.0, 0, 3),
            (30.0, MAX_PATH_SAMPLES + 1, MAX_PATH_SAMPLES + 1),
            (30.0, 1, MAX_PATH_FRAMES + 1),
            (30.0, 8, MAX_PATH_CAMERAS + 8),
        ] {
            assert!(
                CameraPath::new(fps, samples, cams(n)).is_err(),
                "{fps} {samples} {n}"
            );
        }
    }

    #[test]
    fn held_lights_stay_while_the_camera_turns() {
        let mut scene = Scene3d {
            camera: Camera3d::new(NamedView::Front, Projection::Perspective),
            ..Scene3d::default()
        };
        let lights = |s: &Scene3d| {
            let f = build_frame(s, 64, 64);
            (
                f.key_direction,
                f.fill_direction,
                f.environment.sun.unwrap().direction,
            )
        };
        let first = lights(&scene);
        let camera = scene.camera;
        scene.hold_lights(&camera);
        let same = |a: (Vec3, Vec3, Vec3), b: (Vec3, Vec3, Vec3)| {
            vclose(a.0, b.0, 1e-12) && vclose(a.1, b.1, 1e-12) && vclose(a.2, b.2, 1e-12)
        };
        assert!(same(lights(&scene), first));
        scene.camera.set_view(NamedView::Back);
        assert!(same(lights(&scene), first), "the light turned");

        // A light that is the world's own is left alone.
        let own = Sun {
            direction: Vec3::new(0.0, 0.0, 2.0),
            frame: LightFrame::World,
            ..scene.environment.sun.unwrap()
        };
        scene.environment.sun = Some(own);
        scene.hold_lights(&camera);
        assert_eq!(scene.environment.sun, Some(own));
    }
}
