//! The program itself, run headless: it stays until the films its script
//! started are done, and cleans up when it is told to stop before that.

#![cfg(feature = "gpu")]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

const SCRIPT: &str = r#"
cad.extrude([[0, 0], [400, 0], [400, 400], [0, 400]], { distance: 300 });
const camera = (t) => ({ eye: [-1500 + 100 * t, -1800, 900], target: [200, 200, 150] });
const film = (duration, out, more) => cad.renderVideo({ camera, duration, fps: 10, size: [64, 48], out, ...more });
"#;

/// The program with `script` on top of [`SCRIPT`], in `dir`.
fn program(dir: &Path, script: &str) -> Command {
    std::fs::write(dir.join("film.js"), format!("{SCRIPT}{script}")).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_cadview-server"));
    c.args(["--exec", "film.js"]).current_dir(dir);
    c
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

fn without_gpu(error: &str) -> bool {
    let none = error.contains("GPU: ");
    if none {
        eprintln!("SKIPPED: {error}");
    }
    none
}

#[test]
fn a_headless_run_waits_for_its_films() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"film(1, "a.mp4"); film(0.5, "b.mp4"); return "started";"#;
    let run = program(dir.path(), script).output().unwrap();
    let (out, err) = (
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    if without_gpu(&out) {
        return;
    }
    assert!(run.status.success(), "{out}\n{err}");
    assert!(out.starts_with("started\n"), "{out}");
    assert_eq!(out.matches(r#""state":"done""#).count(), 2, "{out}");
    assert_eq!(names(dir.path()), ["a.mp4", "b.mp4", "film.js"]);

    // A film that fails fails the run.
    std::fs::create_dir(dir.path().join("c.mp4")).unwrap();
    let run = program(dir.path(), r#"film(0.5, "c.mp4");"#)
        .output()
        .unwrap();
    assert!(!run.status.success());
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(out.contains(r#""state":"failed""#), "{out}");
    assert_eq!(names(dir.path()), ["a.mp4", "b.mp4", "c.mp4", "film.js"]);
}

/// Ctrl+C half way: the unfinished file goes, and so does the program.
#[cfg(unix)]
#[test]
fn stopping_the_program_removes_unfinished_files() {
    stop_half_way(r#"film(600, "long.mp4");"#);
}

/// The same while the renderer cannot be interrupted: the path tracer's
/// shaders take minutes to compile on a software GPU (and hardly any time on
/// a real one, where this is the test above again).
#[cfg(unix)]
#[test]
fn stopping_a_busy_renderer_removes_unfinished_files() {
    stop_half_way(r#"film(600, "long.mp4", { quality: "presentation", spp: 1024 });"#);
}

#[cfg(unix)]
fn stop_half_way(script: &str) {
    let dir = tempfile::tempdir().unwrap();
    let mut run = program(dir.path(), script)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The first line about the job comes once it runs.
    let mut lines = BufReader::new(run.stderr.take().unwrap()).lines();
    let running = lines.any(|l| l.unwrap().contains(" of 6000"));
    if !running {
        let out = run.wait_with_output().unwrap();
        assert!(without_gpu(&String::from_utf8_lossy(&out.stdout)));
        return;
    }
    let begun = (0..500).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        names(dir.path()).iter().any(|n| n.ends_with(".part")) || run.try_wait().unwrap().is_some()
    });
    let pid = run.id().to_string();
    let sent = Command::new("kill").args(["-INT", &pid]).status();
    // Keep reading, or a full pipe would hold the program up.
    lines.for_each(drop);
    let out = run.wait_with_output().unwrap();
    // Without a GPU the film fails on its own, before the signal or after.
    if without_gpu(&String::from_utf8_lossy(&out.stdout)) {
        return;
    }
    assert!(begun && sent.unwrap().success());
    assert_eq!(out.status.code(), Some(130));
    assert_eq!(names(dir.path()), ["film.js"]);
}
