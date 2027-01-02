//! Encoding on all cores: the video is cut into segments of a fixed number
//! of frames, each starting with a key frame, and several are encoded at
//! once, each by an encoder of its own.
//!
//! One rav1e encoder keeps only about two cores busy at these sizes, however
//! many tiles and threads it has. Segments share nothing, so they scale. Where the
//! cuts are depends on the frame rate only, so the result is the same bytes
//! with any number of workers.
//!
//! A segment can only start when its first frame exists, so for two
//! segments to run side by side the frames of the earlier one must be
//! waiting already. They wait here, and only up to a fixed amount of memory
//! ([`Room`]): beyond it, handing over a frame blocks until an encoder has
//! taken one.

use crate::av1::{Coded, Encoder};
use crate::color::Yuv420;
use crate::VideoSettings;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Memory for frames that wait for an encoder.
const WAITING_BYTES: usize = 768 << 20;
/// Memory for the encoders, and what one takes per pixel of the picture
/// (measured: 260 MB at 1280x720, 540 MB at 1920x1080).
const ENCODER_BYTES: usize = 3 << 30;
const ENCODER_BYTES_PER_PIXEL: usize = 270;

/// Encodes the frames of a video in order.
pub struct Segments {
    settings: VideoSettings,
    time_scale: u32,
    /// Frames per segment.
    length: u32,
    workers: usize,
    /// Segments whose packets have not been taken, in order.
    running: VecDeque<JoinHandle<Result<Vec<Coded>, String>>>,
    /// The way into the segment that is being filled, and how many frames
    /// went in.
    open: Option<(Sender<Waiting>, u32)>,
    room: Arc<Room>,
    watch: Watch,
    /// Set when the video is given up.
    dropped: Arc<AtomicBool>,
}

/// How a caller on another thread follows a video, and ends it.
#[derive(Debug, Clone, Default)]
pub struct Watch {
    /// Frames coded so far.
    pub coded: Arc<AtomicU32>,
    /// Set to stop: the next call on the writer fails.
    pub stop: Arc<AtomicBool>,
}

impl Segments {
    pub fn new(settings: VideoSettings, time_scale: u32, watch: Watch) -> Segments {
        let pixels = (settings.width * settings.height) as usize;
        let workers = match settings.workers {
            // An encoder keeps two or more cores busy with its tiles, so
            // fewer of them than cores still use them all.
            0 => std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .min(ENCODER_BYTES / (pixels * ENCODER_BYTES_PER_PIXEL))
                .max(2),
            n => n,
        };
        let frame = pixels * 3 / 2;
        Segments {
            settings,
            time_scale,
            length: crate::av1::key_interval(settings.fps),
            workers,
            running: VecDeque::new(),
            open: None,
            room: Arc::new(Room {
                left: Mutex::new((WAITING_BYTES / frame).max(4)),
                freed: Condvar::new(),
            }),
            watch,
            dropped: Arc::default(),
        }
    }

    /// Hand over the next frame. Blocks while too many wait. Returns the
    /// packets that have become ready, in order.
    pub fn send(&mut self, frame: Yuv420) -> Result<Vec<Coded>, String> {
        let mut ready = Vec::new();
        if self.open.is_none() {
            // A free worker for the new segment: the earliest one ends first
            // or nearly so, and its packets are the next ones needed.
            while self.running.len() >= self.workers {
                ready.extend(self.take_first()?);
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let (settings, scale) = (self.settings, self.time_scale);
            let (watch, dropped) = (self.watch.clone(), self.dropped.clone());
            let worker = std::thread::Builder::new()
                .name("video-encoder".into())
                .spawn(move || encode(&settings, scale, rx, &watch, &dropped))
                .map_err(|e| format!("video encoder: {e}"))?;
            self.running.push_back(worker);
            self.open = Some((tx, 0));
        }
        while self.running.len() > 1 && self.running[0].is_finished() {
            ready.extend(self.take_first()?);
        }
        let waiting = Waiting {
            frame,
            _place: Room::place(&self.room),
        };
        let (tx, sent) = self.open.as_mut().expect("just opened");
        if tx.send(waiting).is_err() {
            return Err(self.failure());
        }
        *sent += 1;
        if *sent == self.length {
            self.open = None;
        }
        Ok(ready)
    }

    /// The remaining packets; no more frames will come.
    pub fn finish(&mut self) -> Result<Vec<Coded>, String> {
        self.open = None;
        let mut rest = Vec::new();
        while !self.running.is_empty() {
            rest.extend(self.take_first()?);
        }
        Ok(rest)
    }

    fn take_first(&mut self) -> Result<Vec<Coded>, String> {
        let worker = self.running.pop_front().expect("a running segment");
        worker
            .join()
            .unwrap_or_else(|_| Err("the video encoder failed".into()))
    }

    /// Why the segment being filled went away.
    fn failure(&mut self) -> String {
        let worker = self.running.pop_back().expect("the open segment");
        match worker.join() {
            Ok(Err(e)) => e,
            _ => "the video encoder failed".into(),
        }
    }
}

impl Drop for Segments {
    /// Whatever still runs belongs to a video nobody wants any more.
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Relaxed);
    }
}

/// Encode one segment: the frames that come until the sender is gone.
fn encode(
    settings: &VideoSettings,
    time_scale: u32,
    frames: Receiver<Waiting>,
    watch: &Watch,
    dropped: &AtomicBool,
) -> Result<Vec<Coded>, String> {
    let mut encoder = Encoder::new(settings, time_scale)?;
    let mut packets = Vec::new();
    let mut take = |encoder: &mut Encoder| -> Result<(), String> {
        loop {
            if watch.stop.load(Ordering::Relaxed) || dropped.load(Ordering::Relaxed) {
                return Err("the video was stopped".into());
            }
            let Some(p) = encoder.packet()? else {
                return Ok(());
            };
            packets.push(p);
            watch.coded.fetch_add(1, Ordering::Relaxed);
        }
    };
    for waiting in frames {
        encoder.send(&waiting.frame)?;
        drop(waiting);
        take(&mut encoder)?;
    }
    encoder.flush();
    take(&mut encoder)?;
    Ok(packets)
}

/// A frame on its way to an encoder, holding its place until it is dropped.
struct Waiting {
    frame: Yuv420,
    _place: Place,
}

/// How many more frames may wait.
struct Room {
    left: Mutex<usize>,
    freed: Condvar,
}

struct Place(Arc<Room>);

impl Room {
    /// Take a place, waiting for one if there is none. One always comes:
    /// every place is held by a frame some running encoder is about to take.
    fn place(room: &Arc<Room>) -> Place {
        let left = room.left.lock().unwrap_or_else(|e| e.into_inner());
        let mut left = room
            .freed
            .wait_while(left, |n| *n == 0)
            .unwrap_or_else(|e| e.into_inner());
        *left -= 1;
        Place(room.clone())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *self.0.left.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.freed.notify_one();
    }
}
