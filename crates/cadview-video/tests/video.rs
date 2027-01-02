//! Whole videos: the same input gives the same file, whatever the number of
//! workers, and the decoded pictures are the frames that went in.

mod common;

use cadview_video::color::Yuv420;
use cadview_video::{av1, VideoSettings, VideoWriter, DEFAULT_QUALITY, DEFAULT_SPEED};
use std::io::Cursor;

const W: usize = 320;
const H: usize = 180;

fn settings(frames: u32) -> VideoSettings {
    VideoSettings {
        width: W as u32,
        height: H as u32,
        fps: 12.0,
        frames,
        quality: DEFAULT_QUALITY,
        speed: DEFAULT_SPEED,
        workers: 0,
    }
}

fn walk(frames: u32) -> Vec<Vec<u8>> {
    let shot = common::Shot {
        width: W,
        height: H,
    };
    (0..frames)
        .map(|i| common::rgba(&shot.linear(i as f32 / 12.0)))
        .collect()
}

fn write(frames: &[Vec<u8>], s: VideoSettings) -> Vec<u8> {
    let mut v = VideoWriter::new(Cursor::new(Vec::new()), s).unwrap();
    for f in frames {
        v.push(f).unwrap();
    }
    let (out, done) = v.finish().unwrap();
    let file = out.into_inner();
    assert_eq!(done.bytes, file.len() as u64);
    assert_eq!(done.frames, frames.len() as u32);
    assert_eq!(done.duration, frames.len() as f64 / 12.0);
    // A player can start at least every two seconds.
    assert!(done.key_frames >= (frames.len() as u32).div_ceil(24));
    file
}

#[test]
fn equal_input_gives_equal_files_with_any_number_of_workers() {
    // Two whole segments of 24 frames and one of 7.
    let frames = walk(55);
    let one = write(
        &frames,
        VideoSettings {
            workers: 1,
            ..settings(55)
        },
    );
    for workers in [2, 5, 0] {
        let again = write(
            &frames,
            VideoSettings {
                workers,
                ..settings(55)
            },
        );
        assert!(one == again, "{workers} workers gave another file");
    }
}

#[test]
fn the_decoded_pictures_are_the_frames() {
    let s = settings(10);
    let mut e = av1::Encoder::new(&s, 12_000).unwrap();
    let sent: Vec<Yuv420> = walk(10)
        .iter()
        .map(|px| {
            let mut f = Yuv420::new(W, H);
            f.fill(px);
            f
        })
        .collect();
    for f in &sent {
        e.send(f).unwrap();
    }
    e.flush();
    let mut n = 0;
    while let Some(p) = e.raw_packet().unwrap() {
        let picture = p.rec.expect("the decoded picture");
        let want = &sent[p.input_frameno as usize];
        for (plane, want, w) in [(0, &want.y, W), (1, &want.cb, W / 2), (2, &want.cr, W / 2)] {
            let mut got = vec![0; want.len()];
            picture.planes[plane].copy_to_raw_u8(&mut got, w, 1);
            let worst = got
                .iter()
                .zip(want)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            let mean = got
                .iter()
                .zip(want)
                .map(|(a, b)| a.abs_diff(*b) as f64)
                .sum::<f64>()
                / got.len() as f64;
            println!("frame {n} plane {plane}: mean error {mean:.2}, worst {worst}");
            assert!(mean < 1.0, "frame {n} plane {plane}: mean error {mean}");
        }
        n += 1;
    }
    assert_eq!(n, 10);
}

#[test]
fn bad_settings_and_frames_are_refused() {
    let new = |s| VideoWriter::new(Cursor::new(Vec::new()), s).err();
    let ok = settings(2);
    for (s, want) in [
        (VideoSettings { width: 321, ..ok }, "even"),
        (VideoSettings { height: 8, ..ok }, "16 to 8192"),
        (
            VideoSettings {
                fps: f64::NAN,
                ..ok
            },
            "fps",
        ),
        (
            VideoSettings {
                fps: 29.97003,
                ..ok
            },
            "three decimals",
        ),
        (VideoSettings { frames: 0, ..ok }, "one frame"),
        (VideoSettings { quality: 0, ..ok }, "quality"),
    ] {
        let e = new(s).expect("an error");
        assert!(e.contains(want), "{e}");
    }
    let mut v = VideoWriter::new(Cursor::new(Vec::new()), ok).unwrap();
    assert!(v.push(&[0; 12]).unwrap_err().contains("bytes"));
    v.push(&vec![0; W * H * 4]).unwrap();
    assert!(v.finish().err().unwrap().starts_with("1 of 2 frames"));
}

/// Dropping a video half way stops its encoders instead of finishing them.
#[test]
fn an_abandoned_video_ends() {
    let frames = walk(30);
    let mut v = VideoWriter::new(Cursor::new(Vec::new()), settings(1000)).unwrap();
    for f in &frames {
        v.push(f).unwrap();
    }
    drop(v);
}
