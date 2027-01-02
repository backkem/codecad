//! The encoder: rav1e at constant quality.

use crate::color::Yuv420;
use crate::VideoSettings;
use rav1e::prelude::*;

/// The quality `cad.renderVideo` uses unless told otherwise.
pub const DEFAULT_QUALITY: u32 = 80;

/// rav1e's speed preset unless told otherwise, 0 (slowest) to 10.
pub const DEFAULT_SPEED: u8 = 8;

/// The longest stretch without a key frame, in seconds: what a player has to
/// decode at most to show a frame someone jumped to.
const KEY_SECONDS: f64 = 2.0;

/// Frames from one key frame to the next, at most.
pub fn key_interval(fps: f64) -> u32 {
    (fps * KEY_SECONDS).round().max(1.0) as u32
}

/// rav1e's quantizer (0 to 255, smaller is finer) for a quality from 1 to
/// 100.
pub fn quantizer(quality: u32) -> usize {
    255 - (quality.clamp(1, 100) as usize * 245) / 100
}

/// One packet: the coded data of one shown frame.
pub struct Coded {
    pub data: Vec<u8>,
    /// A player can start here.
    pub key: bool,
}

pub struct Encoder {
    context: Context<u8>,
}

impl Encoder {
    pub fn new(s: &VideoSettings, time_scale: u32) -> Result<Encoder, String> {
        let (width, height) = (s.width as usize, s.height as usize);
        let mut config = EncoderConfig {
            width,
            height,
            time_base: Rational::new(crate::mp4::TICKS as u64, time_scale as u64),
            bit_depth: 8,
            chroma_sampling: ChromaSampling::Cs420,
            // `color::Yuv420`: on the left column, between the rows.
            chroma_sample_position: ChromaSamplePosition::Vertical,
            pixel_range: PixelRange::Limited,
            // `color`: BT.709's primaries and matrix, and the curve the
            // frames have, sRGB's.
            color_description: Some(ColorDescription {
                color_primaries: ColorPrimaries::BT709,
                transfer_characteristics: TransferCharacteristics::SRGB,
                matrix_coefficients: MatrixCoefficients::BT709,
            }),
            level_idx: level(s.width, s.height, s.fps),
            quantizer: quantizer(s.quality),
            tiles: tiles(width, height),
            ..EncoderConfig::with_speed_preset(s.speed)
        };
        config.set_key_frame_interval(
            (s.fps / 2.0).round().max(1.0) as u64,
            key_interval(s.fps) as u64,
        );
        let context = Config::new()
            .with_encoder_config(config)
            .new_context()
            .map_err(|e| format!("video encoder: {e}"))?;
        Ok(Encoder { context })
    }

    pub fn send(&mut self, yuv: &Yuv420) -> Result<(), String> {
        let mut frame = self.context.new_frame();
        let planes = [
            (&yuv.y, yuv.width),
            (&yuv.cb, yuv.width / 2),
            (&yuv.cr, yuv.width / 2),
        ];
        for (plane, (data, stride)) in frame.planes.iter_mut().zip(planes) {
            plane.copy_from_raw_u8(data, stride, 1);
        }
        self.context
            .send_frame(frame)
            .map_err(|e| format!("video encoder: {e}"))
    }

    /// No more frames will come.
    pub fn flush(&mut self) {
        self.context.flush();
    }

    /// The next coded frame, if one is ready; the work happens here.
    pub fn packet(&mut self) -> Result<Option<Coded>, String> {
        Ok(self.raw_packet()?.map(|p| Coded {
            key: p.frame_type == FrameType::KEY,
            data: p.data,
        }))
    }

    /// [`Encoder::packet`] as rav1e gives it, with the decoded picture.
    pub fn raw_packet(&mut self) -> Result<Option<Packet<u8>>, String> {
        loop {
            match self.context.receive_packet() {
                Ok(packet) => return Ok(Some(packet)),
                Err(EncoderStatus::Encoded) => continue,
                Err(EncoderStatus::NeedMoreData | EncoderStatus::LimitReached) => return Ok(None),
                Err(e) => return Err(format!("video encoder: {e}")),
            }
        }
    }
}

/// Tiles are coded side by side, at a small cost in size, and let a player
/// decode on several cores. Their number depends on the picture only, so the
/// file does not depend on the machine.
fn tiles(width: usize, height: usize) -> usize {
    (width * height / (960 * 540)).next_power_of_two().min(16)
}

/// The lowest AV1 level whose picture size and rate limits hold the video
/// (AV1 specification, annex A.3), as `seq_level_idx`. Players look at it to
/// decide whether their hardware can play the file. `None` beyond the
/// highest.
fn level(width: u32, height: u32, fps: f64) -> Option<u8> {
    // seq_level_idx, MaxPicSize, MaxHSize, MaxVSize, MaxDisplayRate
    const LEVELS: [(u8, u64, u32, u32, u64); 12] = [
        (0, 147_456, 2048, 1152, 4_423_680),
        (1, 278_784, 2816, 1584, 8_363_520),
        (4, 665_856, 4352, 2448, 19_975_680),
        (5, 1_065_024, 5504, 3096, 31_950_720),
        (8, 2_359_296, 6144, 3456, 70_778_880),
        (9, 2_359_296, 6144, 3456, 141_557_760),
        (12, 8_912_896, 8192, 4352, 267_386_880),
        (13, 8_912_896, 8192, 4352, 534_773_760),
        (14, 8_912_896, 8192, 4352, 1_069_547_520),
        (16, 35_651_584, 16384, 8704, 1_069_547_520),
        (17, 35_651_584, 16384, 8704, 2_139_095_040),
        (18, 35_651_584, 16384, 8704, 4_278_190_080),
    ];
    let size = width as u64 * height as u64;
    let rate = (size as f64 * fps).ceil() as u64;
    LEVELS
        .iter()
        .find(|(_, max, w, h, r)| size <= *max && width <= *w && height <= *h && rate <= *r)
        .map(|l| l.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        // The specification's own examples: 3.1 is 720p30, 4.0 is 1080p30,
        // 4.1 is 1080p60, 5.0 is 2160p30.
        assert_eq!(level(1280, 720, 30.0), Some(5));
        assert_eq!(level(1920, 1080, 30.0), Some(8));
        assert_eq!(level(1920, 1080, 60.0), Some(9));
        assert_eq!(level(3840, 2160, 30.0), Some(12));
        // Narrow and tall: the height decides.
        assert_eq!(level(64, 1600, 30.0), Some(4));
    }

    #[test]
    fn quality_maps_onto_the_quantizer() {
        assert_eq!(quantizer(100), 10);
        assert!((1..100).all(|q| quantizer(q) >= quantizer(q + 1)));
        assert!(quantizer(1) <= 255);
    }
}
