//! Local lights of the presentation render: points, spots and strings of
//! bulbs, in lumens.

use crate::solid::{Point3, Vec3};

/// One lux in the presentation render's irradiance units. The renderer's
/// light is relative: the [`super::Environment::sky`] preset gives a level surface
/// an irradiance of about 3.5 (sun and dome), which is the 110 000 lux of a
/// clear summer noon. Lights, given in lumens, are converted with this
/// factor, so they sit in their true proportion to that daylight: a 400 lm
/// lantern is invisible at noon and lights a path at night, at an exposure
/// some 10 to 12 stops above the daylight one. The [`super::Environment::dusk`] and
/// [`super::Environment::night`] presets are given in the same units.
pub const LUX: f64 = 1.0 / 32_000.0;

/// Most lights a scene may carry (a string of bulbs counts as one).
pub const MAX_LIGHTS: usize = 128;

/// Most bulbs over all of a scene's strings.
pub const MAX_BULBS: usize = 8192;

/// The radius (mm) of a string's bulbs when none is given.
pub const DEFAULT_BULB_RADIUS: f64 = 6.0;

/// Where a light is and how it spreads its light.
#[derive(Debug, Clone, PartialEq)]
pub enum LightShape {
    /// The same light in every direction from `position`.
    Point { position: Point3 },
    /// A cone from `position` around `direction` (need not be unit):
    /// `angle_deg` is the cone's full opening, and the outer `blend`
    /// fraction of its half-angle fades to nothing ([`spot_falloff`]).
    Spot {
        position: Point3,
        direction: Vec3,
        angle_deg: f64,
        blend: f64,
    },
    /// Bulbs every `spacing` mm along a polyline, each a point light
    /// ([`string_bulbs`]); every segment droops by `sag` mm at its middle.
    String {
        path: Vec<Point3>,
        spacing: f64,
        sag: f64,
    },
}

/// A light of the presentation render (the working render ignores it).
///
/// A light is a glowing sphere of `radius` (0: a point): it lights what it
/// can see (shadow rays are stopped by every part, the fixture it sits in
/// included, and pass through glass, tinted, as the sun's do), and it is
/// seen itself, by the camera and in reflections, as a small bright ball. It
/// does not stop rays: a part behind it is seen through it.
#[derive(Debug, Clone, PartialEq)]
pub struct Light {
    pub shape: LightShape,
    /// Linear colour. Only its hue counts: it is scaled to luminance 1, so
    /// `power` alone says how bright the light is.
    pub color: [f64; 3],
    /// Luminous flux in lumens (each bulb's, for a string): what leaves the
    /// light, all of it inside the cone for a spot.
    pub power: f64,
    /// Radius of the glowing sphere (mm); larger gives softer shadows.
    pub radius: f64,
}

/// The fade of a spot toward its rim: 1 inside the inner cone, 0 outside
/// the outer one, `smoothstep(cos_outer, cos_inner, cos)` between, with
/// `cos` the cosine of the angle from the spot's axis.
pub fn spot_falloff(cos: f64, cos_outer: f64, cos_inner: f64) -> f64 {
    if cos >= cos_inner {
        return 1.0;
    }
    if cos <= cos_outer {
        return 0.0;
    }
    let t = (cos - cos_outer) / (cos_inner - cos_outer);
    t * t * (3.0 - 2.0 * t)
}

/// The cosines of a spot's outer and inner cone for a full opening of
/// `angle_deg` and a `blend` fraction of the half-angle that fades.
pub fn spot_cones(angle_deg: f64, blend: f64) -> (f64, f64) {
    let outer = (0.5 * angle_deg.clamp(0.1, 179.9)).to_radians();
    let inner = outer * (1.0 - blend.clamp(0.0, 1.0));
    let (co, ci) = (outer.cos(), inner.cos());
    // A blend of 0 is a hard edge; keep the two apart so the fade is
    // defined.
    (co, ci.max(co + 1e-9))
}

/// The solid angle a spot's light fills, its falloff counted: the integral
/// of [`spot_falloff`] over the sphere, closed form `2 pi ((1 - cos_inner)
/// + (cos_inner - cos_outer) / 2)` (smoothstep averages 1/2 over its
/// interval, and `d omega = 2 pi d cos` on the sphere).
pub fn spot_solid_angle(cos_outer: f64, cos_inner: f64) -> f64 {
    std::f64::consts::TAU * ((1.0 - cos_inner) + 0.5 * (cos_inner - cos_outer))
}

/// A colour scaled to luminance 1 (Rec. 709 weights); white for one with
/// none.
pub fn unit_luminance(c: [f64; 3]) -> [f64; 3] {
    let c = c.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if y > 1e-12 {
        c.map(|v| v / y)
    } else {
        [1.0; 3]
    }
}

/// The bulbs of a string: along the polyline `path`, each segment drooping
/// to `sag` mm below its chord at its middle (a parabola, `z -= 4 sag t (1 -
/// t)`), one bulb at the start and then one every `spacing` mm of length
/// along the drooping curve. At most `limit` bulbs; `None` past it.
pub fn string_bulbs(path: &[Point3], spacing: f64, sag: f64, limit: usize) -> Option<Vec<Point3>> {
    const STEPS: usize = 64;
    let mut out = Vec::new();
    if path.is_empty() || spacing.is_nan() || spacing <= 0.0 {
        return Some(out);
    }
    let at = |a: Point3, b: Point3, t: f64| {
        Point3::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.z + (b.z - a.z) * t - 4.0 * sag * t * (1.0 - t),
        )
    };
    out.push(path[0]);
    // Length since the last bulb.
    let mut since = 0.0;
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut prev = a;
        for k in 1..=STEPS {
            let p = at(a, b, k as f64 / STEPS as f64);
            let mut seg = p.distance(prev);
            let mut from = prev;
            while since + seg >= spacing {
                let f = (spacing - since) / seg;
                let q = Point3::new(
                    from.x + (p.x - from.x) * f,
                    from.y + (p.y - from.y) * f,
                    from.z + (p.z - from.z) * f,
                );
                if out.len() >= limit {
                    return None;
                }
                out.push(q);
                seg -= spacing - since;
                since = 0.0;
                from = q;
            }
            since += seg;
            prev = p;
        }
    }
    Some(out)
}

/// A light as a backend uses it: a sphere (or a set of equal spheres, a
/// string's bulbs) of radiant intensity `intensity` along its axis, in the
/// renderer's units per mm^2 of distance: the irradiance it gives a surface
/// facing it at distance `d` mm is `intensity falloff / d^2`.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameLight {
    /// Centres of the spheres: one for a point or spot, a string's bulbs.
    pub centers: Vec<Point3>,
    /// Radius of each sphere (mm).
    pub radius: f64,
    /// Radiant intensity of each sphere (linear colour) along the axis:
    /// `power LUX 1e6 / omega` times the unit-luminance colour, with `omega`
    /// `4 pi`, or [`spot_solid_angle`] for a spot (1e6: lux are per m^2).
    pub intensity: [f64; 3],
    /// For a spot: the unit axis and the cosines of the outer and inner
    /// cone ([`spot_falloff`] of the angle between the axis and the
    /// direction from the centre to the lit point).
    pub spot: Option<(Vec3, f64, f64)>,
}

impl FrameLight {
    /// The light of `l`, or why not. `bulbs` is how many bulbs earlier
    /// strings used ([`MAX_BULBS`] in all).
    pub fn of(l: &Light, bulbs: usize) -> Result<FrameLight, String> {
        if !(l.power.is_finite() && l.power >= 0.0) {
            return Err("a light's power is a number of lumens, 0 or more".into());
        }
        if !(l.radius.is_finite() && l.radius >= 0.0) {
            return Err("a light's radius is a length in mm, 0 or more".into());
        }
        let color = unit_luminance(l.color);
        let per = |omega: f64| color.map(|c| c * l.power * LUX * 1e6 / omega);
        let four_pi = 2.0 * std::f64::consts::TAU;
        Ok(match &l.shape {
            LightShape::Point { position } => FrameLight {
                centers: vec![*position],
                radius: l.radius,
                intensity: per(four_pi),
                spot: None,
            },
            LightShape::Spot {
                position,
                direction,
                angle_deg,
                blend,
            } => {
                let axis = direction
                    .normalized()
                    .ok_or("a spot's direction must be a non-zero vector")?;
                let (co, ci) = spot_cones(*angle_deg, *blend);
                FrameLight {
                    centers: vec![*position],
                    radius: l.radius,
                    intensity: per(spot_solid_angle(co, ci)),
                    spot: Some((axis, co, ci)),
                }
            }
            LightShape::String { path, spacing, sag } => {
                if !(spacing.is_finite() && *spacing > 0.0) {
                    return Err("a string's spacing is a length in mm, more than 0".into());
                }
                let left = MAX_BULBS.saturating_sub(bulbs);
                let centers = string_bulbs(path, *spacing, *sag, left)
                    .ok_or_else(|| format!("at most {MAX_BULBS} bulbs over all strings"))?;
                FrameLight {
                    centers,
                    radius: l.radius,
                    intensity: per(four_pi),
                    spot: None,
                }
            }
        })
    }

    /// The irradiance (linear colour) this light gives a surface at `p`
    /// with unit normal `n`, shadows left out, its spheres taken as points:
    /// the sum over centres of `intensity falloff max(n . w, 0) / d^2`.
    pub fn irradiance_unshadowed(&self, p: Point3, n: Vec3) -> [f64; 3] {
        let mut e = [0.0; 3];
        for c in &self.centers {
            let v = *c - p;
            let d2 = v.dot(v);
            if d2 <= 0.0 {
                continue;
            }
            let w = v.scale(1.0 / d2.sqrt());
            let f = match self.spot {
                Some((axis, co, ci)) => spot_falloff(-w.dot(axis), co, ci),
                None => 1.0,
            };
            let k = f * n.dot(w).max(0.0) / d2;
            for (ei, ii) in e.iter_mut().zip(self.intensity) {
                *ei += ii * k;
            }
        }
        e
    }
}

/// The lights of a frame: the first [`MAX_LIGHTS`] valid ones that give
/// light, their bulbs within [`MAX_BULBS`].
pub fn frame_lights(lights: &[Light]) -> Vec<FrameLight> {
    let mut out: Vec<FrameLight> = Vec::new();
    let mut bulbs = 0;
    for l in lights.iter().take(MAX_LIGHTS) {
        if let Ok(f) = FrameLight::of(l, bulbs) {
            if l.power > 0.0 && !f.centers.is_empty() {
                bulbs += f.centers.len();
                out.push(f);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_bulbs_lie_along_the_drooping_path() {
        let path = [Point3::new(0.0, 0.0, 0.0), Point3::new(1000.0, 0.0, 0.0)];
        // Straight: every 100 mm from the start, both ends.
        let b = string_bulbs(&path, 100.0, 0.0, 100).unwrap();
        assert_eq!(b.len(), 11);
        for (k, p) in b.iter().enumerate() {
            assert!(
                (p.x - 100.0 * k as f64).abs() < 1e-6 && p.z.abs() < 1e-9,
                "{k}: {p:?}"
            );
        }
        // Drooping 100 mm: the parabola's length is 1026.1 mm (closed form
        // for z = -4 s t (1 - t) over a 1000 mm chord), so 11 bulbs, the
        // middle one 100 mm low, equally spaced along the curve.
        let s: f64 = 100.0;
        // Half chord h, end slope k: h sqrt(1 + k^2) + h asinh(k) / k.
        let (h, k) = (500.0f64, 4.0 * s / 1000.0);
        let len = h * (1.0 + k * k).sqrt() + h * k.asinh() / k;
        assert!((len - 1026.1).abs() < 0.1, "{len}");
        let b = string_bulbs(&path, 100.0, s, 100).unwrap();
        assert_eq!(b.len(), 1 + (len / 100.0) as usize);
        let lowest = b.iter().map(|p| p.z).fold(f64::INFINITY, f64::min);
        assert!((lowest + 100.0).abs() < 1.0, "{lowest}");
        for w in b.windows(2) {
            let d = w[0].distance(w[1]);
            assert!(d <= 100.0 + 1e-9 && d > 99.0, "chord between bulbs {d}");
        }
        // Spacing carries over corners, and the limit holds.
        let corner = [
            Point3::ORIGIN,
            Point3::new(150.0, 0.0, 0.0),
            Point3::new(150.0, 150.0, 0.0),
        ];
        let b = string_bulbs(&corner, 100.0, 0.0, 100).unwrap();
        assert_eq!(b.len(), 4);
        assert!((b[2].x - 150.0).abs() < 1e-9 && (b[2].y - 50.0).abs() < 1e-9);
        assert!(string_bulbs(&path, 1.0, 0.0, 100).is_none());
    }

    #[test]
    fn spot_light_formulas() {
        // The falloff's solid angle against numeric integration.
        for (angle, blend) in [(60.0, 0.15), (30.0, 0.0), (120.0, 1.0), (10.0, 0.5)] {
            let (co, ci) = spot_cones(angle, blend);
            let n = 200_000;
            let mut num = 0.0;
            for k in 0..n {
                let c = -1.0 + 2.0 * (k as f64 + 0.5) / n as f64;
                num += spot_falloff(c, co, ci) * 2.0 / n as f64;
            }
            num *= std::f64::consts::TAU;
            let closed = spot_solid_angle(co, ci);
            // (A hard edge, blend 0, costs the midpoint rule a little.)
            assert!(
                (num - closed).abs() < 5e-4 * closed,
                "{angle} {blend}: {num} {closed}"
            );
        }
        assert_eq!(spot_falloff(1.0, 0.5, 0.9), 1.0);
        assert_eq!(spot_falloff(0.4, 0.5, 0.9), 0.0);
        assert!((spot_falloff(0.7, 0.5, 0.9) - 0.5).abs() < 1e-12);
        // A 1000 lm point light 1 m over a surface: 1000 / (4 pi) lux.
        let l = Light {
            shape: LightShape::Point {
                position: Point3::new(0.0, 0.0, 1000.0),
            },
            color: [1.0, 0.5, 0.25],
            power: 1000.0,
            radius: 0.0,
        };
        let f = FrameLight::of(&l, 0).unwrap();
        let e = f.irradiance_unshadowed(Point3::ORIGIN, Vec3::Z);
        let y = 0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2];
        let want = 1000.0 / (4.0 * std::f64::consts::PI) * LUX;
        assert!((y - want).abs() < 1e-12 * want.max(1.0), "{y} {want}");
        assert!(e[0] > e[1] && e[1] > e[2], "the colour's hue is kept");
        // Lights without power are left out of the frame.
        let off = Light {
            power: 0.0,
            ..l.clone()
        };
        assert_eq!(frame_lights(&[off, l]).len(), 1);
    }
}
