//! sRGB RGBA8 to 8-bit BT.709 Y'CbCr 4:2:0, limited range.
//!
//! The matrix is BT.709's (Kr 0.2126, Kb 0.0722) on the gamma-encoded
//! values as they are: the frames' curve stays sRGB's, and the file says so
//! (primaries 1, transfer 13, matrix 1), so a player that manages colour
//! shows the pixels the renderer made. Luma runs from 16 to 235, chroma
//! from 16 to 240 about 128.
//!
//! A chroma sample sits on the left column of its 2 x 2 pixels, halfway
//! between the rows (what players assume, and what the stream says): across,
//! the weights are 1 2 1 about that column, down they are 1 1.
//!
//! All of it in integers, so every machine computes the same bytes.

const SHIFT: u32 = 20;
const ONE: f64 = (1u32 << SHIFT) as f64;

const KR: f64 = 0.2126;
const KB: f64 = 0.0722;
const LUMA: f64 = 219.0 / 255.0;
const CHROMA: f64 = 224.0 / 255.0;

const fn fixed(v: f64) -> i32 {
    let scaled = v * ONE;
    (if scaled < 0.0 {
        scaled - 0.5
    } else {
        scaled + 0.5
    }) as i32
}

// Green takes what the others leave, so the weights add up exactly: white is
// 235, and a grey pixel has no colour.
const Y_R: i32 = fixed(KR * LUMA);
const Y_B: i32 = fixed(KB * LUMA);
const Y_G: i32 = fixed(LUMA) - Y_R - Y_B;
const CB_B: i32 = fixed(0.5 * CHROMA);
const CB_R: i32 = fixed(-0.5 * CHROMA * KR / (1.0 - KB));
const CB_G: i32 = -CB_B - CB_R;
const CR_R: i32 = fixed(0.5 * CHROMA);
const CR_B: i32 = fixed(-0.5 * CHROMA * KB / (1.0 - KR));
const CR_G: i32 = -CR_R - CR_B;

/// A frame as the encoder takes it: three planes, rows without padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Yuv420 {
    pub width: usize,
    pub height: usize,
    /// `width x height`.
    pub y: Vec<u8>,
    /// `width / 2 x height / 2` each.
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
}

impl Yuv420 {
    /// A black frame. Both sizes are even.
    pub fn new(width: usize, height: usize) -> Yuv420 {
        let chroma = (width / 2) * (height / 2);
        Yuv420 {
            width,
            height,
            y: vec![16; width * height],
            cb: vec![128; chroma],
            cr: vec![128; chroma],
        }
    }

    /// Convert `rgba` (`width x height` pixels) into this frame.
    pub fn fill(&mut self, rgba: &[u8]) {
        let (w, half) = (self.width, self.width / 2);
        let rows = rgba.chunks_exact(2 * w * 4);
        let luma = self.y.chunks_exact_mut(2 * w);
        let cb = self.cb.chunks_exact_mut(half);
        let cr = self.cr.chunks_exact_mut(half);
        for (((rows, luma), cb), cr) in rows.zip(luma).zip(cb).zip(cr) {
            for (px, y) in rows.as_chunks::<4>().0.iter().zip(luma) {
                let sum = Y_R * px[0] as i32 + Y_G * px[1] as i32 + Y_B * px[2] as i32;
                *y = (16 + ((sum + (1 << (SHIFT - 1))) >> SHIFT)) as u8;
            }
            let (top, bottom) = rows.split_at(w * 4);
            // The two rows added, per channel.
            let column = |x: usize| -> [i32; 3] {
                std::array::from_fn(|k| top[x * 4 + k] as i32 + bottom[x * 4 + k] as i32)
            };
            let mut left = column(0);
            for (i, (cb, cr)) in cb.iter_mut().zip(cr).enumerate() {
                let (mid, right) = (column(2 * i), column(2 * i + 1));
                let rgb: [i32; 3] = std::array::from_fn(|k| left[k] + 2 * mid[k] + right[k]);
                left = right;
                // Eight pixels' worth of weights.
                let round = 1 << (SHIFT + 2);
                let of = |r: i32, g: i32, b: i32| {
                    (128 + ((r * rgb[0] + g * rgb[1] + b * rgb[2] + round) >> (SHIFT + 3))) as u8
                };
                *cb = of(CB_R, CB_G, CB_B);
                *cr = of(CR_R, CR_G, CR_B);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(rgb: [u8; 3]) -> (u8, u8, u8) {
        let px = [rgb[0], rgb[1], rgb[2], 255];
        let mut f = Yuv420::new(4, 4);
        f.fill(&px.repeat(16));
        let same = |v: &[u8]| v.iter().all(|x| *x == v[0]);
        assert!(same(&f.y) && same(&f.cb) && same(&f.cr), "{f:?}");
        (f.y[0], f.cb[0], f.cr[0])
    }

    #[test]
    fn known_colours() {
        // ITU-R BT.709, 8 bits: the 100 % colour bars.
        assert_eq!(flat([255, 255, 255]), (235, 128, 128));
        assert_eq!(flat([0, 0, 0]), (16, 128, 128));
        assert_eq!(flat([255, 255, 0]), (219, 16, 138));
        assert_eq!(flat([0, 255, 255]), (188, 154, 16));
        assert_eq!(flat([0, 255, 0]), (173, 42, 26));
        assert_eq!(flat([255, 0, 255]), (78, 214, 230));
        assert_eq!(flat([255, 0, 0]), (63, 102, 240));
        assert_eq!(flat([0, 0, 255]), (32, 240, 118));
    }

    #[test]
    fn greys_have_no_colour_and_follow_the_formula() {
        for v in 0..=255u8 {
            let (y, cb, cr) = flat([v; 3]);
            assert_eq!((cb, cr), (128, 128), "{v}");
            let want = 16.0 + 219.0 * v as f64 / 255.0;
            assert!((y as f64 - want).abs() <= 0.5 + 1e-4, "{v}: {y} {want}");
        }
    }

    #[test]
    fn chroma_sits_on_the_left_column() {
        // Red to the left of pixel column 4, blue from it on. A sample on
        // column 2 sees columns 1 to 3 (red), one on column 4 sees one red
        // and three blue.
        let (w, h) = (8, 2);
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                if i % w < 4 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            })
            .collect();
        let mut f = Yuv420::new(w, h);
        f.fill(&px);
        assert_eq!(f.cb[0..2], [102, 102]);
        assert_eq!(f.cb[3], 240);
        let mixed = 102.0 * 0.25 + 240.0 * 0.75;
        assert!((f.cb[2] as f64 - mixed).abs() <= 1.0, "{}", f.cb[2]);
    }
}
