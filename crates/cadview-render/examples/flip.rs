//! How different two renders look: mean ꟻLIP and the root mean square
//! difference in 8-bit levels (`cadview_render::flip`).
//!
//! ```text
//! cargo run -p cadview-render --release --example flip -- reference.png test.png [sheet.png]
//! ```
//!
//! Also prints the largest 32 x 32 tile mean and where it is, since a mean
//! over the image hides local faults. With a third path it writes the
//! reference, the test and the ꟻLIP map side by side.

use std::process::ExitCode;

use cadview_render::flip::{compare, map_rgba, DEFAULT_PPD};

fn run(args: &[String]) -> Result<(), String> {
    if !(2..=3).contains(&args.len()) {
        return Err("usage: flip <reference.png> <test.png> [sheet.png]".into());
    }
    let load = |p: &String| {
        let bytes = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
        cadview_render::decode_png(&bytes).map_err(|e| format!("{p}: {e}"))
    };
    let (a, w, h) = load(&args[0])?;
    let (b, bw, bh) = load(&args[1])?;
    if (w, h) != (bw, bh) {
        return Err(format!("size mismatch: {w}x{h} and {bw}x{bh}"));
    }
    let c = compare(&a, &b, w, h, DEFAULT_PPD)?;
    const TILE: u32 = 32;
    let mut worst = (0.0f64, 0, 0);
    for ty in 0..h.div_ceil(TILE) {
        for tx in 0..w.div_ceil(TILE) {
            let (mut sum, mut n) = (0.0, 0);
            for y in ty * TILE..((ty + 1) * TILE).min(h) {
                for x in tx * TILE..((tx + 1) * TILE).min(w) {
                    sum += c.map[(y * w + x) as usize] as f64;
                    n += 1;
                }
            }
            let mean = sum / n.max(1) as f64;
            if mean > worst.0 {
                worst = (mean, tx * TILE, ty * TILE);
            }
        }
    }
    println!(
        "{}: FLIP {:.4}  RMS {:.2}  worst tile {:.3} at {},{}",
        args[1], c.mean_flip, c.rms, worst.0, worst.1, worst.2
    );
    if let Some(path) = args.get(2) {
        let map = map_rgba(&c.map);
        let row = 4 * w as usize;
        let mut sheet = Vec::with_capacity(3 * a.len());
        for y in 0..h as usize {
            for img in [&a, &b, &map] {
                sheet.extend_from_slice(&img[y * row..(y + 1) * row]);
            }
        }
        let png = cadview_render::encode_png(&sheet, 3 * w, h)?;
        std::fs::write(path, png).map_err(|e| format!("{path}: {e}"))?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
