//! `cad.renderVideo` and the `flythrough` library, through the sandbox.

use super::*;

async fn run(
    dir: &Path,
    registry: &Arc<Mutex<DocumentRegistry>>,
    js: &str,
) -> Result<Value, String> {
    run_script(&SANDBOX, registry, "doc", js, dir, None)
        .await
        .map(|o| value(&o))
}

/// The library against closed forms: see `flythrough_test.js`.
#[tokio::test(flavor = "multi_thread")]
async fn the_flythrough_library_matches_its_closed_forms() {
    let (dir, registry) = registry();
    let checks = run(dir.path(), &registry, include_str!("../flythrough_test.js"))
        .await
        .unwrap();
    assert!(checks.as_u64().unwrap() > 3000, "{checks}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_next_to_the_script_replaces_the_one_that_comes_along() {
    let (dir, registry) = registry();
    write(dir.path(), "lib/flythrough.js", "return { mine: true };");
    let js = r#"return (await cad.use("flythrough")).mine;"#;
    assert_eq!(run(dir.path(), &registry, js).await, Ok(json!(true)));
}

/// What a film sends: one camera per frame, at the frame's time.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_film_says_what_is_wrong_before_anything_starts() {
    let (dir, registry) = registry();
    let ok = "eye: [0, 0, 0], target: [1, 0, 0]";
    for (film, want) in [
        ("{}", "camera must be a function"),
        ("{ camera: () => ({}) }", "duration, in seconds"),
        ("{ camera: () => ({}), duration: -1 }", "duration must be"),
        ("{ camera: () => ({}), duration: 1 }", "at 0 s (frame 0): eye must be"),
        (
            "{ camera: (t) => ({ eye: [t > 0.5 ? NaN : 1, 0, 0], target: [0, 0, 0] }), duration: 1, fps: 10 }",
            "at 0.6 s (frame 6): eye must be three numbers, got [\"NaN\",0,0]",
        ),
        (
            "{ camera: () => ({ eye: [1, 2, 3], target: [1, 2, 3] }), duration: 1 }",
            "same point",
        ),
        (&format!("{{ camera: () => ({{ {ok}, fov: 0 }}), duration: 1 }}"), "fov is"),
        (&format!("{{ camera: async () => ({{ {ok} }}), duration: 1 }}"), "async"),
        (&format!("{{ camera: () => ({{ {ok} }}), duration: 1e6 }}"), "too many"),
        (&format!("{{ camera: () => ({{ {ok} }}), duration: 1, fps: 500 }}"), "fps is 1 to 120"),
        ("{ camera: [] }", "empty list"),
        (&format!("{{ camera: [{{ {ok} }}], duration: 9 }}"), "leave duration out"),
        (
            &format!("{{ camera: () => ({{ {ok} }}), duration: 1, blur: {{ samples: 1 }} }}"),
            "blur.samples is 2",
        ),
    ] {
        let e = run(dir.path(), &registry, &format!("return cad.renderVideo({film})"))
            .await
            .expect_err(film);
        assert!(e.contains("cad.renderVideo: ") && e.contains(want), "{film}: {e}");
    }
    // What the server refuses; there are no parts to get past it all.
    #[cfg(feature = "gpu")]
    for (film, want) in [
        ("out: \"film.webm\"", ".mp4"),
        ("out: false", "nothing to write"),
        ("size: [321, 200]", "even"),
        ("size: \"big\"", "size is"),
        ("videoQuality: 0", "quality is 1 to 100"),
        ("view: \"iso\"", "view is for stills"),
        ("quality: \"best\"", "unknown quality"),
        ("lightsFollowCamera: 1", "true or false"),
        ("size: [320, 200]", "no parts"),
    ] {
        let js = format!("return cad.renderVideo({{ camera: [{{ {ok} }}], {film} }})");
        let e = run(dir.path(), &registry, &js).await.expect_err(film);
        assert!(
            e.contains("renderVideo: ") && e.contains(want),
            "{film}: {e}"
        );
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(feature = "gpu")]
mod exports {
    use super::*;
    use crate::jobs::jobs;

    /// Three boxes, and a move past them. `OUT` is the test's folder.
    fn scene(dir: &Path) -> String {
        let out = serde_json::to_string(&dir.to_string_lossy()).unwrap();
        format!(
            "const OUT = {out};
            const box = (x, y, h) => cad.extrude([[x, y], [x + 400, y], [x + 400, y + 400], [x, y + 400]], {{ distance: h }});
            if (!cad.parts().length) {{ box(0, 0, 300); box(900, 200, 800); box(200, 1000, 500); }}
            const camera = (t) => ({{ eye: [-1500 + 900 * t, -1800, 900], target: [500, 500, 300], fov: 45 }});
            const film = {{ camera, duration: 0.5, fps: 12, size: [160, 96], ground: true }};\n"
        )
    }

    async fn ended(job: &Value) -> Value {
        for _ in 0..3000 {
            let now = jobs().call("job", job).unwrap();
            if !["queued", "running"].contains(&now["state"].as_str().unwrap()) {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the job does not end: {job}");
    }

    /// Every file under `dir`, hidden ones too.
    fn files(dir: &Path) -> Vec<String> {
        let mut all = Vec::new();
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() {
                all.extend(files(&e.path()).into_iter().map(|f| format!("{name}/{f}")));
                if files(&e.path()).is_empty() {
                    all.push(format!("{name}/"));
                }
            } else {
                all.push(name);
            }
        }
        all.sort();
        all
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_frames_are_the_stills_and_exports_repeat_to_the_byte() {
        if !renders_3d() {
            return;
        }
        let (dir, registry) = registry();
        let js = scene(dir.path())
            + r#"
            const a = cad.renderVideo({ ...film, out: OUT + "/a/film.mp4", pngs: OUT + "/a/frames", lightsFollowCamera: true });
            const b = cad.renderVideo({ ...film, out: OUT + "/b.mp4", pngs: OUT + "/b", lightsFollowCamera: true });
            const c = cad.renderVideo({ ...film, out: false, pngs: OUT + "/c" });
            const d = cad.renderVideo({ ...film, out: false, pngs: OUT + "/d", blur: { samples: 4, shutter: 1 } });
            const { ground, size } = film;
            for (const i of [0, 5]) {
              cad.render({ mode: "3d", ground, size, camera: camera(i / 12), out: `${OUT}/still-${i}.png` });
            }
            // The films are of the parts as they were.
            cad.remove3d(cad.parts()[1].id);
            return [a, b, c, d];"#;
        let started = run(dir.path(), &registry, &js).await.unwrap();
        let mut done = Vec::new();
        for job in started.as_array().unwrap() {
            assert_eq!((&job["kind"], &job["total"]), (&json!("video"), &json!(6)));
            done.push(ended(job).await);
        }
        for j in &done {
            assert_eq!(
                (&j["state"], &j["done"]),
                (&json!("done"), &json!(6)),
                "{j}"
            );
            assert_eq!(j["result"]["duration"], 0.5, "{j}");
            assert_eq!(j["result"]["parts"], 3, "{j}");
        }
        let read = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
        assert_eq!(done[0]["result"]["bytes"], read("a/film.mp4").len());
        assert!(read("a/film.mp4") == read("b.mp4"), "two exports differ");
        for i in 0..6 {
            let (a, b) = (format!("a/frames/{i:05}.png"), format!("b/{i:05}.png"));
            assert!(read(&a) == read(&b), "frame {i} differs");
        }
        // A frame is the still of its camera, light included when that turns
        // with the camera.
        assert!(read("still-0.png") == read("a/frames/00000.png"));
        assert!(read("still-5.png") == read("a/frames/00005.png"));
        // By default the light stays where the first frame has it.
        assert!(read("still-0.png") == read("c/00000.png"));
        assert!(read("still-5.png") != read("c/00005.png"));
        // Blur is another picture.
        assert!(read("c/00001.png") != read("d/00001.png"));
        // Nothing unfinished is left.
        let left = files(dir.path());
        assert!(left.iter().all(|f| !f.contains(".part")), "{left:?}");
        assert_eq!(left.len(), 4 * 6 + 2 + 2, "{left:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_or_failed_film_leaves_nothing() {
        if !renders_3d() {
            return;
        }
        let (dir, registry) = registry();
        std::fs::write(dir.path().join("keep.mp4"), "an earlier film").unwrap();
        let js = scene(dir.path())
            + r#"return [
              cad.renderVideo({ ...film, duration: 500, out: OUT + "/keep.mp4", pngs: OUT + "/p" }),
              cad.renderVideo({ ...film, out: OUT + "/q.mp4" }),
            ];"#;
        let started = run(dir.path(), &registry, &js).await.unwrap();
        let (long, waiting) = (&started[0], &started[1]);
        loop {
            let now = jobs().call("job", long).unwrap();
            assert!(now["failure"].is_null(), "{now}");
            if now["state"] == "running" && now["done"].as_u64() > Some(0) {
                assert!(now["remaining"].as_f64() > Some(0.0), "{now}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // While it runs, from a script.
        let id = long["job"].as_str().unwrap();
        let other = waiting["job"].as_str().unwrap();
        let js = format!(
            "const j = cad.jobs; j.cancel({other:?}); j.cancel({{ job: {id:?} }});
             return j.list().jobs.map((x) => x.job);"
        );
        let listed = run(dir.path(), &registry, &js).await.unwrap();
        assert!(listed.as_array().unwrap().contains(&json!(id)), "{listed}");
        assert_eq!(ended(long).await["state"], "cancelled");
        assert_eq!(ended(waiting).await["state"], "cancelled");
        assert_eq!(files(dir.path()), ["keep.mp4", "p/"]);
        let kept = std::fs::read(dir.path().join("keep.mp4")).unwrap();
        assert_eq!(kept, b"an earlier film");

        // A folder where the file should go: the last step fails.
        std::fs::create_dir(dir.path().join("taken.mp4")).unwrap();
        let js =
            scene(dir.path()) + r#"return cad.renderVideo({ ...film, out: OUT + "/taken.mp4" })"#;
        let job = ended(&run(dir.path(), &registry, &js).await.unwrap()).await;
        assert_eq!(job["state"], "failed");
        assert!(
            job["failure"].as_str().unwrap().contains("taken.mp4"),
            "{job}"
        );
        assert_eq!(files(dir.path()), ["keep.mp4", "p/", "taken.mp4/"]);
    }
}
