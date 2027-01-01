//! Colour: sRGB and linear light, OKLab, contrast, and the part palette.

/// sRGB-encoded component (0..=255) to linear light (0..=1), IEC 61966-2-1.
pub fn srgb_to_linear(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light (clamped to 0..=1) to an sRGB-encoded component (0..=255),
/// IEC 61966-2-1, rounded to nearest.
pub fn encode_srgb(c: f64) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let e = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (e * 255.0).round().clamp(0.0, 255.0) as u8
}

/// sRGB-encoded colour to OKLab `[L, a, b]` (Björn Ottosson's matrices).
/// Euclidean distance in OKLab is a perceptual colour difference: about
/// 0.02 is just noticeable.
pub fn oklab_from_srgb(c: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = c.map(srgb_to_linear);
    let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
    let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
    let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// OKLab `[L, a, b]` to linear-light RGB (may fall outside [0, 1]).
fn linear_from_oklab([l, a, b]: [f64; 3]) -> [f64; 3] {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    ]
}

/// Lightness of the palette's three alternating steps (OKLab L).
pub const PALETTE_LIGHTNESS: [f64; 3] = [0.80, 0.70, 0.62];

/// Chroma of every palette colour (OKLab): muted, so parts read as
/// materials rather than as signal colours.
pub const PALETTE_CHROMA: f64 = 0.075;

/// Hue of the first palette colour, degrees (a warm sand).
pub const PALETTE_START_HUE_DEG: f64 = 70.0;

/// The `i`-th palette colour, sRGB-encoded. Hues step by the golden angle
/// (137.5°), so any run of neighbours is spread around the hue circle, and
/// lightness cycles through the three [`PALETTE_LIGHTNESS`] steps, so
/// colours whose hues come close (8 and 13 apart) differ in lightness.
/// Deterministic, no state: part `i` always gets the same colour.
pub fn palette_color(i: usize) -> [u8; 3] {
    const GOLDEN_ANGLE_DEG: f64 = 137.507_764_050_037_85;
    let hue = (PALETTE_START_HUE_DEG + i as f64 * GOLDEN_ANGLE_DEG).to_radians();
    let l = PALETTE_LIGHTNESS[i % 3];
    let lin = linear_from_oklab([l, PALETTE_CHROMA * hue.cos(), PALETTE_CHROMA * hue.sin()]);
    lin.map(encode_srgb)
}

/// The first `n` palette colours (see [`palette_color`]).
pub fn palette(n: usize) -> Vec<[u8; 3]> {
    (0..n).map(palette_color).collect()
}

/// WCAG 2 relative luminance of an sRGB colour, in [0, 1].
pub fn relative_luminance(c: [u8; 3]) -> f64 {
    let [r, g, b] = c.map(srgb_to_linear);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG 2 contrast ratio of two sRGB colours, in [1, 21].
pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[cfg(test)]
mod tests {
    use crate::scene3d::testing::close;

    use super::*;

    /// Neighbouring palette colours differ by at least 0.12 in OKLab (six
    /// times a just-noticeable difference), any two of the first 16 by at
    /// least 0.05, and every colour stays muted: its chroma is the
    /// palette's (no gamut clipping) and its lightness one of the three
    /// steps.
    #[test]
    fn palette_neighbours_are_distinct_and_calm() {
        let p = palette(64);
        let lab: Vec<[f64; 3]> = p.iter().map(|&c| oklab_from_srgb(c)).collect();
        let dist = |a: [f64; 3], b: [f64; 3]| {
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        };
        let neighbour = lab
            .windows(2)
            .map(|w| dist(w[0], w[1]))
            .fold(f64::INFINITY, f64::min);
        let mut any: f64 = f64::INFINITY;
        for i in 0..16 {
            for j in i + 1..16 {
                any = any.min(dist(lab[i], lab[j]));
            }
        }
        eprintln!(
            "palette: least neighbour difference {neighbour:.3}, least of the first 16 {any:.3}"
        );
        assert!(neighbour >= 0.12);
        assert!(any >= 0.05);
        for (i, l) in lab.iter().enumerate() {
            let chroma = l[1].hypot(l[2]);
            assert!(close(chroma, PALETTE_CHROMA, 0.006), "{i}: chroma {chroma}");
            assert!(
                close(l[0], PALETTE_LIGHTNESS[i % 3], 0.006),
                "{i}: L {}",
                l[0]
            );
        }
        assert_eq!(palette_color(5), p[5]);
    }
}
