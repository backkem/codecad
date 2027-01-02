//! Playing a [`CameraPath`] in a viewer: which frame is on show at which
//! moment. The viewer brings the clock and asks once per frame it draws; the
//! cameras are the sampled ones, so what shows at a time is the frame a video
//! of the same path has there.

use super::path::CameraPath;

/// A path and where its playback stands.
#[derive(Debug, Clone)]
pub struct Player {
    path: CameraPath,
    /// Seconds into the path.
    time: f64,
    playing: bool,
    /// Start again at the end.
    pub looping: bool,
    /// The clock at the last [`Self::advance`] while playing. None at
    /// first, so a slow start of the viewer skips nothing.
    clock: Option<f64>,
}

impl Player {
    /// At the start, paused.
    pub fn new(path: CameraPath) -> Player {
        Player {
            path,
            time: 0.0,
            playing: false,
            looping: false,
            clock: None,
        }
    }

    pub fn path(&self) -> &CameraPath {
        &self.path
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Seconds into the path, up to its duration.
    pub fn time(&self) -> f64 {
        self.time
    }

    /// The frame on show.
    pub fn frame(&self) -> usize {
        self.path.frame_at(self.time)
    }

    /// Go on from where it stands; from the start when it is at the end.
    pub fn play(&mut self) {
        if self.time >= self.path.duration() {
            self.time = 0.0;
        }
        if !self.playing {
            self.playing = true;
            self.clock = None;
        }
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Go to `seconds`, playing or not.
    pub fn seek(&mut self, seconds: f64) {
        self.time = seconds.clamp(0.0, self.path.duration());
        self.clock = None;
    }

    /// Move on to `now`, in seconds on any steady clock, and return the
    /// frame on show. Playback stops at the end, unless it loops.
    pub fn advance(&mut self, now: f64) -> usize {
        if self.playing {
            self.time += (now - self.clock.unwrap_or(now)).max(0.0);
            self.clock = Some(now);
            let duration = self.path.duration();
            if self.time >= duration {
                if self.looping {
                    self.time %= duration;
                } else {
                    self.time = duration;
                    self.playing = false;
                }
            }
        }
        self.frame()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{Camera3d, NamedView, Projection};

    /// Two seconds at 10 frames a second.
    fn player() -> Player {
        let cam = Camera3d::new(NamedView::Front, Projection::Perspective);
        Player::new(CameraPath::new(10.0, 1, vec![cam; 20]).unwrap())
    }

    #[test]
    fn plays_in_real_time_and_stops_at_the_end() {
        let mut p = player();
        assert_eq!((p.advance(100.0), p.playing()), (0, false));
        p.play();
        // The clock starts with the first frame drawn.
        assert_eq!(p.advance(200.0), 0);
        assert_eq!(p.advance(200.05), 0);
        assert_eq!(p.advance(200.55), 5);
        // A frame that took long: the next one is the one due.
        assert_eq!(p.advance(201.75), 17);
        assert_eq!((p.advance(202.5), p.playing()), (19, false));
        assert_eq!(p.time(), 2.0);
        // Again from the start.
        p.play();
        assert_eq!((p.advance(300.0), p.time()), (0, 0.0));
    }

    #[test]
    fn pausing_and_seeking() {
        let mut p = player();
        p.play();
        p.advance(0.0);
        p.advance(0.55);
        p.pause();
        assert_eq!(p.advance(50.0), 5);
        // On from there, not from where the clock has gone.
        p.play();
        p.advance(60.0);
        assert_eq!(p.advance(60.1), 6);
        p.seek(1.5);
        assert_eq!((p.advance(61.0), p.advance(61.1)), (15, 16));
        p.pause();
        p.seek(-4.0);
        assert_eq!((p.frame(), p.time()), (0, 0.0));
        p.seek(9.0);
        assert_eq!((p.frame(), p.time()), (19, 2.0));
    }

    #[test]
    fn looping() {
        let mut p = player();
        p.looping = true;
        p.play();
        p.advance(0.0);
        assert_eq!((p.advance(2.05), p.playing()), (0, true));
        assert_eq!(p.advance(2.35), 3);
    }
}
