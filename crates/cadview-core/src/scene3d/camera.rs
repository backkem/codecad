//! The orbit camera: named views, fit to a box, and the view and projection
//! matrices.

use std::f64::consts::{FRAC_PI_2, PI};

use crate::solid::{Aabb3, Point3, Vec3};

use super::math::{aabb_corners, mat_mul, mat_vec, Mat4};

/// Orthographic or perspective projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Projection {
    #[default]
    Orthographic,
    Perspective,
}

/// A standard view direction. The eye sits on the named side of the
/// target; the screen axes are stated per view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedView {
    /// Eye at -Y looking +Y; X right, Z up.
    Front,
    /// Eye at +Y looking -Y; -X right, Z up.
    Back,
    /// Eye at -X looking +X; -Y right, Z up.
    Left,
    /// Eye at +X looking -X; +Y right, Z up.
    Right,
    /// Eye at +Z looking down; X right, Y up.
    Top,
    /// Eye at -Z looking up; X right, -Y up.
    Bottom,
    /// Eye along (1, -1, 1): front, right and top faces visible, Z up on
    /// screen (the "south-east" isometric).
    Isometric,
    /// Eye along (-1, -1, 1): front, left and top (south-west).
    IsometricSw,
    /// Eye along (1, 1, 1): back, right and top (north-east).
    IsometricNe,
    /// Eye along (-1, 1, 1): back, left and top (north-west).
    IsometricNw,
}

impl NamedView {
    pub const ALL: [NamedView; 10] = [
        NamedView::Front,
        NamedView::Back,
        NamedView::Left,
        NamedView::Right,
        NamedView::Top,
        NamedView::Bottom,
        NamedView::Isometric,
        NamedView::IsometricSw,
        NamedView::IsometricNe,
        NamedView::IsometricNw,
    ];

    /// `(yaw, pitch)` in radians for [`Camera3d`].
    pub fn yaw_pitch(self) -> (f64, f64) {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
        let iso = (1.0 / 3f64.sqrt()).asin();
        match self {
            NamedView::Front => (-FRAC_PI_2, 0.0),
            NamedView::Back => (FRAC_PI_2, 0.0),
            NamedView::Left => (PI, 0.0),
            NamedView::Right => (0.0, 0.0),
            NamedView::Top => (-FRAC_PI_2, FRAC_PI_2),
            NamedView::Bottom => (-FRAC_PI_2, -FRAC_PI_2),
            NamedView::Isometric => (-FRAC_PI_4, iso),
            NamedView::IsometricSw => (-3.0 * FRAC_PI_4, iso),
            NamedView::IsometricNe => (FRAC_PI_4, iso),
            NamedView::IsometricNw => (3.0 * FRAC_PI_4, iso),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            NamedView::Front => "front",
            NamedView::Back => "back",
            NamedView::Left => "left",
            NamedView::Right => "right",
            NamedView::Top => "top",
            NamedView::Bottom => "bottom",
            NamedView::Isometric => "isometric",
            NamedView::IsometricSw => "iso-sw",
            NamedView::IsometricNe => "iso-ne",
            NamedView::IsometricNw => "iso-nw",
        }
    }
}

impl std::str::FromStr for NamedView {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        NamedView::ALL
            .into_iter()
            .find(|v| v.name() == s)
            .ok_or_else(|| {
                format!(
                    "unknown view '{s}' (front|back|left|right|top|bottom|isometric|iso-sw|iso-ne|iso-nw)"
                )
            })
    }
}

/// Default vertical field of view, degrees.
pub const DEFAULT_FOV_Y_DEG: f64 = 30.0;

/// An orbit camera around `target`.
///
/// The eye sits at `target + distance * d` with
/// `d = (cos pitch cos yaw, cos pitch sin yaw, sin pitch)`: yaw turns about
/// world Z from +X, pitch lifts toward +Z (both radians). Screen right is
/// `(-sin yaw, cos yaw, 0)`, which stays defined at pitch = +-90 degrees,
/// and screen up is `right x forward`.
///
/// Both projections show the same size at the target's depth: the
/// orthographic view is `2 distance tan(fov_y / 2)` high, the perspective
/// view has vertical field of view `fov_y`. Switching projection keeps the
/// framing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera3d {
    pub target: Point3,
    pub yaw: f64,
    pub pitch: f64,
    pub distance: f64,
    pub projection: Projection,
    /// Vertical field of view in radians, in (0, pi).
    pub fov_y: f64,
    /// The world direction that shows as up on screen (unit; default +Z).
    pub world_up: Vec3,
}

impl Default for Camera3d {
    fn default() -> Self {
        Camera3d::new(NamedView::Isometric, Projection::Orthographic)
    }
}

impl Camera3d {
    /// A camera looking at the origin from `view`, distance 1000 mm.
    pub fn new(view: NamedView, projection: Projection) -> Self {
        let (yaw, pitch) = view.yaw_pitch();
        Camera3d {
            target: Point3::ORIGIN,
            yaw,
            pitch,
            distance: 1000.0,
            projection,
            fov_y: DEFAULT_FOV_Y_DEG.to_radians(),
            world_up: Vec3::Z,
        }
    }

    /// A camera at `eye` looking at `target`, with `world_up` showing as up
    /// on screen. `lens` is the vertical field of view in radians for
    /// [`Projection::Perspective`], or the height of the view in mm for
    /// [`Projection::Orthographic`] (its width follows the image's aspect).
    /// `None` when eye and target coincide, the lens is out of range, or
    /// `world_up` is zero.
    pub fn placed(
        eye: Point3,
        target: Point3,
        projection: Projection,
        lens: f64,
        world_up: Vec3,
    ) -> Option<Camera3d> {
        let back = eye - target;
        let distance = back.length();
        let b = back.normalized().filter(|_| distance.is_finite())?;
        let world_up = world_up.normalized()?;
        let fov_y = match projection {
            Projection::Perspective => lens,
            Projection::Orthographic => 2.0 * (0.5 * lens / distance).atan(),
        };
        if !(lens.is_finite() && lens > 0.0 && fov_y > 0.0 && fov_y < PI) {
            return None;
        }
        Some(Camera3d {
            target,
            yaw: if b.x == 0.0 && b.y == 0.0 {
                -FRAC_PI_2
            } else {
                b.y.atan2(b.x)
            },
            pitch: b.z.clamp(-1.0, 1.0).asin(),
            distance,
            projection,
            fov_y,
            world_up,
        })
    }

    /// Turn to `view`, keeping target, distance and projection.
    pub fn set_view(&mut self, view: NamedView) {
        (self.yaw, self.pitch) = view.yaw_pitch();
    }

    /// Unit vector from the target toward the eye (the eye frame's +Z).
    pub fn back(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cp * cy, cp * sy, sp)
    }

    /// Unit screen-right vector (the eye frame's +X).
    pub fn right(&self) -> Vec3 {
        if self.world_up != Vec3::Z {
            if let Some(r) = (-self.back()).cross(self.world_up).normalized() {
                return r;
            }
        }
        let (sy, cy) = self.yaw.sin_cos();
        Vec3::new(-sy, cy, 0.0)
    }

    /// Unit screen-up vector (the eye frame's +Y).
    pub fn up(&self) -> Vec3 {
        self.right().cross(-self.back())
    }

    /// An eye-frame vector (x right, y up, z toward the viewer) in the world
    /// frame.
    pub fn to_world(&self, d: Vec3) -> Vec3 {
        self.right().scale(d.x) + self.up().scale(d.y) + self.back().scale(d.z)
    }

    pub fn eye(&self) -> Point3 {
        self.target + self.back().scale(self.distance)
    }

    /// Half the visible height at the target's depth.
    pub fn half_height(&self) -> f64 {
        self.distance * (self.fov_y * 0.5).tan()
    }

    /// World to eye frame.
    pub fn view_matrix(&self) -> Mat4 {
        let (r, u, b) = (self.right(), self.up(), self.back());
        let e = self.eye();
        let e = Vec3::new(e.x, e.y, e.z);
        [
            [r.x, u.x, b.x, 0.0],
            [r.y, u.y, b.y, 0.0],
            [r.z, u.z, b.z, 0.0],
            [-r.dot(e), -u.dot(e), -b.dot(e), 1.0],
        ]
    }

    /// Eye frame to clip space for an image of `aspect` = width / height,
    /// with depth 0 at eye distance `near` and 1 at `far`. Orthographic
    /// allows `near <= 0`; perspective needs `0 < near < far`.
    pub fn projection_matrix(&self, aspect: f64, near: f64, far: f64) -> Mat4 {
        let depth = far - near;
        match self.projection {
            Projection::Orthographic => {
                let h = self.half_height();
                let w = h * aspect;
                [
                    [1.0 / w, 0.0, 0.0, 0.0],
                    [0.0, 1.0 / h, 0.0, 0.0],
                    [0.0, 0.0, -1.0 / depth, 0.0],
                    [0.0, 0.0, -near / depth, 1.0],
                ]
            }
            Projection::Perspective => {
                let f = 1.0 / (self.fov_y * 0.5).tan();
                [
                    [f / aspect, 0.0, 0.0, 0.0],
                    [0.0, f, 0.0, 0.0],
                    [0.0, 0.0, far / (near - far), -1.0],
                    [0.0, 0.0, near * far / (near - far), 0.0],
                ]
            }
        }
    }

    /// Near and far eye distances that enclose `bounds` (its bounding
    /// sphere, padded by 1 %), or a wide default around the target when
    /// there is nothing to draw. Perspective near stays positive.
    pub fn clip_range(&self, bounds: Option<&Aabb3>) -> (f64, f64) {
        let Some(b) = bounds else {
            let d = self.distance.max(1e-6);
            return (d * 0.01, d * 100.0);
        };
        let c = Point3::new(
            (b.min.x + b.max.x) * 0.5,
            (b.min.y + b.max.y) * 0.5,
            (b.min.z + b.max.z) * 0.5,
        );
        let radius = (b.max - b.min).length() * 0.5 * 1.01 + 1e-9;
        let depth = (self.eye() - c).dot(self.back());
        let (near, far) = (depth - radius, depth + radius);
        match self.projection {
            Projection::Orthographic => (near, far),
            Projection::Perspective => (near.max(far * 1e-4), far),
        }
    }

    /// Re-aim at the centre of `bounds` and set the distance so the whole
    /// box fits an image of `aspect` with `margin` (1.1 = the box spans at
    /// most 1 / 1.1 of the image in each direction), keeping yaw, pitch,
    /// projection and field of view. Returns `false` (camera unchanged) for
    /// a non-finite box or margin.
    ///
    /// Exact for both projections: every corner ends inside the shrunk
    /// frame, and at least one corner touches it.
    pub fn fit(&mut self, bounds: &Aabb3, aspect: f64, margin: f64) -> bool {
        if !(bounds.min.is_finite() && bounds.max.is_finite())
            || !(aspect.is_finite() && aspect > 0.0 && margin.is_finite() && margin > 0.0)
        {
            return false;
        }
        let c = Point3::new(
            (bounds.min.x + bounds.max.x) * 0.5,
            (bounds.min.y + bounds.max.y) * 0.5,
            (bounds.min.z + bounds.max.z) * 0.5,
        );
        let (r, u, b) = (self.right(), self.up(), self.back());
        let tan_v = (self.fov_y * 0.5).tan();
        let tan_h = tan_v * aspect;
        let mut distance: f64 = 0.0;
        for p in aabb_corners(bounds) {
            let d = p - c;
            let (x, y, z) = (d.dot(r).abs(), d.dot(u).abs(), d.dot(b));
            let need = match self.projection {
                // The half-height needed, turned into a distance.
                Projection::Orthographic => (y * margin).max(x * margin / aspect) / tan_v,
                // The eye must be far enough that the corner at depth
                // (distance - z) falls inside the shrunk frustum.
                Projection::Perspective => z + (y * margin / tan_v).max(x * margin / tan_h),
            };
            distance = distance.max(need);
        }
        if !(distance.is_finite()) {
            return false;
        }
        if distance <= 0.0 {
            // A point: keep a usable distance.
            distance = self.distance.max(1.0);
        }
        self.target = c;
        self.distance = distance;
        true
    }

    /// `p` in pixels (top-left origin) and depth in [0, 1], for an image of
    /// `width` x `height` with clip range `(near, far)`. `None` behind a
    /// perspective eye.
    pub fn project(
        &self,
        p: Point3,
        width: u32,
        height: u32,
        (near, far): (f64, f64),
    ) -> Option<(f64, f64, f64)> {
        let (w, h) = (width as f64, height as f64);
        let vp = mat_mul(
            &self.projection_matrix(w / h, near, far),
            &self.view_matrix(),
        );
        let c = mat_vec(&vp, [p.x, p.y, p.z, 1.0]);
        if c[3] <= 0.0 {
            return None;
        }
        let (x, y, z) = (c[0] / c[3], c[1] / c[3], c[2] / c[3]);
        Some(((x + 1.0) * 0.5 * w, (1.0 - y) * 0.5 * h, z))
    }
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::{close, vclose};

    use super::*;

    #[test]
    fn named_views_look_down_the_right_axis() {
        let expect = [
            (NamedView::Front, -Vec3::Y, Vec3::X, Vec3::Z),
            (NamedView::Back, Vec3::Y, -Vec3::X, Vec3::Z),
            (NamedView::Left, -Vec3::X, -Vec3::Y, Vec3::Z),
            (NamedView::Right, Vec3::X, Vec3::Y, Vec3::Z),
            (NamedView::Top, Vec3::Z, Vec3::X, Vec3::Y),
            (NamedView::Bottom, -Vec3::Z, Vec3::X, -Vec3::Y),
        ];
        for (view, back, right, up) in expect {
            let cam = Camera3d::new(view, Projection::Orthographic);
            assert!(vclose(cam.back(), back, 1e-12), "{view:?} back");
            assert!(vclose(cam.right(), right, 1e-12), "{view:?} right");
            assert!(vclose(cam.up(), up, 1e-12), "{view:?} up");
            assert_eq!(view.name().parse::<NamedView>().unwrap(), view);
        }
        let iso = Camera3d::new(NamedView::Isometric, Projection::Orthographic);
        let d = 1.0 / 3f64.sqrt();
        assert!(vclose(iso.back(), Vec3::new(d, -d, d), 1e-12));
        // Z projects straight up on screen in the isometric view.
        assert!(close(iso.right().z, 0.0, 1e-15) && iso.up().z > 0.0);
        // Right-handed eye frame: right x up = back.
        for v in NamedView::ALL {
            let c = Camera3d::new(v, Projection::Perspective);
            assert!(vclose(c.right().cross(c.up()), c.back(), 1e-12), "{v:?}");
        }
    }

    #[test]
    fn view_matrix_maps_eye_to_origin_and_target_down_minus_z() {
        let mut cam = Camera3d::new(NamedView::Isometric, Projection::Perspective);
        cam.target = Point3::new(10.0, -5.0, 3.0);
        cam.distance = 250.0;
        let v = cam.view_matrix();
        let e = mat_vec(&v, {
            let e = cam.eye();
            [e.x, e.y, e.z, 1.0]
        });
        assert!(e[..3].iter().all(|c| c.abs() < 1e-9));
        let t = mat_vec(&v, [10.0, -5.0, 3.0, 1.0]);
        assert!(close(t[0], 0.0, 1e-9) && close(t[1], 0.0, 1e-9) && close(t[2], -250.0, 1e-9));
    }

    #[test]
    fn orthographic_projection_matches_closed_form() {
        // Front view, target at the origin, distance 10, fov 60 degrees:
        // half-height 10 tan 30 = 5.7735, half-width that times 1.5.
        let mut cam = Camera3d::new(NamedView::Front, Projection::Orthographic);
        cam.distance = 10.0;
        cam.fov_y = 60f64.to_radians();
        let (w, h) = (300, 200);
        let hh = 10.0 * (30f64).to_radians().tan();
        let (x, y, z) = cam
            .project(Point3::new(1.0, 0.0, 2.0), w, h, (5.0, 15.0))
            .unwrap();
        assert!(close(x, 150.0 + 1.0 / (hh * 1.5) * 150.0, 1e-9));
        assert!(close(y, 100.0 - 2.0 / hh * 100.0, 1e-9));
        // Depth: eye distance 10 in [5, 15] is halfway.
        assert!(close(z, 0.5, 1e-12));
        // Orthographic: depth along the view does not move the point.
        let (x2, y2, z2) = cam
            .project(Point3::new(1.0, 4.0, 2.0), w, h, (5.0, 15.0))
            .unwrap();
        assert!(close(x2, x, 1e-9) && close(y2, y, 1e-9));
        assert!(close(z2, 0.9, 1e-12));
    }

    #[test]
    fn perspective_projection_matches_closed_form() {
        let mut cam = Camera3d::new(NamedView::Front, Projection::Perspective);
        cam.distance = 10.0;
        cam.fov_y = 60f64.to_radians();
        let (w, h) = (300, 200);
        let t = 30f64.to_radians().tan();
        let (near, far) = (2.0, 50.0);
        // The target projects to the centre.
        let (x, y, _) = cam.project(Point3::ORIGIN, w, h, (near, far)).unwrap();
        assert!(close(x, 150.0, 1e-9) && close(y, 100.0, 1e-9));
        // A point 4 behind the target (eye distance 14), offset (1, 2).
        let (x, y, z) = cam
            .project(Point3::new(1.0, 4.0, 2.0), w, h, (near, far))
            .unwrap();
        assert!(close(x, 150.0 + 1.0 / (14.0 * t * 1.5) * 150.0, 1e-9));
        assert!(close(y, 100.0 - 2.0 / (14.0 * t) * 100.0, 1e-9));
        // Depth = far (d - near) / (d (far - near)).
        assert!(close(z, far * (14.0 - near) / (14.0 * (far - near)), 1e-12));
        // Near and far planes map to 0 and 1.
        let zn = cam
            .project(Point3::new(0.0, -8.0, 0.0), w, h, (near, far))
            .unwrap()
            .2;
        let zf = cam
            .project(Point3::new(0.0, 40.0, 0.0), w, h, (near, far))
            .unwrap()
            .2;
        assert!(close(zn, 0.0, 1e-12) && close(zf, 1.0, 1e-12));
        // Behind the eye: no projection.
        assert!(cam
            .project(Point3::new(0.0, -20.0, 0.0), w, h, (near, far))
            .is_none());
    }

    /// Fit puts every corner inside the frame shrunk by the margin, with
    /// at least one on its edge, in every view and both projections.
    #[test]
    fn fit_frames_a_box_with_the_margin() {
        let b = Aabb3::new(Point3::new(-20.0, 5.0, 0.0), Point3::new(100.0, 45.0, 18.0));
        let (w, h) = (960u32, 640u32);
        let margin = 1.1;
        for proj in [Projection::Orthographic, Projection::Perspective] {
            for view in NamedView::ALL {
                let mut cam = Camera3d::new(view, proj);
                cam.yaw += 0.1; // off-axis too
                assert!(cam.fit(&b, w as f64 / h as f64, margin));
                let nf = cam.clip_range(Some(&b));
                let mut worst: f64 = 0.0;
                for p in aabb_corners(&b) {
                    let (x, y, z) = cam.project(p, w, h, nf).unwrap();
                    let nx = (x / w as f64 * 2.0 - 1.0).abs();
                    let ny = (1.0 - y / h as f64 * 2.0).abs();
                    assert!(nx <= 1.0 / margin + 1e-9, "{view:?} {proj:?} x {nx}");
                    assert!(ny <= 1.0 / margin + 1e-9, "{view:?} {proj:?} y {ny}");
                    assert!((0.0..=1.0).contains(&z), "{view:?} {proj:?} depth {z}");
                    worst = worst.max(nx).max(ny);
                }
                assert!(
                    close(worst, 1.0 / margin, 1e-9),
                    "{view:?} {proj:?} touches"
                );
            }
        }
    }
}
