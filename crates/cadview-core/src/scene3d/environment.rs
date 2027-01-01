//! The presentation render's surroundings: a dome of light with a sun, and
//! the exposure.

use std::f64::consts::PI;

use crate::solid::Vec3;

use super::lights::LUX;
use super::shade::LightFrame;

/// A distant disc light: the sun outdoors, a soft box in a studio. Its
/// size sets how soft the shadows are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sun {
    /// Direction from the scene toward the light (need not be unit).
    pub direction: Vec3,
    /// The frame `direction` is given in: [`LightFrame::Camera`] turns the
    /// light with the camera (every view lit alike), [`LightFrame::World`]
    /// keeps it put.
    pub frame: LightFrame,
    /// Angular diameter in degrees, greater than 0: 0.53 is the real sun
    /// (crisp shadows), 10 to 30 a soft box (soft shadows).
    pub angle_deg: f64,
    /// Irradiance on a surface facing the light, linear and relative to
    /// the environment (it is multiplied by [`Environment::intensity`] too).
    pub irradiance: f64,
    /// Linear colour; multiplies the irradiance.
    pub color: [f64; 3],
}

/// What lights a presentation render and what it shows where nothing is
/// hit: a sky dome of three colours and an optional [`Sun`]. All of it is
/// procedural, so there is no image to ship. The working render ignores it.
///
/// The dome's radiance for a unit direction `d` (world, Z up) is
/// `horizon + (zenith - horizon) sqrt(d.z)` above the horizon and `ground`
/// below it ([`Environment::radiance`]), times `intensity`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Environment {
    /// Linear radiance straight up.
    pub zenith: [f64; 3],
    /// Linear radiance at the horizon, seen from above it.
    pub horizon: [f64; 3],
    /// Linear radiance of everything below the horizon (a scene's ground
    /// plane, when it has one, covers it).
    pub ground: [f64; 3],
    pub sun: Option<Sun>,
    /// Scales the dome and the sun together.
    pub intensity: f64,
    /// A studio backdrop for a scene with a ground: what is seen directly
    /// just above the horizon (by the camera, in a mirror, through glass)
    /// blends from the radiance of the open ground (its colour times the
    /// irradiance of the dome and the sun on a level surface, over pi, a
    /// closed form) into the dome over the lowest [`SWEEP_ELEVATION_DEG`]
    /// degrees, as a studio floor curves up into the wall. The ground then
    /// meets the backdrop without a line in a level view. The light that
    /// reaches surfaces is not changed. Without it the ground ends at a
    /// horizon (outdoors).
    pub sweep: bool,
    /// Aerial haze for a scene with a ground, as a distance (mm; 0 for
    /// none): the ground seen directly (by the camera, in a mirror, through
    /// glass) at distance `t` blends toward the dome's `horizon` colour by
    /// `1 - exp(-t / haze)`, so far ground fades into the sky at the horizon
    /// instead of ending in a line. Light reaching surfaces is not changed.
    pub haze: f64,
}

/// Elevation (degrees) over which the studio backdrop blends from the
/// ground into the dome ([`Environment::sweep`]).
pub const SWEEP_ELEVATION_DEG: f64 = 20.0;

/// The haze distance (mm) of the [`Environment::sky`] preset: ground
/// seen 150 m away is blended 63 % (1 - 1/e) into the horizon colour.
pub const SKY_HAZE: f64 = 150_000.0;

impl Environment {
    /// A neutral photo studio: a grey dome, bright overhead and dark toward
    /// the horizon (so metal has something to reflect), and a soft key
    /// light (16 degrees) from above and to the left of the camera, which
    /// turns with the camera like the working render's headlight. A
    /// horizontal surface in the open receives about `pi` in the isometric
    /// views (so a white floor comes out near 1 before tone mapping). The
    /// floor sweeps up into the dome ([`Environment::sweep`]).
    pub fn studio() -> Environment {
        Environment {
            zenith: [0.70; 3],
            horizon: [0.20; 3],
            ground: [0.12; 3],
            sun: Some(Sun {
                direction: Vec3::new(-0.7, 0.6, 0.4),
                frame: LightFrame::Camera,
                angle_deg: 16.0,
                irradiance: 1.9,
                color: [1.0, 0.98, 0.95],
            }),
            intensity: 1.0,
            sweep: true,
            haze: 0.0,
        }
    }

    /// Daylight: a blue sky, a pale horizon and the sun, 0.53 degrees, at 50
    /// degrees elevation from the south-west (world frame).
    pub fn sky() -> Environment {
        Environment {
            zenith: [0.08, 0.17, 0.40],
            horizon: [0.45, 0.52, 0.62],
            ground: [0.25, 0.23, 0.21],
            sun: Some(Sun {
                direction: Vec3::new(-0.45, -0.45, 0.766),
                frame: LightFrame::World,
                angle_deg: 0.53,
                irradiance: 3.2,
                color: [1.0, 0.94, 0.86],
            }),
            intensity: 1.0,
            sweep: false,
            haze: SKY_HAZE,
        }
    }

    /// Sunset, in [`LUX`] units: a warm horizon under a blue zenith, and
    /// the sun, warm and low (4 degrees, from the west, world frame). A
    /// level surface receives about 500 lux (dome and sun), so it wants an
    /// exposure about 7.5 stops above daylight's; garden lights barely show
    /// yet (lower `intensity` for the blue hour after it).
    pub fn dusk() -> Environment {
        let l = |c: [f64; 3]| c.map(|v| v * LUX);
        Environment {
            zenith: l([45.0, 70.0, 140.0]),
            horizon: l([200.0, 140.0, 110.0]),
            ground: l([40.0, 35.0, 30.0]),
            sun: Some(Sun {
                direction: Vec3::new(-0.9976, 0.0, 0.0698),
                frame: LightFrame::World,
                angle_deg: 0.53,
                irradiance: 3000.0 * LUX,
                color: [1.0, 0.62, 0.35],
            }),
            intensity: 1.0,
            sweep: false,
            haze: SKY_HAZE,
        }
    }

    /// A clear night, in [`LUX`] units: a near-black blue sky, a little
    /// lighter toward the horizon, and the full moon (0.52 degrees, cool, 35
    /// degrees up in the south-east, world frame) giving a surface facing it
    /// 0.3 lux. Lamps (`lights`) of a few hundred lumens give the surfaces
    /// near them 5 to 100 lux; an exposure of 10 to 12 stops shows them.
    pub fn night() -> Environment {
        let l = |c: [f64; 3]| c.map(|v| v * LUX);
        Environment {
            zenith: l([0.0025, 0.004, 0.009]),
            horizon: l([0.008, 0.009, 0.012]),
            ground: l([0.002, 0.002, 0.002]),
            sun: Some(Sun {
                direction: Vec3::new(0.579, -0.579, 0.574),
                frame: LightFrame::World,
                angle_deg: 0.52,
                irradiance: 0.3 * LUX,
                color: [0.75, 0.85, 1.0],
            }),
            intensity: 1.0,
            sweep: false,
            haze: SKY_HAZE,
        }
    }

    /// The same radiance `l` from every direction, no sun: the furnace.
    pub fn uniform(l: [f64; 3]) -> Environment {
        Environment {
            zenith: l,
            horizon: l,
            ground: l,
            sun: None,
            intensity: 1.0,
            sweep: false,
            haze: 0.0,
        }
    }

    /// The dome's linear radiance toward unit direction `d` (world), the
    /// sun left out, `intensity` included.
    pub fn radiance(&self, d: Vec3) -> [f64; 3] {
        let k = self.intensity.max(0.0);
        if d.z >= 0.0 {
            let t = d.z.min(1.0).sqrt();
            std::array::from_fn(|i| k * (self.horizon[i] + (self.zenith[i] - self.horizon[i]) * t))
        } else {
            self.ground.map(|g| k * g)
        }
    }

    /// The dome's irradiance on a horizontal surface facing up, closed
    /// form: `pi (horizon + 0.8 (zenith - horizon))`, times `intensity`.
    pub fn dome_horizontal_irradiance(&self) -> [f64; 3] {
        let k = self.intensity.max(0.0) * PI;
        std::array::from_fn(|i| k * (self.horizon[i] + 0.8 * (self.zenith[i] - self.horizon[i])))
    }
}

impl Default for Environment {
    /// [`Environment::studio`].
    fn default() -> Self {
        Environment::studio()
    }
}

/// The sun as a backend uses it, in world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSun {
    /// Unit direction toward the sun's centre, world frame.
    pub direction: Vec3,
    /// Cosine of the sun's angular radius.
    pub cos_radius: f64,
    /// Linear radiance inside the disc: `irradiance color / (pi sin^2
    /// radius)`, so a surface facing it receives exactly `irradiance color`
    /// (times the environment's intensity).
    pub radiance: [f64; 3],
}

impl FrameSun {
    /// Solid angle of the disc (sr).
    pub fn solid_angle(&self) -> f64 {
        std::f64::consts::TAU * (1.0 - self.cos_radius)
    }
}

/// The environment of a frame: the dome colours with the intensity
/// applied, and the sun resolved into world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameEnvironment {
    /// The scene's environment, intensity applied to the dome colours
    /// (so `intensity` here is 1).
    pub dome: Environment,
    pub sun: Option<FrameSun>,
}

impl FrameEnvironment {
    /// The radiance seen toward unit direction `d`: dome plus sun.
    pub fn radiance(&self, d: Vec3) -> [f64; 3] {
        let mut l = self.dome.radiance(d);
        if let Some(s) = self.sun {
            if d.dot(s.direction) >= s.cos_radius {
                for (li, si) in l.iter_mut().zip(s.radiance) {
                    *li += si;
                }
            }
        }
        l
    }
}

/// Smallest sun the tracer accepts, degrees of angular diameter.
pub const MIN_SUN_ANGLE_DEG: f64 = 0.05;

/// Exposure in stops: the linear colour is multiplied by `2^ev` before the
/// tone curve.
pub fn exposure_scale(ev: f64) -> f64 {
    if ev.is_finite() {
        2f64.powf(ev.clamp(-20.0, 20.0))
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::{close, vclose};
    use crate::scene3d::{build_frame, Scene3d};

    use super::*;

    /// The dome's horizontal irradiance closed form against a numeric
    /// integral, and the sun's radiance normalisation: a surface facing a
    /// sun of any size receives its stated irradiance.
    #[test]
    fn environment_irradiance_closed_forms() {
        let env = Environment::studio();
        let e = env.dome_horizontal_irradiance();
        // Midpoint rule over mu = cos(theta): E = 2 pi int L(mu) mu dmu.
        let n = 200_000;
        let mut num = [0.0; 3];
        for k in 0..n {
            let mu = (k as f64 + 0.5) / n as f64;
            let l = env.radiance(Vec3::new((1.0 - mu * mu).sqrt(), 0.0, mu));
            for c in 0..3 {
                num[c] += std::f64::consts::TAU * l[c] * mu / n as f64;
            }
        }
        for c in 0..3 {
            assert!(close(num[c], e[c], 1e-6), "{num:?} vs {e:?}");
        }
        for angle in [0.53, 10.0, 40.0] {
            let mut scene = Scene3d::default();
            scene.environment.sun = Some(Sun {
                direction: Vec3::Z,
                frame: LightFrame::World,
                angle_deg: angle,
                irradiance: 2.0,
                color: [1.0, 0.5, 0.25],
            });
            let f = build_frame(&scene, 10, 10);
            let s = f.environment.sun.unwrap();
            assert!(vclose(s.direction, Vec3::Z, 1e-12));
            // Irradiance of a uniform cap about the normal: L pi sin^2 r.
            let sin2 = 1.0 - s.cos_radius * s.cos_radius;
            for (c, want) in [2.0, 1.0, 0.5].into_iter().enumerate() {
                assert!(close(s.radiance[c] * PI * sin2, want, 1e-9));
            }
            assert!(f.environment.radiance(Vec3::Z)[0] > s.radiance[0]);
        }
        assert_eq!(exposure_scale(1.0), 2.0);
        assert_eq!(exposure_scale(-2.0), 0.25);
        assert_eq!(exposure_scale(f64::NAN), 1.0);
    }

    #[test]
    fn the_sky_preset_is_noon_in_lux() {
        // LUX ties the light units to daylight: the sky preset gives a level
        // surface about 110 000 lux; dusk about 500, the night's moon 0.3 on
        // a surface facing it.
        let level = |e: Environment| {
            let d = e.dome_horizontal_irradiance();
            let mut y = 0.2126 * d[0] + 0.7152 * d[1] + 0.0722 * d[2];
            if let Some(s) = e.sun {
                let n = s.direction.normalized().unwrap();
                let c = 0.2126 * s.color[0] + 0.7152 * s.color[1] + 0.0722 * s.color[2];
                y += s.irradiance * c * n.z.max(0.0);
            }
            y / LUX
        };
        let noon = level(Environment::sky());
        assert!((90_000.0..130_000.0).contains(&noon), "{noon}");
        let dusk = level(Environment::dusk());
        assert!((300.0..800.0).contains(&dusk), "{dusk}");
        let night = level(Environment::night());
        assert!((0.05..0.5).contains(&night), "{night}");
    }
}
