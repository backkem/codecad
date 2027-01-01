//! The working render's light and the reference shading and tone curve every
//! backend reproduces.

use crate::solid::Vec3;

use super::material::Material;

/// Which frame [`Lighting::key_direction`] is given in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LightFrame {
    /// Eye frame (x right, y up, z toward the viewer): the light turns with
    /// the camera, so every view is lit the same way (a CAD headlight).
    #[default]
    Camera,
    /// World frame (Z up): the light stays put while the camera orbits.
    World,
}

/// Abstract lighting: a directional key light, a weaker directional fill
/// light (diffuse only) and a uniform ambient term: the working render's
/// light. The presentation render is lit by an [`super::Environment`] instead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lighting {
    /// Direction from the scene toward the key light (need not be unit).
    pub key_direction: Vec3,
    /// Direction from the scene toward the fill light (need not be unit).
    pub fill_direction: Vec3,
    /// The frame both directions are given in.
    pub frame: LightFrame,
    /// Key light radiance scale (linear).
    pub key_intensity: f64,
    /// Fill light radiance scale (linear); 0 turns it off.
    pub fill_intensity: f64,
    /// Uniform ambient light (linear), applied to diffuse and specular
    /// reflectance alike.
    pub ambient: f64,
}

impl Default for Lighting {
    /// A headlight from slightly up and left of the eye, and a weak fill
    /// from the right, so the three visible faces of a box in the
    /// isometric view get three distinct shades and no face is left at
    /// ambient only.
    fn default() -> Self {
        Lighting {
            key_direction: Vec3::new(-0.25, 0.35, 1.0),
            fill_direction: Vec3::new(0.7, -0.2, 0.5),
            frame: LightFrame::Camera,
            key_intensity: 0.85,
            fill_intensity: 0.15,
            ambient: 0.2,
        }
    }
}

/// Blinn-Phong exponent for a perceptual roughness (`alpha = r^2`,
/// `s = 2 / alpha^2 - 2`), clamped to [1, 4096].
pub fn specular_exponent(roughness: f64) -> f64 {
    let a = (roughness.clamp(0.02, 1.0)).powi(2);
    (2.0 / (a * a) - 2.0).clamp(1.0, 4096.0)
}

/// The reference shading every backend reproduces, in linear light, before
/// tone mapping. `n`: unit surface normal facing the viewer; `v`: unit
/// direction toward the viewer; `l`: unit direction toward the key light;
/// `lf`: unit direction toward the fill light.
///
/// `kd = base (1 - metallic)`, `f0 = mix(0.04, base, metallic)`;
/// `ambient (kd + f0) + fill kd max(n.lf, 0)` plus, when `n.l > 0`,
/// `key (kd + F(v.h) (s + 8) / 8 (n.h)^s) n.l` with Schlick's Fresnel
/// `F(x) = f0 + (1 - f0)(1 - x)^5` and `s` from [`specular_exponent`].
pub fn shade(n: Vec3, v: Vec3, l: Vec3, lf: Vec3, m: &Material, light: &Lighting) -> [f64; 3] {
    let metallic = m.metallic.clamp(0.0, 1.0);
    let n_l = n.dot(l);
    let n_lf = n.dot(lf).max(0.0);
    let s = specular_exponent(m.roughness);
    let h = (v + l).normalized().unwrap_or(n);
    let n_h = n.dot(h).max(0.0);
    let v_h = v.dot(h).clamp(0.0, 1.0);
    let mut out = [0.0; 3];
    for (i, o) in out.iter_mut().enumerate() {
        let base = m.base_color[i].clamp(0.0, 1.0);
        let kd = base * (1.0 - metallic);
        let f0 = 0.04 + (base - 0.04) * metallic;
        let mut c = light.ambient * (kd + f0) + light.fill_intensity * kd * n_lf;
        if n_l > 0.0 {
            let fresnel = f0 + (1.0 - f0) * (1.0 - v_h).powi(5);
            let spec = fresnel * (s + 8.0) / 8.0 * n_h.powf(s);
            c += light.key_intensity * (kd + spec) * n_l;
        }
        *o = c;
    }
    out
}

/// How the working render draws an emissive material: `None` for one that
/// emits nothing, else the emission's hue at full brightness (divided by
/// its largest component). The working render shows such a part in that
/// colour, lit only a little by the view (`glow (0.8 + 0.2 max(n . v, 0))`,
/// linear, not tone mapped), so a lamp reads as lit whatever the lighting.
pub fn working_glow(m: &Material) -> Option<[f64; 3]> {
    let e = m
        .emission
        .map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
    let peak = e[0].max(e[1]).max(e[2]);
    (peak > 0.0).then(|| e.map(|v| v / peak))
}

/// The tone curve: Khronos PBR Neutral (linear in, linear display out, in
/// [0, 1]). Colours below about 0.76 pass through almost unchanged (a small
/// toe offset near black), brighter ones roll off to white. Follow with
/// [`super::encode_srgb`].
pub fn tone_map(c: [f64; 3]) -> [f64; 3] {
    const START: f64 = 0.8 - 0.04;
    const DESAT: f64 = 0.15;
    let mut c = c.map(|v| v.max(0.0));
    let x = c[0].min(c[1]).min(c[2]);
    let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    c = c.map(|v| v - offset);
    let peak = c[0].max(c[1]).max(c[2]);
    if peak < START {
        return c;
    }
    let d = 1.0 - START;
    let new_peak = 1.0 - d * d / (peak + d - START);
    c = c.map(|v| v * new_peak / peak);
    let g = 1.0 - 1.0 / (DESAT * (peak - new_peak) + 1.0);
    c.map(|v| v * (1.0 - g) + new_peak * g)
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::close;
    use crate::scene3d::{encode_srgb, srgb_to_linear};

    use super::*;

    #[test]
    fn shading_is_brighter_facing_the_light() {
        let m = Material::default();
        let l = Lighting::default();
        let v = Vec3::Z;
        let key = Vec3::new(0.0, 0.6, 0.8);
        let fill = Vec3::X;
        let lit = shade(Vec3::Z, v, key, fill, &m, &l);
        let grazing = shade(Vec3::new(0.0, -0.6, 0.8), v, key, fill, &m, &l);
        let away = shade(-Vec3::Y, v, key, fill, &m, &l);
        assert!(lit[0] > grazing[0] && grazing[0] > away[0]);
        // Facing away from both lights: ambient only.
        let amb = l.ambient * (m.base_color[0] + 0.04);
        assert!(close(away[0], amb, 1e-12));
        // Facing the fill: ambient plus the fill's diffuse term.
        let filled = shade(Vec3::X, v, key, fill, &m, &l);
        assert!(close(
            filled[0],
            amb + l.fill_intensity * m.base_color[0],
            1e-12
        ));
    }

    #[test]
    fn tone_curve_and_srgb() {
        assert_eq!(tone_map([0.0; 3]), [0.0; 3]);
        // Mid-tones pass with only the 0.04 toe offset.
        let t = tone_map([0.5, 0.4, 0.3]);
        assert!(close(t[0], 0.46, 1e-12) && close(t[2], 0.26, 1e-12));
        // Highlights roll off below 1, monotonically.
        let a = tone_map([2.0; 3])[0];
        let b = tone_map([8.0; 3])[0];
        assert!(a < b && b < 1.0 && a > 0.76);
        assert_eq!(encode_srgb(0.0), 0);
        assert_eq!(encode_srgb(1.0), 255);
        assert_eq!(encode_srgb(0.215_860_5), 128);
        for c in [0u8, 1, 30, 128, 200, 255] {
            assert_eq!(encode_srgb(srgb_to_linear(c)), c);
        }
    }

    #[test]
    fn working_glow_is_the_emission_hue() {
        assert_eq!(working_glow(&Material::default()), None);
        let m = Material {
            emission: [0.0, 2.0, 4.0],
            ..Material::default()
        };
        assert_eq!(working_glow(&m), Some([0.0, 0.5, 1.0]));
    }
}
