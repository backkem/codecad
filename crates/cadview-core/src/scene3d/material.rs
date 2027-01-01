//! Surfaces: physical parameters, and the colour of cut faces.

use crate::texture::Texturing;

use super::color::srgb_to_linear;
use super::pattern::Pattern;

/// A simple physically based material.
///
/// The first three fields are what every backend draws. The rest are
/// physical parameters for the presentation render (a path tracer); the
/// working render ignores them and shades `base_color`, `metallic` and
/// `roughness` only. None of them names a material: "oak" or "steel" is a
/// script's word, mapped to these numbers by a render option.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    /// Linear-light base colour (albedo for dielectrics, reflectance for
    /// metals), each in [0, 1].
    pub base_color: [f64; 3],
    /// 0 = dielectric, 1 = metal.
    pub metallic: f64,
    /// Perceptual roughness, 0 = mirror, 1 = fully rough.
    pub roughness: f64,
    /// Share of light that passes through the surface as through a
    /// dielectric (glass), 0..1. Light that enters is tinted by
    /// `base_color` once.
    pub transmission: f64,
    /// Index of refraction of the dielectric: it sets the reflectance at
    /// normal incidence of dielectric surfaces, `((ior - 1) / (ior + 1))^2`
    /// (0.04 at 1.5), and the bending of transmitted light. 1 gives a
    /// surface with no specular reflection at all (pure Lambert).
    pub ior: f64,
    /// Emitted radiance, linear light (0 for none).
    pub emission: [f64; 3],
    /// A clear dielectric coat over the surface (lacquer, varnish, gloss
    /// paint), 0..1; reflectance 0.04 at normal incidence.
    pub clearcoat: f64,
    /// Perceptual roughness of the coat.
    pub clearcoat_roughness: f64,
    /// A procedural surface pattern that needs no texture coordinates.
    pub pattern: Pattern,
    /// Image textures and how they lie on the surface
    /// ([`crate::texture`]); both renders draw them.
    pub texture: Option<Texturing>,
}

impl Material {
    /// A dielectric with an sRGB-encoded base colour and roughness 0.5.
    pub fn from_srgb8(r: u8, g: u8, b: u8) -> Material {
        Material {
            base_color: [r, g, b].map(srgb_to_linear),
            metallic: 0.0,
            roughness: 0.5,
            transmission: 0.0,
            ior: DEFAULT_IOR,
            emission: [0.0; 3],
            clearcoat: 0.0,
            clearcoat_roughness: 0.1,
            pattern: Pattern::Flat,
            texture: None,
        }
    }

    /// Reflectance at normal incidence of a dielectric with this
    /// material's index of refraction.
    pub fn dielectric_f0(&self) -> f64 {
        let n = self.ior.max(1.0);
        ((n - 1.0) / (n + 1.0)).powi(2)
    }
}

/// Default index of refraction (common glass, lacquer, plastics).
pub const DEFAULT_IOR: f64 = 1.5;

impl Default for Material {
    /// Light grey, sRGB (200, 200, 200), dielectric, roughness 0.5, opaque,
    /// index of refraction 1.5, no emission, coat or pattern.
    fn default() -> Self {
        Material::from_srgb8(200, 200, 200)
    }
}

/// Linear-light tint every derived section colour leans toward: a muted
/// brick red, the colour drawings traditionally give cut material.
pub const SECTION_TINT: [f64; 3] = [0.55, 0.10, 0.07];

/// The flat colour a cut face of a part with material `m` gets when its
/// item names none (linear light, unlit): `0.3 base + 0.4 SECTION_TINT`.
/// It keeps the part's own hue in it, so neighbouring cut parts stay
/// apart, while the shift toward red keeps a cut face from passing for a
/// lit face of the same part.
pub fn default_section_color(m: &Material) -> [f64; 3] {
    std::array::from_fn(|i| 0.3 * m.base_color[i].clamp(0.0, 1.0) + 0.4 * SECTION_TINT[i])
}
