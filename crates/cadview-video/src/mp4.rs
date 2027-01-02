//! An MP4 file with one AV1 track: the boxes of ISO/IEC 14496-12 a player
//! needs, and the AV1 ones of "AV1 Codec ISO Media File Format Binding" 1.2.
//!
//! Layout: `ftyp`, `moov`, `free`, `mdat`. The index (`moov`) comes before
//! the frames, so playback can start while the rest is still loading. Its
//! size is known before the first frame, but for the list of key frames:
//! room for the longest list is kept, and `free` fills what is not used. So
//! the frames go straight to their place and nothing is held in memory.
//!
//! Every frame lasts [`TICKS`] of the track's clock, frames are stored in
//! the order they are shown, and all of them form one chunk. Dates are 0,
//! so equal frames give equal files.

use std::io::{self, Seek, SeekFrom, Write};

/// How long a frame lasts on the file's clock, which runs at 1000 ticks a
/// frame: 29.97 frames a second are exact at 29 970 ticks a second.
pub const TICKS: u32 = 1000;

/// What the index says about the video besides the frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Track {
    pub width: u16,
    pub height: u16,
    /// Clock ticks per second.
    pub time_scale: u32,
    /// How many frames will come.
    pub frames: u32,
}

/// Writes the file as the frames come.
pub struct Muxer<W: Write + Seek> {
    out: W,
    track: Track,
    /// Where the index starts, and where the frames start.
    index_at: u64,
    data_at: u64,
    /// Bytes per frame.
    sizes: Vec<u32>,
    /// Frames a player can start from, counted from 1.
    keys: Vec<u32>,
    config: Option<Vec<u8>>,
}

/// Size of an `mdat` header with a 64-bit length.
const MDAT_HEADER: u64 = 16;
/// Size of an empty box.
const BOX_HEADER: u64 = 8;
/// Most bytes the stream's sequence header may take in the index (rav1e's
/// has about 13).
const MAX_SEQUENCE_HEADER: usize = 64;

impl<W: Write + Seek> Muxer<W> {
    pub fn new(mut out: W, track: Track) -> io::Result<Self> {
        out.write_all(&ftyp())?;
        let index_at = out.stream_position()?;
        // The largest index there can be: every frame a key frame.
        let room = moov(
            &track,
            &vec![0; track.frames as usize],
            &(1..=track.frames).collect::<Vec<_>>(),
            &[0; 4 + MAX_SEQUENCE_HEADER],
            0,
        )
        .len() as u64
            + BOX_HEADER;
        io::copy(&mut io::Read::take(io::repeat(0), room), &mut out)?;
        out.write_all(&[0; MDAT_HEADER as usize])?;
        Ok(Muxer {
            out,
            track,
            index_at,
            data_at: index_at + room + MDAT_HEADER,
            sizes: Vec::with_capacity(track.frames as usize),
            keys: Vec::new(),
            config: None,
        })
    }

    /// The coded data of the next frame, as the encoder gives it.
    pub fn sample(&mut self, packet: &[u8], key: bool) -> Result<(), String> {
        let mut size = 0;
        for unit in units(packet) {
            let unit = unit?;
            // A file marks the frames itself; the stream's own marks between
            // them are left out, as the binding asks.
            if unit.kind == OBU_TEMPORAL_DELIMITER {
                continue;
            }
            if unit.kind == OBU_SEQUENCE_HEADER && self.config.is_none() {
                self.config = Some(av1_config(&unit)?);
            }
            self.out.write_all(unit.bytes).map_err(written)?;
            size += unit.bytes.len();
        }
        self.sizes
            .push(u32::try_from(size).map_err(|_| "a frame over 4 GB")?);
        if key {
            self.keys.push(self.sizes.len() as u32);
        }
        Ok(())
    }

    /// Write the index. Returns the output, the file's size and the number
    /// of key frames.
    pub fn finish(mut self) -> Result<(W, u64, u32), String> {
        if self.sizes.len() != self.track.frames as usize {
            return Err(format!(
                "{} of {} frames were coded",
                self.sizes.len(),
                self.track.frames
            ));
        }
        let config = self.config.ok_or("the video has no sequence header")?;
        let end = self.out.stream_position().map_err(written)?;
        let moov = moov(&self.track, &self.sizes, &self.keys, &config, self.data_at);
        let free = self.data_at - MDAT_HEADER - self.index_at - moov.len() as u64;
        self.out
            .seek(SeekFrom::Start(self.index_at))
            .map_err(written)?;
        let mut head = moov;
        head.extend((free as u32).to_be_bytes());
        head.extend(b"free");
        self.out.write_all(&head).map_err(written)?;
        self.out
            .seek(SeekFrom::Start(self.data_at - MDAT_HEADER))
            .map_err(written)?;
        let mut mdat = Vec::new();
        mdat.extend(1u32.to_be_bytes());
        mdat.extend(b"mdat");
        mdat.extend((MDAT_HEADER + end - self.data_at).to_be_bytes());
        self.out.write_all(&mdat).map_err(written)?;
        self.out.seek(SeekFrom::Start(end)).map_err(written)?;
        self.out.flush().map_err(written)?;
        Ok((self.out, end, self.keys.len() as u32))
    }
}

fn written(e: io::Error) -> String {
    format!("write video: {e}")
}

// ── Boxes ───────────────────────────────────────────────────────────

/// A box: its length, its name, and what is in it.
fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size: usize = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut b = Vec::with_capacity(size);
    b.extend((size as u32).to_be_bytes());
    b.extend(name);
    for p in parts {
        b.extend(*p);
    }
    b
}

/// A box with a version and flags.
fn full(name: &[u8; 4], version: u8, flags: u32, parts: &[&[u8]]) -> Vec<u8> {
    let head = ((version as u32) << 24 | flags).to_be_bytes();
    let mut all: Vec<&[u8]> = vec![&head];
    all.extend(parts);
    boxed(name, &all)
}

/// Big-endian fields one after the other.
macro_rules! fields {
    ($($v:expr),* $(,)?) => {{
        let mut b: Vec<u8> = Vec::new();
        $(b.extend($v.to_be_bytes());)*
        b
    }};
}

fn ftyp() -> Vec<u8> {
    boxed(
        b"ftyp",
        &[
            b"isom",
            &0x200u32.to_be_bytes(),
            b"isom",
            b"iso6",
            b"mp41",
            b"av01",
        ],
    )
}

/// No rotation: the identity in 16.16 and 2.30 fixed point.
fn matrix() -> Vec<u8> {
    let one = 0x0001_0000u32;
    fields![one, 0u32, 0u32, 0u32, one, 0u32, 0u32, 0u32, 0x4000_0000u32]
}

fn moov(track: &Track, sizes: &[u32], keys: &[u32], config: &[u8], data_at: u64) -> Vec<u8> {
    let duration = track.frames as u64 * TICKS as u64;
    let (w, h) = (track.width, track.height);
    let scale = track.time_scale;
    // Version 1 boxes: creation and modification date, then the length.
    let mvhd = full(
        b"mvhd",
        1,
        0,
        &[
            &fields![0u64, 0u64, scale, duration],
            // Rate 1, volume 1, reserved.
            &fields![0x0001_0000u32, 0x0100u16, 0u16, 0u64],
            &matrix(),
            &[0; 24],
            // The next free track number.
            &2u32.to_be_bytes(),
        ],
    );
    // Flags: enabled, in the movie, in the preview.
    let tkhd = full(
        b"tkhd",
        1,
        7,
        &[
            &fields![0u64, 0u64, 1u32, 0u32, duration],
            &[0; 16],
            &matrix(),
            &fields![(w as u32) << 16, (h as u32) << 16],
        ],
    );
    // 0x55c4: the language "und", undetermined.
    let mdhd = full(
        b"mdhd",
        1,
        0,
        &[&fields![0u64, 0u64, scale, duration, 0x55c4u16, 0u16]],
    );
    let hdlr = full(
        b"hdlr",
        0,
        0,
        &[&[0; 4], b"vide", &[0; 12], b"VideoHandler\0"],
    );
    let vmhd = full(b"vmhd", 0, 1, &[&[0; 8]]);
    // The frames are in this file.
    let url = full(b"url ", 0, 1, &[]);
    let dref = full(b"dref", 0, 0, &[&1u32.to_be_bytes(), &url]);
    let dinf = boxed(b"dinf", &[&dref]);

    let av1c = boxed(b"av1C", &[config]);
    // Primaries BT.709, curve sRGB, matrix BT.709, limited range: as in the
    // stream (`av1.rs`).
    let colr = boxed(b"colr", &[b"nclx", &fields![1u16, 13u16, 1u16, 0u8]]);
    let pasp = boxed(b"pasp", &[&fields![1u32, 1u32]]);
    let av01 = boxed(
        b"av01",
        &[
            // Reserved, data reference 1, reserved.
            &[0, 0, 0, 0, 0, 0, 0, 1],
            &[0; 16],
            &fields![w, h],
            // 72 dpi, reserved, one frame per sample.
            &fields![0x0048_0000u32, 0x0048_0000u32, 0u32, 1u16],
            // No compressor name, 24 bits of colour, no colour table.
            &[0; 32],
            &fields![0x0018u16, 0xffffu16],
            &av1c,
            &colr,
            &pasp,
        ],
    );
    let stsd = full(b"stsd", 0, 0, &[&1u32.to_be_bytes(), &av01]);
    let count = track.frames;
    let stts = full(b"stts", 0, 0, &[&fields![1u32, count, TICKS]]);
    let list =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
    let stss = full(
        b"stss",
        0,
        0,
        &[&(keys.len() as u32).to_be_bytes(), &list(keys)],
    );
    // One chunk holds every frame.
    let stsc = full(b"stsc", 0, 0, &[&fields![1u32, 1u32, count, 1u32]]);
    let stsz = full(b"stsz", 0, 0, &[&fields![0u32, count], &list(sizes)]);
    let co64 = full(b"co64", 0, 0, &[&fields![1u32, data_at]]);
    let stbl = boxed(b"stbl", &[&stsd, &stts, &stss, &stsc, &stsz, &co64]);
    let minf = boxed(b"minf", &[&vmhd, &dinf, &stbl]);
    let mdia = boxed(b"mdia", &[&mdhd, &hdlr, &minf]);
    let trak = boxed(b"trak", &[&tkhd, &mdia]);
    boxed(b"moov", &[&mvhd, &trak])
}

// ── The AV1 stream ──────────────────────────────────────────────────

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;

/// One unit (OBU) of an AV1 stream.
struct Unit<'a> {
    kind: u8,
    /// All of it, header included.
    bytes: &'a [u8],
    payload: &'a [u8],
}

/// The units of a packet, each of which says its own size.
fn units(mut rest: &[u8]) -> impl Iterator<Item = Result<Unit<'_>, String>> {
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let unit = unit(rest);
        rest = match &unit {
            Ok(u) => &rest[u.bytes.len()..],
            Err(_) => &[],
        };
        Some(unit)
    })
}

fn unit(data: &[u8]) -> Result<Unit<'_>, String> {
    let broken = || "the encoder's stream is broken".to_string();
    let head = data[0];
    let has_size = head & 2 != 0;
    let mut at = if head & 4 != 0 { 2 } else { 1 };
    if !has_size {
        return Err(broken());
    }
    // LEB128: seven bits a byte, the lowest first.
    let mut size = 0usize;
    for i in 0..8 {
        let b = *data.get(at).ok_or_else(broken)?;
        at += 1;
        size |= ((b & 0x7f) as usize) << (7 * i);
        if b & 0x80 == 0 {
            break;
        }
    }
    let end = at.checked_add(size).ok_or_else(broken)?;
    Ok(Unit {
        kind: (head >> 3) & 15,
        bytes: data.get(..end).ok_or_else(broken)?,
        payload: &data[at..end],
    })
}

/// The contents of `av1C`: what a player checks before it starts a decoder,
/// then the sequence header it is read from.
fn av1_config(header: &Unit<'_>) -> Result<Vec<u8>, String> {
    if header.bytes.len() > MAX_SEQUENCE_HEADER {
        return Err("the video's sequence header is too long".into());
    }
    let mut at = 0;
    let mut bits = |n: u32| -> Result<u32, String> {
        let mut v = 0;
        for _ in 0..n {
            let byte = header
                .payload
                .get(at / 8)
                .ok_or("a short sequence header")?;
            v = v << 1 | (byte >> (7 - at % 8) & 1) as u32;
            at += 1;
        }
        Ok(v)
    };
    let profile = bits(3)?;
    let (_still, reduced) = (bits(1)?, bits(1)?);
    // `av1.rs` asks for neither: timing information, a reduced header, or a
    // display delay.
    if reduced != 0 || bits(1)? != 0 || bits(1)? != 0 {
        return Err("an unexpected sequence header".into());
    }
    let _operating_points = bits(5)?;
    let _operating_point = bits(12)?;
    let level = bits(5)?;
    let tier = if level > 7 { bits(1)? } else { 0 };
    let mut config = vec![
        // Marker and version 1.
        0x81,
        (profile << 5 | level) as u8,
        // 8 bits, colour, halved both ways, samples on the left column
        // (`color.rs`).
        (tier << 7) as u8 | 0b0000_1101,
        0,
    ];
    config.extend(header.bytes);
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// The contents of the box at `path`; where a box has fields before its
    /// children, the step says how many bytes: `stsd+8`.
    fn find<'a>(mut data: &'a [u8], path: &str) -> &'a [u8] {
        for step in path.split('/') {
            let (name, skip) = step.split_once('+').unwrap_or((step, "0"));
            let mut at = 0;
            loop {
                let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
                let (head, size) = match size {
                    1 => (
                        16,
                        u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize,
                    ),
                    n => (8, n),
                };
                if &data[at + 4..at + 8] == name.as_bytes() {
                    data = &data[at + head + skip.parse::<usize>().unwrap()..at + size];
                    break;
                }
                at += size;
            }
        }
        data
    }

    fn u32s(b: &[u8]) -> Vec<u32> {
        let (words, _) = b.as_chunks::<4>();
        words.iter().map(|c| u32::from_be_bytes(*c)).collect()
    }

    /// A delimiter, a sequence header (profile 0, level index 8, tier 0) and
    /// a frame.
    fn packet(frame: &[u8], header: bool) -> Vec<u8> {
        let mut p = vec![0x12, 0];
        if header {
            // profile 000, still 0, reduced 0, timing 0, delay 0, points
            // 00000, point 12 zeros, level 01000, tier 0, rest.
            let bits = "000".to_string() + "0000" + "00000" + "000000000000" + "01000" + "0" + "00";
            p.extend([0x0a, 4]);
            p.extend(
                bits.as_bytes()
                    .chunks(8)
                    .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 2).unwrap()),
            );
        }
        p.extend([0x32, frame.len() as u8]);
        p.extend(frame);
        p
    }

    #[test]
    fn the_index_finds_every_frame() {
        let track = Track {
            width: 1920,
            height: 1080,
            time_scale: 29_970,
            frames: 3,
        };
        let mut m = Muxer::new(Cursor::new(Vec::new()), track).unwrap();
        m.sample(&packet(b"first", true), true).unwrap();
        m.sample(&packet(b"2nd", false), false).unwrap();
        m.sample(&packet(b"third!", true), true).unwrap();
        let (out, size, keys) = m.finish().unwrap();
        let file = out.into_inner();
        assert_eq!((size, keys), (file.len() as u64, 2));

        // The index comes first, and the boxes fill the file.
        let mut names = Vec::new();
        let mut at = 0;
        while at < file.len() {
            let mut n = u32s(&file[at..at + 4])[0] as usize;
            if n == 1 {
                n = u32s(&file[at + 12..at + 16])[0] as usize;
            }
            names.push(String::from_utf8_lossy(&file[at + 4..at + 8]).into_owned());
            at += n;
        }
        assert_eq!(
            (names.join(" ").as_str(), at),
            ("ftyp moov free mdat", file.len())
        );

        let stbl = find(&file, "moov/trak/mdia/minf/stbl");
        let sizes = u32s(&find(stbl, "stsz")[12..]);
        assert_eq!(u32s(&find(stbl, "stss")[4..]), [2, 1, 3]);
        assert_eq!(u32s(&find(stbl, "stts")[4..]), [1, 3, TICKS]);
        let mut from = u32s(&find(stbl, "co64")[12..])[0] as usize;
        // Header (two bytes) and frame: the delimiter is gone.
        for (size, (want, header)) in
            sizes
                .iter()
                .zip([(&b"first"[..], 6), (b"2nd", 0), (b"third!", 6)])
        {
            let sample = &file[from..from + *size as usize];
            assert_eq!(sample[header..header + 2], [0x32, want.len() as u8]);
            assert_eq!(&sample[header + 2..], want);
            from += *size as usize;
        }
        assert_eq!(from, file.len());

        let av01 = find(stbl, "stsd+8/av01");
        assert_eq!(av01[24..28], [0x07, 0x80, 0x04, 0x38]);
        let av1c = find(stbl, "stsd+8/av01+78/av1C");
        assert_eq!(av1c[..6], [0x81, 8, 0b1101, 0, 0x0a, 4]);
        assert_eq!(
            find(stbl, "stsd+8/av01+78/colr"),
            b"nclx\0\x01\0\x0d\0\x01\0"
        );
        let mdhd = find(&file, "moov/trak/mdia/mdhd+4");
        assert_eq!(u32s(&mdhd[..28]), [0, 0, 0, 0, 29_970, 0, 3 * TICKS]);
    }

    #[test]
    fn a_missing_frame_or_a_broken_stream_is_an_error() {
        let track = Track {
            width: 64,
            height: 64,
            time_scale: 30_000,
            frames: 2,
        };
        let new = || Muxer::new(Cursor::new(Vec::new()), track).unwrap();
        let mut m = new();
        m.sample(&packet(b"one", true), true).unwrap();
        assert!(m.finish().unwrap_err().starts_with("1 of 2 frames"));
        // A unit longer than its packet.
        assert!(new().sample(&[0x32, 9, 1], true).is_err());
        assert!(new().sample(&[0x32], true).is_err());
    }
}
