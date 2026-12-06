//! Where a 3D render's time goes, stage by stage, for a prebaked scene
//! (`cad.bake3d`'s file): load, scene build (boxes, meshes), frame build
//! (bounds, silhouette edges), raster upload and shots, path tracer
//! hierarchies, upload and samples, and how much geometry instances share.
//! The scene is built by the same core code the browser's 3D view runs.
//!
//! ```text
//! cargo run -p cadview-render3d --release --example profile -- scene.bake3d \
//!     [--size 960x640] [--spp 4] [--shots 3] [--no-trace]
//! ```

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use cadview_core::scene3d::{build_frame, Frame3d, Projection, Scene3d};
use cadview_core::solid::baked::Baked;
use cadview_render3d::raster::RasterRenderer;
use cadview_render3d::trace::{PathTracer, TraceSettings};
use cadview_render3d::{render_frame_rgba, Gpu, Renderer3d};

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        return Err(
            "usage: profile <scene.bake3d> [--size WxH] [--spp n] [--shots n] [--no-trace] [--out dir]".into(),
        );
    };
    let (mut size, mut spp, mut shots, mut trace) = ((960u32, 640u32), 4u32, 3u32, true);
    let mut out: Option<std::path::PathBuf> = None;
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        let mut val = || rest.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--size" => {
                let [sw, sh] = cadview_render::parse_size(&val()?)?;
                size = (sw, sh);
            }
            "--spp" => spp = val()?.parse().map_err(|e| format!("--spp: {e}"))?,
            "--shots" => shots = val()?.parse().map_err(|e| format!("--shots: {e}"))?,
            "--no-trace" => trace = false,
            "--out" => out = Some(val()?.into()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    let (w, h) = size;

    // Load.
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let t = Instant::now();
    let baked = Baked::from_bytes(&bytes)?;
    let doc = baked.document();
    println!(
        "load            {:9.1} ms  ({:.1} MiB file)",
        ms(t),
        mib(bytes.len())
    );

    // Scene, twice: the first build fills the evaluation cache (render
    // meshes from the baked triangles), the second runs on a warm cache.
    let mut scene: Option<Scene3d> = None;
    for pass in ["cold", "warm"] {
        let t = Instant::now();
        let built = cadview_core::solid::scene::parts_scene(&doc, &baked.options, size)?;
        println!(
            "parts_scene {pass}{:9.1} ms  ({} parts, {} placed triangles, chord {} mm)",
            ms(t),
            built.parts,
            built.triangles,
            built.chord
        );
        scene = Some(built.scene);
    }
    let mut scene = scene.expect("built");

    // The warm build's parts: id lookups, boxes and meshes (cache hits).
    let solids = doc.solids.get()?;
    let t = Instant::now();
    let found = doc
        .parts
        .iter()
        .filter(|p| doc.part(p.id).is_some())
        .count();
    println!(
        "  part lookups  {:9.1} ms  ({found} Document::part calls)",
        ms(t)
    );
    let t = Instant::now();
    for p in &doc.parts {
        let def = &doc.part_defs[&p.def];
        solids
            .bbox(&doc.part_defs, def, &p.placement)
            .map_err(|e| e.to_string())?;
    }
    println!("  boxes         {:9.1} ms", ms(t));
    let chord = baked.chord;
    let t = Instant::now();
    for p in &doc.parts {
        let def = &doc.part_defs[&p.def];
        solids
            .render_mesh(&doc.part_defs, def, chord)
            .map_err(|e| e.to_string())?;
    }
    println!("  meshes        {:9.1} ms", ms(t));

    // What instances share.
    let mut seen = HashSet::new();
    let (mut uniq_tris, mut uniq_verts, mut placed_tris, mut placed_verts) = (0, 0, 0, 0);
    let (mut sharp, mut smooth) = (0usize, 0usize);
    for it in &scene.items {
        placed_tris += it.mesh.triangles.len();
        placed_verts += it.mesh.positions.len();
        if seen.insert(Arc::as_ptr(&it.mesh)) {
            uniq_tris += it.mesh.triangles.len();
            uniq_verts += it.mesh.positions.len();
            sharp += it.mesh.sharp_edges.len();
            smooth += it.mesh.smooth_edges.len();
        }
    }
    println!(
        "sharing         {} items, {} distinct meshes; triangles {} placed / {} distinct ({:.1}x); vertices {} / {}",
        scene.items.len(),
        seen.len(),
        placed_tris,
        uniq_tris,
        placed_tris as f64 / uniq_tris.max(1) as f64,
        placed_verts,
        uniq_verts
    );
    println!(
        "edges           {sharp} sharp, {smooth} smooth (silhouette candidates) in distinct meshes"
    );
    println!(
        "buffers         raster {:.1} MiB (24 B/vertex + 12 B/triangle, per distinct mesh); \
         tracer tris {:.1} MiB + normals {:.1} MiB + instances {:.1} MiB",
        mib(uniq_verts * 24 + uniq_tris * 12),
        mib(uniq_tris * 48),
        mib(uniq_verts * 16),
        mib(scene.items.len() * 144),
    );

    // Automatic levels of detail (parts_scene made them; once more to time).
    let t = Instant::now();
    let mut relod = scene.clone();
    relod.prepare_lods();
    let with_levels = relod.mesh_lods.iter().flatten().count();
    let mut lseen = HashSet::new();
    let (mut lmeshes, mut ltris) = (0usize, 0usize);
    for l in relod.mesh_lods.iter().flatten() {
        if lseen.insert(Arc::as_ptr(l)) {
            lmeshes += l.levels.len();
            ltris += l
                .levels
                .iter()
                .map(|(_, m)| m.triangles.len())
                .sum::<usize>();
        }
    }
    println!(
        "prepare_lods    {:9.1} ms  (uncached, without a kernel; {with_levels} items with levels; {} meshes with levels, {lmeshes} level meshes, {ltris} triangles)",
        ms(t),
        lseen.len()
    );
    drop(relod);

    // Frame: bounds over every placed vertex, the camera fit, silhouettes.
    let t = Instant::now();
    let _ = scene.bounds();
    println!("scene.bounds    {:9.1} ms", ms(t));
    let t = Instant::now();
    scene.fit_camera(w as f64 / h as f64);
    println!("fit_camera      {:9.1} ms", ms(t));
    let t = Instant::now();
    let frame = build_frame(&scene, w, h);
    let edges: usize = frame.items.iter().map(|i| i.edges.len()).sum();
    println!("build_frame     {:9.1} ms  ({edges} edges drawn)", ms(t));
    let mut no_edges = scene.clone();
    no_edges.edges = None;
    let t = Instant::now();
    let _ = build_frame(&no_edges, w, h);
    println!("  without edges {:9.1} ms", ms(t));

    // The whole headless working shot as cad.render runs it after the
    // scene: scene copy, fit, frame, raster, read back, PNG.
    let opts = cadview_render3d::RenderOptions3d {
        size: [w, h],
        fit: false,
        ..Default::default()
    };
    for k in 0..2 {
        let t = Instant::now();
        let r = cadview_render3d::render_png(&scene, &opts).map_err(|e| e.to_string())?;
        println!(
            "render_png {k}    {:9.1} ms  (of it PNG encode {:.1} ms, {:.1} MiB)",
            ms(t),
            r.png_ms,
            mib(r.png.len())
        );
    }

    cadview_render::gpu::with_shared(|r| -> Result<(), String> {
        let ctx = r.context();
        println!("adapter         {}", r.adapter());
        let gpu = Gpu {
            device: &ctx.device,
            queue: &ctx.queue,
        };
        let t = Instant::now();
        let mut raster = RasterRenderer::new(gpu.device);
        println!("raster new      {:9.1} ms", ms(t));
        for k in 0..shots {
            let t = Instant::now();
            let frame: Frame3d<'_> = build_frame(&scene, w, h);
            let fms = ms(t);
            render_frame_rgba(gpu, &mut raster, &frame).map_err(|e| e.to_string())?;
            println!(
                "raster shot {k}   {:9.1} ms  (frame {fms:.1} ms; {} meshes cached)",
                ms(t),
                raster.cached_meshes()
            );
        }
        // Levels of detail and culling from three cameras: the fit view,
        // a walk through at eye height, and a close look at one corner.
        let b = scene.bounds().ok_or("empty scene")?;
        let diag = b.min.distance(b.max);
        let centre = cadview_core::solid::types::Point3::new(
            0.5 * (b.min.x + b.max.x),
            0.5 * (b.min.y + b.max.y),
            1000.0f64.min(b.max.z),
        );
        let mut walk = scene.camera;
        walk.projection = Projection::Perspective;
        walk.target = centre;
        walk.distance = 0.25 * diag;
        walk.pitch = 8f64.to_radians();
        let mut close = walk;
        close.target = cadview_core::solid::types::Point3::new(
            b.min.x + 0.3 * (b.max.x - b.min.x),
            b.min.y + 0.3 * (b.max.y - b.min.y),
            500.0f64.min(b.max.z),
        );
        close.distance = 0.05 * diag;
        close.pitch = 25f64.to_radians();
        for (name, cam) in [("fit", scene.camera), ("walk", walk), ("close", close)] {
            for (mode, lod, cull) in [
                ("full", false, false),
                ("cull", false, true),
                ("lod", true, false),
                ("both", true, true),
            ] {
                let mut sc = scene.clone();
                sc.camera = cam;
                sc.cull = cull;
                if !lod {
                    sc.mesh_lods.clear();
                }
                // One shot to warm the mesh cache, then the timed one.
                let frame = build_frame(&sc, w, h);
                render_frame_rgba(gpu, &mut raster, &frame).map_err(|e| e.to_string())?;
                let t = Instant::now();
                let frame = build_frame(&sc, w, h);
                let fms = ms(t);
                let px = render_frame_rgba(gpu, &mut raster, &frame).map_err(|e| e.to_string())?;
                let f = frame.stats;
                println!(
                    "view {name:5} {mode:4} {:9.1} ms  (frame {fms:.1} ms; drawn {} of {} triangles; \
                     outside {} items -{} tris, small {} -{}, coarser {} -{}; {} edges)",
                    ms(t),
                    f.triangles_drawn,
                    f.triangles_full,
                    f.outside,
                    f.saved_outside,
                    f.small,
                    f.saved_small,
                    f.coarser,
                    f.saved_lod,
                    frame.items.iter().map(|i| i.edges.len()).sum::<usize>(),
                );
                if let Some(dir) = &out {
                    let png = cadview_render::encode_png(&px, w, h)?;
                    std::fs::write(dir.join(format!("{name}-{mode}.png")), png)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        if !trace {
            return Ok(());
        }
        let t = Instant::now();
        let mut tracer = PathTracer::new(gpu.device);
        println!("tracer new      {:9.1} ms", ms(t));
        for (k, s) in [(0, spp), (1, spp), (2, 2 * spp)] {
            tracer.set_settings(TraceSettings {
                spp: s,
                ..TraceSettings::default()
            });
            tracer.reset();
            // The second and third shots move the camera a little: what an
            // orbit costs (hierarchies cached, scene buffers rebuilt).
            let mut sc = scene.clone();
            if k > 0 {
                sc.camera.yaw += 0.03 * k as f64;
            }
            let t = Instant::now();
            let frame = build_frame(&sc, w, h);
            render_frame_rgba(gpu, &mut tracer, &frame).map_err(|e| e.to_string())?;
            let st = tracer.stats();
            println!(
                "trace shot {k}    {:9.1} ms  ({} spp: bvh {:.1} ms ({} built), upload {:.1} ms, \
                 trace {:.1} ms = {:.1} ms/spp; {} instances, {} triangles)",
                ms(t),
                st.samples,
                st.bvh_ms,
                st.meshes_built,
                st.upload_ms,
                st.trace_ms,
                st.trace_ms / st.samples.max(1) as f64,
                st.instances,
                st.triangles
            );
        }
        Ok(())
    })??;
    Ok(())
}
