//! Ambient occlusion: its sample points and how it darkens a pixel.

use crate::solid::Vec3;

/// Ambient occlusion: surfaces that see less of the open sky around them
/// get darker. It is what makes holes, pockets and gaps between parts read
/// darker than the faces around them, and what puts a soft contact shadow
/// on the ground. Screen-space: every backend estimates, for each pixel,
/// the share of [`ao_kernel`] sample points (in the hemisphere around the
/// surface normal) that lie behind a nearer surface, rotated per pixel by
/// [`ao_rotation`] and averaged over each 4 x 4 block of pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Occlusion {
    /// Sampling radius in mm; `None` for [`AO_RADIUS_FRACTION`] of the
    /// scene's diagonal.
    pub radius: Option<f64>,
    /// How dark a fully occluded point gets: the final colour is
    /// multiplied by `1 - strength * occlusion` (see [`apply_occlusion`]).
    pub strength: f64,
}

/// Default ambient-occlusion radius as a share of the scene's diagonal.
pub const AO_RADIUS_FRACTION: f64 = 0.15;

/// Number of sample points in [`ao_kernel`].
pub const AO_SAMPLES: usize = 16;

impl Default for Occlusion {
    fn default() -> Self {
        Occlusion {
            radius: None,
            strength: 1.0,
        }
    }
}

/// How occlusion darkens a final pixel: `color` is the tone-mapped linear
/// colour, `occlusion` the estimated share of the hemisphere that is
/// blocked, in [0, 1].
pub fn apply_occlusion(color: [f64; 3], occlusion: f64, strength: f64) -> [f64; 3] {
    let v = (1.0 - strength.clamp(0.0, 1.0) * occlusion.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    color.map(|c| c * v)
}

/// The radical inverse of `i` in base 2 (van der Corput).
fn radical_inverse(mut i: u32) -> f64 {
    i = i.reverse_bits();
    i as f64 / 4_294_967_296.0
}

/// The ambient-occlusion sample points, in a tangent frame with +Z along
/// the surface normal, inside the unit hemisphere: a Hammersley set mapped
/// to cosine-weighted directions, kept at least 10° above the surface, at
/// lengths spread evenly from 0.25 to 1 (so pockets about as deep as the
/// radius read dark, not only their corners).
pub fn ao_kernel() -> [Vec3; AO_SAMPLES] {
    let n = AO_SAMPLES;
    let min_z = 10f64.to_radians().sin();
    std::array::from_fn(|i| {
        let u1 = (i as f64 + 0.5) / n as f64;
        let u2 = radical_inverse(i as u32);
        let phi = std::f64::consts::TAU * u2;
        let z = (1.0 - u1).sqrt().max(min_z);
        let r = (1.0 - z * z).max(0.0).sqrt();
        let t = i as f64 / (n - 1) as f64;
        let len = 0.25 + 0.75 * t;
        Vec3::new(r * phi.cos(), r * phi.sin(), z).scale(len)
    })
}

/// The 4 x 4 ordered-dither (Bayer) matrix.
const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// The kernel's rotation about the normal at pixel `(x, y)`, as
/// `(cos, sin)`: one of 16 angles in steps of 22.5°, laid out as a 4 x 4
/// Bayer pattern, so every aligned 4 x 4 block holds each angle once and
/// the backend's 4 x 4 average sees all 256 sample directions.
pub fn ao_rotation(x: u32, y: u32) -> (f64, f64) {
    let k = BAYER4[(y % 4) as usize][(x % 4) as usize] as f64;
    let a = std::f64::consts::TAU * k / 16.0;
    (a.cos(), a.sin())
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::close;

    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn occlusion_kernel_and_rotations() {
        let k = ao_kernel();
        let min_z = 10f64.to_radians().sin();
        for (i, p) in k.iter().enumerate() {
            let len = p.length();
            assert!(
                (0.2 - 1e-12..=1.0 + 1e-12).contains(&len),
                "{i}: length {len}"
            );
            assert!(p.z / len >= min_z - 1e-12, "{i}: elevation");
        }
        // Every aligned 4 x 4 block holds each of the 16 angles once.
        for (bx, by) in [(0, 0), (4, 8), (12, 4)] {
            let mut seen: Vec<i64> = (0..16)
                .map(|j| {
                    let (c, s) = ao_rotation(bx + j % 4, by + j / 4);
                    (s.atan2(c).rem_euclid(std::f64::consts::TAU) / (PI / 8.0)).round() as i64 % 16
                })
                .collect();
            seen.sort();
            assert_eq!(seen, (0..16).collect::<Vec<_>>());
        }
        let a = apply_occlusion([0.5, 0.4, 1.0], 0.5, 0.8);
        assert!(close(a[0], 0.3, 1e-12) && close(a[1], 0.24, 1e-12) && close(a[2], 0.6, 1e-12));
        assert_eq!(apply_occlusion([0.5; 3], 0.0, 1.0), [0.5; 3]);
    }
}
