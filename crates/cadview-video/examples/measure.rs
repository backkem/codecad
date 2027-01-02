//! Encoding speed, size and what happens to dark gradients, for a walk
//! through a lamp-lit room (`tests/common`):
//!
//! ```text
//! cargo run --release -p cadview-video --features asm --example measure -- \
//!     --size 1920x1080 --frames 240 --quality 60,80 --speed 8,10 --workers 1,0 [--out dir]
//! ```
//!
//! Per setting: PSNR of luma against the frames sent, kilobits a second at
//! 30 frames a second, frames a second for each number of workers (colour
//! conversion, encoding and the file, into memory; the frames are made
//! first), and the error that shows as bands and blotches: the
//! difference from the exact picture (before it was rounded to 8 bits)
//! averaged over blocks of 16 pixels, where the picture is darker than 64,
//! in luma steps: root mean square and the 99.9th percentile. With `--out`
//! also the first and the middle frame as PGM pictures, brightened 4 times.

#[path = "../tests/common/mod.rs"]
mod common;

use cadview_video::color::Yuv420;
use cadview_video::{av1, VideoSettings, VideoWriter};
use std::io::Cursor;
use std::time::Instant;

const FPS: f64 = 30.0;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = |name: &str, default: &str| -> String {
        let at = args.iter().position(|a| a == name);
        at.and_then(|i| args.get(i + 1).cloned())
            .unwrap_or_else(|| default.to_string())
    };
    let list = |name: &str, default: &str| -> Vec<u32> {
        text(name, default)
            .split(',')
            .map(|v| v.parse().expect(name))
            .collect()
    };
    let size = text("--size", "1280x720");
    let (w, h) = size.split_once('x').expect("--size WxH");
    let (width, height): (usize, usize) = (w.parse().unwrap(), h.parse().unwrap());
    let frames = list("--frames", "60")[0];
    let out = args.iter().any(|a| a == "--out").then(|| text("--out", ""));

    let shot = common::Shot { width, height };
    let mut exact = Vec::new();
    let mut sent = Vec::new();
    let mut pixels = Vec::new();
    for i in 0..frames {
        let linear = shot.linear(i as f32 / FPS as f32);
        let mut yuv = Yuv420::new(width, height);
        let rgba = common::rgba(&linear);
        yuv.fill(&rgba);
        sent.push(yuv);
        pixels.push(rgba);
        exact.push(
            linear
                .iter()
                .map(|c| {
                    let [r, g, b] = c.map(common::display);
                    16.0 + 219.0 / 255.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b)
                })
                .collect::<Vec<f32>>(),
        );
    }
    let rounded: Vec<Vec<u8>> = sent.iter().map(|f| f.y.clone()).collect();
    let plain = blotch(&exact, &rounded, width);
    println!(
        "{width}x{height}, {frames} frames; rounding to 8 bits alone: dark error {:.3} rms, {:.2} p99.9",
        plain.0, plain.1
    );
    println!("speed quality quantizer | PSNR-Y  dark rms  p99.9 | kbit/s  keys | frames/s by workers (CPU time a frame)");
    for &speed in &list("--speed", "8") {
        for &quality in &list("--quality", "80") {
            let mut s = VideoSettings {
                width: width as u32,
                height: height as u32,
                fps: FPS,
                frames,
                quality,
                speed: speed as u8,
                workers: 1,
            };
            let luma = decoded(&s, &sent);
            let mse = luma
                .iter()
                .zip(&sent)
                .flat_map(|(a, b)| a.iter().zip(&b.y))
                .map(|(a, b)| (*a as f64 - *b as f64).powi(2))
                .sum::<f64>()
                / (frames as usize * width * height) as f64;
            let dark = blotch(&exact, &luma, width);
            print!(
                "{speed:5} {quality:7} {:9} | {:6.2} {:9.3} {:6.2} |",
                av1::quantizer(quality),
                10.0 * (219.0f64.powi(2) / mse).log10(),
                dark.0,
                dark.1,
            );
            for (i, &workers) in list("--workers", "0").iter().enumerate() {
                s.workers = workers as usize;
                let (start, cpu) = (Instant::now(), cpu_seconds());
                let mut video = VideoWriter::new(Cursor::new(Vec::new()), s).unwrap();
                for px in &pixels {
                    video.push(px).unwrap();
                }
                let (_, done) = video.finish().unwrap();
                if i == 0 {
                    let rate = done.bytes as f64 * 8.0 / 1000.0 / done.duration;
                    print!(" {rate:6.0} {:5} |", done.key_frames);
                }
                let secs = start.elapsed().as_secs_f64();
                let cpu = (cpu_seconds() - cpu) * 1000.0 / frames as f64;
                print!(" {workers}: {:.1} ({cpu:.0} ms)", frames as f64 / secs);
            }
            println!();
            if let Some(dir) = &out {
                std::fs::create_dir_all(dir).unwrap();
                for i in [0, frames as usize / 2] {
                    let name = format!("{dir}/{width}-s{speed}-q{quality}-{i}.pgm");
                    pgm(&name, &luma[i], width);
                    pgm(&format!("{dir}/{width}-source-{i}.pgm"), &sent[i].y, width);
                }
            }
        }
    }
}

/// The luma a player gets, from encoders run like `VideoWriter`'s.
fn decoded(s: &VideoSettings, frames: &[Yuv420]) -> Vec<Vec<u8>> {
    let (width, height) = (s.width as usize, s.height as usize);
    let segments = frames.chunks(av1::key_interval(s.fps) as usize);
    let segment = |frames: &[Yuv420]| {
        let mut e = av1::Encoder::new(s, 30_000).unwrap();
        let mut all = Vec::new();
        let mut take = |e: &mut av1::Encoder| {
            while let Some(p) = e.raw_packet().unwrap() {
                let mut y = vec![0; width * height];
                let picture = p.rec.expect("the decoded picture");
                picture.planes[0].copy_to_raw_u8(&mut y, width, 1);
                all.push(y);
            }
        };
        for f in frames {
            e.send(f).unwrap();
            take(&mut e);
        }
        e.flush();
        take(&mut e);
        all
    };
    std::thread::scope(|s| {
        let running: Vec<_> = segments.map(|f| s.spawn(|| segment(f))).collect();
        running
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    })
}

/// Processor time this process has used (Linux; 0 elsewhere). Unlike frames
/// a second it hardly depends on what else the machine does.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields: Vec<&str> = stat.rsplit(')').next().unwrap_or("").split(' ').collect();
    let ticks = |i: usize| {
        fields
            .get(i)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    (ticks(12) + ticks(13)) / 100.0
}

/// Root mean square and 99.9th percentile of the mean error per block of 16
/// pixels where the exact picture is dark.
fn blotch(exact: &[Vec<f32>], got: &[Vec<u8>], width: usize) -> (f64, f64) {
    const B: usize = 16;
    let mut errors = Vec::new();
    for (e, g) in exact.iter().zip(got) {
        let height = e.len() / width;
        for by in 0..height / B {
            for bx in 0..width / B {
                let (mut sum, mut level) = (0.0f64, 0.0f64);
                for y in by * B..(by + 1) * B {
                    for x in bx * B..(bx + 1) * B {
                        let i = y * width + x;
                        sum += g[i] as f64 - e[i] as f64;
                        level += e[i] as f64;
                    }
                }
                let n = (B * B) as f64;
                if level / n < 64.0 {
                    errors.push((sum / n).abs());
                }
            }
        }
    }
    errors.sort_by(f64::total_cmp);
    let rms = (errors.iter().map(|e| e * e).sum::<f64>() / errors.len() as f64).sqrt();
    (rms, errors[errors.len() * 999 / 1000])
}

fn pgm(path: &str, y: &[u8], width: usize) {
    let mut out = format!("P5 {width} {} 255\n", y.len() / width).into_bytes();
    out.extend(y.iter().map(|v| ((*v as i32 - 16) * 4).clamp(0, 255) as u8));
    std::fs::write(path, out).unwrap();
}
