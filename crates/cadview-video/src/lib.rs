//! cadview-video: a sequence of rendered frames as an AV1 video in an MP4
//! file.
//!
//! [`VideoWriter`] takes sRGB RGBA8 frames one at a time and writes as it
//! goes: [`color`] turns each into BT.709 4:2:0, rav1e encodes it (several
//! stretches of the video at once), and [`mp4`] puts the packets into a
//! file whose index comes first, so a player can start before it has the
//! whole file. Nothing here knows what a frame shows, and nothing depends on
//! a GPU or on the document.
//!
//! The same frames and settings give the same bytes on every run and with
//! any number of threads: tiles and segments depend on the size and the frame
//! rate only, and the file holds no dates.

pub mod av1;
pub mod color;
pub mod mp4;
mod segments;

use std::io::{Seek, Write};

pub use av1::{quantizer, DEFAULT_QUALITY, DEFAULT_SPEED};
pub use segments::Watch;

/// The frame rates a video may have, frames per second.
pub const FPS_RANGE: (f64, f64) = (1.0, 120.0);

/// The smallest edge of a video in pixels (the encoder's own limit).
pub const MIN_EDGE: u32 = 16;

/// What to write.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoSettings {
    /// Pixels; both even ([`VideoSettings::check`]).
    pub width: u32,
    pub height: u32,
    /// Frames per second, a multiple of 0.001.
    pub fps: f64,
    /// How many frames will come. The file's index is sized for them.
    pub frames: u32,
    /// Constant quality from 1 (small file) to 100 (finest). There is no
    /// bit rate to set: a still, dark shot takes few bits, a busy one more.
    pub quality: u32,
    /// The encoder's speed preset, 0 (slowest, smallest file) to 10.
    pub speed: u8,
    /// Encoders that run side by side; 0 for as many as the machine has
    /// cores and 3 GB of memory hold. The file is the same with any number.
    pub workers: usize,
}

impl VideoSettings {
    /// What is wrong with these settings, if anything.
    pub fn check(&self) -> Result<(), String> {
        let (w, h) = (self.width, self.height);
        if w % 2 != 0 || h % 2 != 0 {
            return Err(format!(
                "a video's width and height must be even (colour is stored at half size), got {w}x{h}"
            ));
        }
        if w < MIN_EDGE || h < MIN_EDGE || w > 8192 || h > 8192 {
            return Err(format!(
                "a video is {MIN_EDGE} to 8192 pixels along each edge, got {w}x{h}"
            ));
        }
        self.time_scale()?;
        if self.frames == 0 {
            return Err("a video needs at least one frame".into());
        }
        if !(1..=100).contains(&self.quality) {
            return Err(format!("video quality is 1 to 100, got {}", self.quality));
        }
        Ok(())
    }

    /// Ticks per second of the file's clock; a frame lasts [`mp4::TICKS`].
    fn time_scale(&self) -> Result<u32, String> {
        let (lo, hi) = FPS_RANGE;
        let scale = (self.fps * mp4::TICKS as f64).round();
        if !(self.fps >= lo && self.fps <= hi)
            || (scale / mp4::TICKS as f64 - self.fps).abs() > 1e-9
        {
            return Err(format!(
                "fps is {lo} to {hi} with at most three decimals, got {}",
                self.fps
            ));
        }
        Ok(scale as u32)
    }
}

/// What was written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoSummary {
    /// Size of the file.
    pub bytes: u64,
    pub frames: u32,
    /// Frames a player can start from.
    pub key_frames: u32,
    /// Seconds.
    pub duration: f64,
}

/// Encodes frames and writes the file.
pub struct VideoWriter<W: Write + Seek> {
    settings: VideoSettings,
    encoder: segments::Segments,
    mux: mp4::Muxer<W>,
    sent: u32,
}

impl<W: Write + Seek> VideoWriter<W> {
    /// Start a video in `out`, which must be empty.
    pub fn new(out: W, settings: VideoSettings) -> Result<Self, String> {
        Self::watched(out, settings, Watch::default())
    }

    /// [`VideoWriter::new`], followed through `watch`.
    pub fn watched(out: W, settings: VideoSettings, watch: Watch) -> Result<Self, String> {
        settings.check()?;
        let encoder = segments::Segments::new(settings, settings.time_scale()?, watch);
        let track = mp4::Track {
            width: settings.width as u16,
            height: settings.height as u16,
            time_scale: settings.time_scale()?,
            frames: settings.frames,
        };
        Ok(VideoWriter {
            settings,
            encoder,
            mux: mp4::Muxer::new(out, track).map_err(|e| format!("write video: {e}"))?,
            sent: 0,
        })
    }

    /// The next frame: sRGB RGBA8, row by row from the top left. Alpha is
    /// not looked at.
    pub fn push(&mut self, rgba: &[u8]) -> Result<(), String> {
        let (w, h) = (self.settings.width as usize, self.settings.height as usize);
        if rgba.len() != w * h * 4 {
            return Err(format!("a {w}x{h} frame has {} bytes", w * h * 4));
        }
        if self.sent == self.settings.frames {
            return Err(format!("more than {} frames", self.settings.frames));
        }
        let mut frame = color::Yuv420::new(w, h);
        frame.fill(rgba);
        let ready = self.encoder.send(frame)?;
        self.sent += 1;
        self.store(ready)
    }

    /// The rest of the video and its index. Every frame announced in the
    /// settings must have come.
    pub fn finish(mut self) -> Result<(W, VideoSummary), String> {
        if self.sent != self.settings.frames {
            return Err(format!(
                "{} of {} frames came",
                self.sent, self.settings.frames
            ));
        }
        let rest = self.encoder.finish()?;
        self.store(rest)?;
        let (out, bytes, key_frames) = self.mux.finish()?;
        Ok((
            out,
            VideoSummary {
                bytes,
                frames: self.sent,
                key_frames,
                duration: self.sent as f64 / self.settings.fps,
            },
        ))
    }

    fn store(&mut self, packets: Vec<av1::Coded>) -> Result<(), String> {
        packets
            .iter()
            .try_for_each(|p| self.mux.sample(&p.data, p.key))
    }
}
