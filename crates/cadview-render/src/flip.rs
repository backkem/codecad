//! ꟻLIP: how different two images look when a person flips between them
//! (Andersson et al., "ꟻLIP: A Difference Evaluator for Alternating
//! Images", HPG 2020), the version for low dynamic range sRGB images.
//!
//! Both images are filtered with the eye's contrast sensitivity at a viewing
//! distance, compared in a perceptually uniform space, and the colour
//! difference is raised where edges or points appear in one image and not in
//! the other. The result is 0 (the same) to 1 per pixel; the mean over the
//! image is the usual score. Written from the paper, no code taken over.

/// Pixels per degree of the reference viewing setup: a 0.7 m wide screen of
/// 3840 pixels seen from 0.7 m.
pub const DEFAULT_PPD: f64 = 67.020_643_276_582_25;

/// What [`compare`] found.
#[derive(Debug, Clone)]
pub struct Comparison {
    pub width: u32,
    pub height: u32,
    /// ꟻLIP per pixel, row-major, 0 to 1.
    pub map: Vec<f32>,
    /// Mean of `map`.
    pub mean_flip: f64,
    /// Root mean square of the RGB differences, in 8-bit levels.
    pub rms: f64,
}

type Rgb = [f64; 3];

/// Linear sRGB to CIE XYZ (D65), and its inverse.
const TO_XYZ: [Rgb; 3] = [
    [
        10135552.0 / 24577794.0,
        8788810.0 / 24577794.0,
        4435075.0 / 24577794.0,
    ],
    [
        2613072.0 / 12288897.0,
        8788810.0 / 12288897.0,
        887015.0 / 12288897.0,
    ],
    [
        1425312.0 / 73733382.0,
        8788810.0 / 73733382.0,
        70074185.0 / 73733382.0,
    ],
];
const TO_RGB: [Rgb; 3] = [
    [3.241003275, -1.537398934, -0.498615861],
    [-0.969224334, 1.875930071, 0.041554224],
    [0.055639423, -0.204011202, 1.057148933],
];

fn mul(m: &[Rgb; 3], c: Rgb) -> Rgb {
    std::array::from_fn(|r| m[r][0] * c[0] + m[r][1] * c[1] + m[r][2] * c[2])
}

/// XYZ of white.
fn white() -> Rgb {
    mul(&TO_XYZ, [1.0; 3])
}

/// Linear RGB to YCxCz, an opponent space linear in light.
fn ycxcz(c: Rgb) -> Rgb {
    let (x, w) = (mul(&TO_XYZ, c), white());
    let [x, y, z] = std::array::from_fn(|k| x[k] / w[k]);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn from_ycxcz(c: Rgb) -> Rgb {
    let w = white();
    let y = (c[0] + 16.0) / 116.0;
    mul(
        &TO_RGB,
        [
            (c[1] / 500.0 + y) * w[0],
            y * w[1],
            (y - c[2] / 200.0) * w[2],
        ],
    )
}

/// Linear RGB to L*a*b*, with the chroma scaled by lightness (the Hunt
/// effect: colours look stronger when they are brighter).
fn hunt_lab(c: Rgb) -> Rgb {
    let (x, w) = (mul(&TO_XYZ, c), white());
    let d: f64 = 6.0 / 29.0;
    let [x, y, z] = std::array::from_fn(|k| {
        let t = x[k] / w[k];
        if t > d * d * d {
            t.cbrt()
        } else {
            t / (3.0 * d * d) + 4.0 / 29.0
        }
    });
    let l = 116.0 * y - 16.0;
    [l, 0.01 * l * 500.0 * (x - y), 0.01 * l * 200.0 * (y - z)]
}

/// The HyAB distance: lightness and chroma differences added.
fn hyab(a: Rgb, b: Rgb) -> f64 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).hypot(a[2] - b[2])
}

/// One channel of an image.
struct Plane {
    w: usize,
    h: usize,
    v: Vec<f64>,
}

impl Plane {
    /// Filtered with `kx` along rows and `ky` along columns (both of odd
    /// length, centred), the image's border repeated outward.
    fn filtered(&self, kx: &[f64], ky: &[f64]) -> Plane {
        let (w, h) = (self.w, self.h);
        let pass = |src: &[f64], k: &[f64], step: usize, n: usize, at: &dyn Fn(usize) -> usize| {
            let r = (k.len() / 2) as isize;
            (0..src.len())
                .map(|i| {
                    let c = at(i) as isize;
                    let start = i as isize - c * step as isize;
                    k.iter()
                        .enumerate()
                        .map(|(j, kv)| {
                            let p = (c + j as isize - r).clamp(0, n as isize - 1);
                            kv * src[(start + p * step as isize) as usize]
                        })
                        .sum()
                })
                .collect::<Vec<f64>>()
        };
        let rows = pass(&self.v, kx, 1, w, &|i| i % w);
        Plane {
            w,
            h,
            v: pass(&rows, ky, w, h, &|i| i / w),
        }
    }
}

/// A sum of separable Gaussians `a sqrt(pi / b) exp(-pi^2 x^2 / b)` (x in
/// degrees), the contrast sensitivity of one channel.
type Csf = [(f64, f64); 2];
const CSF: [Csf; 3] = [
    [(1.0, 0.0047), (0.0, 1e-5)],
    [(1.0, 0.0053), (0.0, 1e-5)],
    [(34.1, 0.04), (13.5, 0.025)],
];

/// `plane` through the contrast sensitivity `csf`, its weights summing to 1.
fn csf_filter(plane: &Plane, csf: &Csf, ppd: f64) -> Plane {
    use std::f64::consts::PI;
    let widest = 0.04;
    let r = (3.0 * (widest / (2.0 * PI * PI)).sqrt() * ppd).ceil() as i64;
    let mut out = vec![0.0; plane.v.len()];
    let mut total = 0.0;
    for &(a, b) in csf.iter().filter(|(a, _)| *a > 0.0) {
        let k: Vec<f64> = (-r..=r)
            .map(|i| (-(PI * i as f64 / ppd).powi(2) / b).exp())
            .collect();
        let amp = a * (PI / b).sqrt();
        total += amp * k.iter().sum::<f64>().powi(2);
        for (o, v) in out.iter_mut().zip(plane.filtered(&k, &k).v) {
            *o += amp * v;
        }
    }
    out.iter_mut().for_each(|o| *o /= total);
    Plane { v: out, ..*plane }
}

/// Strength of edges and of points at each pixel of a lightness image.
fn features(y: &Plane, ppd: f64) -> (Vec<f64>, Vec<f64>) {
    // Half the width (in degrees) of the features the eye responds to most.
    let sd = 0.5 * 0.082 * ppd;
    let r = (3.0 * sd).ceil() as i64;
    let at = |f: &dyn Fn(f64) -> f64| (-r..=r).map(|i| f(i as f64)).collect::<Vec<f64>>();
    let gauss = |x: f64| (-x * x / (2.0 * sd * sd)).exp();
    // The weights above and below zero each sum to 1 in size.
    let balanced = |mut k: Vec<f64>| {
        let pos: f64 = k.iter().filter(|v| **v > 0.0).sum();
        let neg: f64 = -k.iter().filter(|v| **v < 0.0).sum::<f64>();
        for v in &mut k {
            *v /= if *v > 0.0 { pos } else { neg };
        }
        k
    };
    let mut g = at(&gauss);
    let sum: f64 = g.iter().sum();
    g.iter_mut().for_each(|v| *v /= sum);
    let edge = balanced(at(&|x| -x * gauss(x)));
    let point = balanced(at(&|x| (x * x / (sd * sd) - 1.0) * gauss(x)));
    let strength = |k: &[f64]| {
        let (dx, dy) = (y.filtered(k, &g), y.filtered(&g, k));
        dx.v.iter().zip(dy.v).map(|(a, b)| a.hypot(b)).collect()
    };
    (strength(&edge), strength(&point))
}

/// What [`compare`] needs of one image.
struct Seen {
    lab: Vec<Rgb>,
    edges: Vec<f64>,
    points: Vec<f64>,
}

fn seen(rgba: &[u8], w: usize, h: usize, ppd: f64) -> Seen {
    let lin: [f64; 256] = std::array::from_fn(|i| cadview_core::scene3d::srgb_to_linear(i as u8));
    let opp: Vec<Rgb> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| ycxcz([lin[p[0] as usize], lin[p[1] as usize], lin[p[2] as usize]]))
        .collect();
    let plane = |f: &dyn Fn(&Rgb) -> f64| Plane {
        w,
        h,
        v: opp.iter().map(f).collect(),
    };
    let ch: [Plane; 3] = std::array::from_fn(|k| csf_filter(&plane(&|c| c[k]), &CSF[k], ppd));
    let lab = (0..w * h)
        .map(|i| {
            let c = from_ycxcz([ch[0].v[i], ch[1].v[i], ch[2].v[i]]);
            hunt_lab(c.map(|v| v.clamp(0.0, 1.0)))
        })
        .collect();
    let (edges, points) = features(&plane(&|c| (c[0] + 16.0) / 116.0), ppd);
    Seen { lab, edges, points }
}

/// Compare two RGBA8 sRGB images of the same size (alpha is ignored) as
/// seen at `ppd` pixels per degree ([`DEFAULT_PPD`]).
pub fn compare(
    a: &[u8],
    b: &[u8],
    width: u32,
    height: u32,
    ppd: f64,
) -> Result<Comparison, String> {
    let (w, h) = (width as usize, height as usize);
    if w * h == 0 || a.len() != w * h * 4 || b.len() != a.len() {
        return Err(format!(
            "images of {} and {} bytes, {width}x{height} RGBA8 expected",
            a.len(),
            b.len()
        ));
    }
    if !(ppd.is_finite() && ppd > 0.0) {
        return Err(format!("pixels per degree must be > 0, got {ppd}"));
    }
    let (sa, sb) = std::thread::scope(|s| {
        // wasm32 has no threads; this module is only called natively.
        let t = s.spawn(|| seen(a, w, h, ppd));
        let sb = seen(b, w, h, ppd);
        (t.join().expect("no panic in seen"), sb)
    });
    // Compress the largest differences: up to `PC` of the greatest possible
    // one maps to [0, PT], the rest to what is left.
    const QC: f64 = 0.7;
    const PC: f64 = 0.4;
    const PT: f64 = 0.95;
    let max = hyab(hunt_lab([0.0, 1.0, 0.0]), hunt_lab([0.0, 0.0, 1.0])).powf(QC);
    let map: Vec<f32> = (0..w * h)
        .map(|i| {
            let d = hyab(sa.lab[i], sb.lab[i]).powf(QC);
            let color = if d < PC * max {
                PT / (PC * max) * d
            } else {
                PT + (d - PC * max) / (max - PC * max) * (1.0 - PT)
            };
            let feature = (sa.edges[i] - sb.edges[i])
                .abs()
                .max((sa.points[i] - sb.points[i]).abs());
            let feature = (feature * std::f64::consts::FRAC_1_SQRT_2).sqrt().min(1.0);
            color.powf(1.0 - feature) as f32
        })
        .collect();
    let mean_flip = map.iter().map(|v| *v as f64).sum::<f64>() / map.len() as f64;
    let sq: f64 = (a.as_chunks::<4>().0.iter())
        .zip(b.as_chunks::<4>().0)
        .flat_map(|(p, q)| (0..3).map(|k| (p[k] as f64 - q[k] as f64).powi(2)))
        .sum();
    Ok(Comparison {
        width,
        height,
        map,
        mean_flip,
        rms: (sq / (3 * w * h) as f64).sqrt(),
    })
}

/// The map as RGBA8: black (the same) through red and yellow to white.
pub fn map_rgba(map: &[f32]) -> Vec<u8> {
    map.iter()
        .flat_map(|&v| {
            let c = |k: f32| ((v * 3.0 - k).clamp(0.0, 1.0) * 255.0).round() as u8;
            [c(0.0), c(1.0), c(2.0), 255]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(c: [u8; 3], n: usize) -> Vec<u8> {
        [c[0], c[1], c[2], 255].repeat(n)
    }

    /// A deterministic busy image.
    fn busy(w: usize, h: usize, seed: u32) -> Vec<u8> {
        (0..w * h * 4)
            .map(|i| (cadview_core::scene3d::pcg_hash(i as u32 ^ seed) >> 24) as u8)
            .collect()
    }

    #[test]
    fn identical_is_zero_and_order_does_not_matter() {
        let (w, h) = (40, 30);
        let (a, b) = (busy(w, h, 1), busy(w, h, 2));
        let same = compare(&a, &a, 40, 30, DEFAULT_PPD).unwrap();
        assert_eq!((same.mean_flip, same.rms), (0.0, 0.0));
        let ab = compare(&a, &b, 40, 30, DEFAULT_PPD).unwrap();
        let ba = compare(&b, &a, 40, 30, DEFAULT_PPD).unwrap();
        assert!(ab.mean_flip > 0.1);
        assert!(ab.map.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!((ab.mean_flip - ba.mean_flip).abs() < 1e-12 && ab.rms == ba.rms);
        assert!(compare(&a, &b, 41, 30, DEFAULT_PPD).is_err());
    }

    /// Flat images have no edges, so the score is the colour part alone.
    /// Black to white is 100 in lightness and nothing else; with green to
    /// blue as the greatest difference (L*a*b* of sRGB green 87.73, -86.18,
    /// 83.18 and blue 32.30, 79.19, -107.86, each chroma times L / 100) the
    /// definition gives 0.967, by hand. Green to blue is 1.
    #[test]
    fn flat_images_follow_the_definition() {
        let n = 32 * 32;
        let score = |a, b| {
            compare(&flat(a, n), &flat(b, n), 32, 32, DEFAULT_PPD)
                .unwrap()
                .mean_flip
        };
        let bw = score([0; 3], [255; 3]);
        assert!((bw - 0.967).abs() < 1e-3, "{bw}");
        let gb = score([0, 255, 0], [0, 0, 255]);
        assert!((gb - 1.0).abs() < 1e-3, "{gb}");
        // One 8-bit level of grey: small, and growing with the difference.
        let steps: Vec<f64> = [1u8, 2, 4, 8, 16]
            .iter()
            .map(|d| score([128; 3], [128 + d; 3]))
            .collect();
        assert!(steps[0] > 0.0 && steps[0] < 0.05, "{steps:?}");
        assert!(steps.windows(2).all(|s| s[1] > s[0]), "{steps:?}");
        let r = compare(&flat([10; 3], n), &flat([13; 3], n), 32, 32, DEFAULT_PPD).unwrap();
        assert!((r.rms - 3.0).abs() < 1e-12);
    }

    /// The eye's filter: a one-pixel checkerboard against its mean in linear
    /// light is nearly invisible from far away and plain from close by.
    #[test]
    fn distance_hides_fine_detail() {
        let w = 64usize;
        let check: Vec<u8> = (0..w * w)
            .flat_map(|i| {
                let v = if (i % w + i / w).is_multiple_of(2) {
                    255
                } else {
                    0
                };
                [v, v, v, 255]
            })
            .collect();
        let mean = cadview_core::scene3d::encode_srgb(0.5);
        let grey = flat([mean; 3], w * w);
        let centre = |ppd| {
            let c = compare(&check, &grey, 64, 64, ppd).unwrap();
            c.map[32 * 64 + 32]
        };
        let (near, far) = (centre(5.0), centre(DEFAULT_PPD));
        assert!(near > 0.5 && far < 0.1, "near {near}, far {far}");
    }

    /// A thin line that appears in one image counts for more than the same
    /// filtered colour difference without an edge.
    #[test]
    fn a_line_raises_the_difference_around_it() {
        let w = 64usize;
        let line: Vec<u8> = (0..w * w)
            .flat_map(|i| {
                let v = if i % w == 32 { 0 } else { 200 };
                [v, v, v, 255]
            })
            .collect();
        let c = compare(&line, &flat([200; 3], w * w), 64, 64, DEFAULT_PPD).unwrap();
        let row = &c.map[32 * 64..33 * 64];
        assert!(row[32] > 0.3, "{}", row[32]);
        assert!(row[2] < 1e-3 && row[61] < 1e-3, "{} {}", row[2], row[61]);
    }
}
