//! `cad.renderVideo`: a film of the document's parts as an AV1 video, as
//! numbered pictures, or both.
//!
//! The call checks the options and builds the scene, which is the snapshot
//! the film is made of: what happens to the document afterwards does not
//! show. The frames are then rendered by a job (`jobs.rs`) that outlives
//! the script. Rendering and encoding run side by side; files get their
//! name only when they are whole.

use crate::doc_io::under;
use crate::jobs::{Control, Jobs};
use cadview_core::scene3d::CameraPath;
use cadview_core::solid::scene;
use cadview_core::Document;
use cadview_render3d::{RenderOptions3d, Sequence};
use cadview_video::{VideoSettings, VideoWriter, Watch};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

const DEFAULT_OUT: &str = "video.mp4";
const DEFAULT_SIZE: [u32; 2] = [1280, 720];
/// Frames between the renderer and each of the writers.
const AHEAD: usize = 2;

/// Everything the job needs.
struct Film {
    path: CameraPath,
    scene: cadview_core::scene3d::Scene3d,
    opts: RenderOptions3d,
    /// Where the video goes, and how it is coded.
    video: Option<(PathBuf, VideoSettings)>,
    /// The folder the pictures go to.
    pngs: Option<PathBuf>,
    parts: usize,
    triangles: usize,
    scene_ms: f64,
}

/// Check the options in `args` (what `cad.renderVideo` sends), take the
/// scene from `doc`, and start the job. Paths are relative to `base`.
/// Returns the job.
pub fn start(doc: &mut Document, args: &str, base: &Path, jobs: &Jobs) -> Result<Value, String> {
    let film = film(doc, args, base).map_err(|e| {
        let e = e.strip_prefix("render: ").unwrap_or(&e);
        format!("renderVideo: {e}")
    })?;
    let total = film.path.frames() as u32;
    jobs.start("video", total, move |control| film.make(control))
}

fn film(doc: &mut Document, args: &str, base: &Path) -> Result<Film, String> {
    let mut a: Value = serde_json::from_str(args).map_err(|e| e.to_string())?;
    let o = a.as_object_mut().ok_or("options are an object")?;
    for key in ["view", "camera", "fit", "pixelRatio"] {
        if o.get(key).is_some_and(|v| !v.is_null()) {
            return Err(format!(
                "{key} is for stills; a film has a camera per frame (cameras)"
            ));
        }
    }
    let path = scene::camera_path(&a)?;
    // The rest of the options are a still's.
    a.as_object_mut().expect("checked").remove("cameras");

    let size = match &a["size"] {
        Value::Null => DEFAULT_SIZE,
        v => serde_json::from_value(v.clone())
            .map_err(|_| "size is [width, height] in whole pixels".to_string())?,
    };
    let opts = crate::render::options_3d(&a, size, 1.0)?;
    let video = match a.get("out") {
        Some(Value::Bool(false)) => None,
        None | Some(Value::Null) => Some(DEFAULT_OUT),
        Some(Value::String(s)) if s.to_ascii_lowercase().ends_with(".mp4") => Some(s.as_str()),
        Some(v) => {
            return Err(format!(
                "out is the path of an .mp4 file (the one format there is), or false, got {v}"
            ))
        }
    };
    let pngs = match a.get("pngs") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(under(base, s)),
        Some(v) => return Err(format!("pngs is the path of a folder, got {v}")),
    };
    if video.is_none() && pngs.is_none() {
        return Err("nothing to write: out is false and pngs is not given".into());
    }
    let quality = match a.get("videoQuality") {
        None | Some(Value::Null) => cadview_video::DEFAULT_QUALITY,
        Some(v) => v
            .as_u64()
            .and_then(|q| u32::try_from(q).ok())
            .ok_or("videoQuality is a whole number from 1 to 100")?,
    };
    let settings = VideoSettings {
        width: size[0],
        height: size[1],
        fps: path.fps(),
        frames: path.frames() as u32,
        quality,
        speed: cadview_video::DEFAULT_SPEED,
        workers: 0,
    };
    if video.is_some() {
        settings.check()?;
    }
    let turn = match a.get("lightsFollowCamera") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("lightsFollowCamera is true or false".into()),
    };

    let start = Instant::now();
    let args = crate::render::with_impostors(doc, &a.to_string())?;
    let a = serde_json::from_str(&args).map_err(|e| e.to_string())?;
    let built = scene::parts_scene(doc, &a, opts.pixel_size())?;
    let mut scene = built.scene;
    scene.camera = path.camera(0);
    if !turn {
        scene.hold_lights(&path.camera(0));
    }
    Ok(Film {
        video: video.map(|out| (under(base, out), settings)),
        path,
        scene,
        opts,
        pngs,
        parts: built.parts,
        triangles: built.triangles,
        scene_ms: ms(start),
    })
}

fn ms(since: Instant) -> f64 {
    (since.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

impl Film {
    /// The job: render every frame and write the files.
    fn make(self, control: &Control) -> Result<Value, String> {
        let start = Instant::now();
        let (width, height) = self.opts.pixel_size();
        // Progress is what the slower side has finished: the encoder, or
        // without a video the pictures.
        let coded = match self.video {
            Some(_) => control.done.clone(),
            None => Arc::default(),
        };
        let drawn = match self.video {
            Some(_) => Arc::default(),
            None => control.done.clone(),
        };
        let watch = Watch {
            coded,
            stop: control.stop.clone(),
        };
        let video = match &self.video {
            Some((path, settings)) => Some(Encoding::start(path, *settings, watch)?),
            None => None,
        };
        let pictures = match &self.pngs {
            Some(folder) => Some(Pictures::start(folder, (width, height), drawn)?),
            None => None,
        };

        let rendering = Instant::now();
        let mut adapter = String::new();
        let rendered = (|| {
            let mut sequence = Sequence::new(self.scene, &self.opts).map_err(|e| e.to_string())?;
            adapter = sequence.adapter().to_string();
            for i in 0..self.path.frames() {
                let frame = sequence
                    .frame(self.path.frame(i), || !control.stopped())
                    .map_err(|e| format!("frame {i}: {e}"))?
                    .ok_or("stopped")?;
                let frame = Arc::new(frame);
                // A writer that is gone has failed; it says why below.
                let sent = video.as_ref().is_none_or(|v| v.send(&frame))
                    && pictures.as_ref().is_none_or(|p| p.send(i, &frame));
                if !sent {
                    break;
                }
            }
            Ok::<(), String>(())
        })();
        let render_ms = ms(rendering);

        // Whatever happened, the writers end before the job does: what they
        // made is complete, or gone. Names are given when all is well.
        let video = video.map(Encoding::finish);
        let pictures = pictures.map(Pictures::finish);
        rendered?;
        let (video, pictures) = (video.transpose()?, pictures.transpose()?);
        let bytes = match video {
            Some((file, bytes)) => {
                file.keep()?;
                bytes
            }
            None => 0,
        };
        let older = match pictures {
            Some(folder) => folder.keep_pictures(self.path.frames())?,
            None => 0,
        };
        let text = |p: &PathBuf| p.to_string_lossy().into_owned();
        let result = json!({
            "path": self.video.as_ref().map(|v| text(&v.0)),
            "pngs": self.pngs.as_ref().map(text),
            "width": width,
            "height": height,
            "fps": self.path.fps(),
            "frames": self.path.frames(),
            "duration": self.path.duration(),
            "bytes": bytes,
            "olderPngs": older,
            "quality": self.opts.quality.as_str(),
            "parts": self.parts,
            "triangles": self.triangles,
            "ms": ms(start),
            "sceneMs": self.scene_ms,
            "renderMs": render_ms,
        });
        tracing::info!("Rendered a film on {adapter}: {result}");
        Ok(result)
    }
}

// ── The video ───────────────────────────────────────────────────────

/// The thread that turns frames into the video file.
struct Encoding {
    frames: SyncSender<Arc<Vec<u8>>>,
    thread: std::thread::JoinHandle<Result<(Unfinished, u64), String>>,
}

impl Encoding {
    fn start(path: &Path, settings: VideoSettings, watch: Watch) -> Result<Encoding, String> {
        let file = Unfinished::file(path)?;
        let out = File::create(&file.temporary)
            .map_err(|e| format!("write {}: {e}", file.temporary.display()))?;
        let mut writer = VideoWriter::watched(BufWriter::new(out), settings, watch)?;
        let (frames, coming) = sync_channel::<Arc<Vec<u8>>>(AHEAD);
        let thread = spawn("video", move || {
            for frame in coming {
                writer.push(&frame)?;
            }
            let (out, done) = writer.finish()?;
            out.into_inner().map_err(|e| format!("write video: {e}"))?;
            Ok((file, done.bytes))
        })?;
        Ok(Encoding { frames, thread })
    }

    fn send(&self, frame: &Arc<Vec<u8>>) -> bool {
        self.frames.send(frame.clone()).is_ok()
    }

    /// Wait for the encoder. Returns the file and its size.
    fn finish(self) -> Result<(Unfinished, u64), String> {
        drop(self.frames);
        join(self.thread)
    }
}

fn spawn<R: Send + 'static>(
    name: &str,
    f: impl FnOnce() -> R + Send + 'static,
) -> Result<std::thread::JoinHandle<R>, String> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map_err(|e| format!("start a thread: {e}"))
}

fn join<R>(thread: std::thread::JoinHandle<Result<R, String>>) -> Result<R, String> {
    thread
        .join()
        .unwrap_or_else(|panic| Err(crate::reply::panic_message(panic)))
}

// ── Pictures ────────────────────────────────────────────────────────

/// Threads that compress pictures: each takes about 50 ms at 1920x1080.
const PNG_THREADS: usize = 4;

struct Pictures {
    frames: SyncSender<Numbered>,
    threads: Vec<std::thread::JoinHandle<Result<(), String>>>,
    /// The folder they collect in until all are there.
    folder: Unfinished,
}

/// A frame's number and its pixels.
type Numbered = (usize, Arc<Vec<u8>>);

impl Pictures {
    fn start(
        folder: &Path,
        (width, height): (u32, u32),
        done: Arc<AtomicU32>,
    ) -> Result<Pictures, String> {
        std::fs::create_dir_all(folder).map_err(|e| format!("create {}: {e}", folder.display()))?;
        let folder = Unfinished::folder(folder)?;
        let (frames, coming) = sync_channel::<Numbered>(AHEAD);
        let coming = Arc::new(Mutex::new(coming));
        let threads = (0..PNG_THREADS)
            .map(|_| {
                let (coming, done) = (coming.clone(), done.clone());
                let to = folder.temporary.clone();
                spawn("pictures", move || loop {
                    let next = coming.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((i, frame)) = next else {
                        return Ok(());
                    };
                    let path = to.join(picture(i));
                    cadview_render::encode_png(&frame, width, height)
                        .and_then(|png| std::fs::write(&path, png).map_err(|e| e.to_string()))
                        .map_err(|e| format!("write {}: {e}", path.display()))?;
                    done.fetch_add(1, Ordering::Relaxed);
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Pictures {
            frames,
            threads,
            folder,
        })
    }

    /// False when every thread has failed (say, on a full disk).
    fn send(&self, i: usize, frame: &Arc<Vec<u8>>) -> bool {
        self.frames.send((i, frame.clone())).is_ok()
    }

    /// Wait for the pictures. Returns the folder they are in.
    fn finish(self) -> Result<Unfinished, String> {
        drop(self.frames);
        // All of them, before the folder may go.
        let ends: Vec<_> = self.threads.into_iter().map(join).collect();
        ends.into_iter().collect::<Result<(), _>>()?;
        Ok(self.folder)
    }
}

fn picture(i: usize) -> String {
    format!("{i:05}.png")
}

// ── Files that are not finished yet ─────────────────────────────────

/// A file or folder under a temporary name, removed again when dropped
/// before [`Unfinished::keep`] (by an error, a cancel, a panic).
struct Unfinished {
    path: PathBuf,
    temporary: PathBuf,
}

/// The temporary names in use, for [`remove_unfinished`].
static UNFINISHED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn unfinished() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    UNFINISHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Remove the files of films that are still being made. Only for a process
/// that is about to end: a renderer deep in one frame (or compiling its
/// shaders) cannot be stopped before it is through.
pub fn remove_unfinished() {
    for path in &*unfinished() {
        remove(path);
    }
}

fn remove(path: &Path) {
    // It may be gone already, after `keep`.
    let _ = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
}

impl Unfinished {
    fn new(path: &Path, temporary: PathBuf) -> Unfinished {
        unfinished().insert(temporary.clone());
        Unfinished {
            path: path.into(),
            temporary,
        }
    }

    /// Next to `path`, so that taking the name is one step.
    fn file(path: &Path) -> Result<Unfinished, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let name = path.file_name().ok_or("out names no file")?;
        let temporary = path.with_file_name(format!(".{}.{}", name.to_string_lossy(), unique()));
        Ok(Unfinished::new(path, temporary))
    }

    /// Inside `path`.
    fn folder(path: &Path) -> Result<Unfinished, String> {
        let temporary = path.join(format!(".{}", unique()));
        std::fs::create_dir(&temporary)
            .map_err(|e| format!("create {}: {e}", temporary.display()))?;
        Ok(Unfinished::new(path, temporary))
    }

    fn keep(self) -> Result<(), String> {
        std::fs::rename(&self.temporary, &self.path)
            .map_err(|e| format!("write {}: {e}", self.path.display()))
    }
}

impl Unfinished {
    /// Move `frames` pictures to the folder itself. Returns how many
    /// numbered ones of an earlier, longer film are still there beyond them.
    fn keep_pictures(self, frames: usize) -> Result<usize, String> {
        for i in 0..frames {
            let (from, to) = (&self.temporary, self.path.join(picture(i)));
            std::fs::rename(from.join(picture(i)), &to)
                .map_err(|e| format!("write {}: {e}", to.display()))?;
        }
        Ok((frames..)
            .take_while(|i| self.path.join(picture(*i)).exists())
            .count())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        remove(&self.temporary);
        unfinished().remove(&self.temporary);
    }
}

/// A name no other job uses, here or in another process.
fn unique() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{n}.part", std::process::id())
}
