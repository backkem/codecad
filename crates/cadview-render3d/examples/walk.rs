//! Render one prebaked scene from several cameras with one renderer.
//!
//! ```text
//! cargo run -p cadview-render3d --release --example walk -- scene.bake3d out/ \
//!     views.json [--size 480x320] [--quality realtime] [--spp 64]
//! ```
//!
//! `views.json` is a list of `{"name": .., "camera": {"eye": .., "target": ..,
//! "fov": ..}}`. Only the camera differs, so the realtime render traces its
//! light once.

use cadview_core::solid::baked::Baked;
use cadview_core::solid::scene::parts_scene;
use cadview_render3d::{render_png, RenderOptions3d};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [bake, out, views, rest @ ..] = &args[..] else {
        return Err("usage: walk <scene.bake3d> <dir> <views.json> [options]".into());
    };
    let mut opts = RenderOptions3d {
        size: [480, 320],
        quality: "realtime".parse()?,
        fit: false,
        ..RenderOptions3d::default()
    };
    for p in rest.chunks(2) {
        let [name, value] = p else {
            return Err(format!("{} needs a value", p[0]));
        };
        match name.as_str() {
            "--size" => opts.size = cadview_render::parse_size(value)?,
            "--quality" => opts.quality = value.parse()?,
            "--spp" => opts.spp = value.parse().map_err(|e| format!("--spp: {e}"))?,
            other => return Err(format!("unknown option {other}")),
        }
    }
    let bytes = std::fs::read(bake).map_err(|e| format!("{bake}: {e}"))?;
    let baked = Baked::from_bytes(&bytes)?;
    let doc = baked.document();
    let views = std::fs::read(views).map_err(|e| format!("{views}: {e}"))?;
    let views: Vec<serde_json::Value> =
        serde_json::from_slice(&views).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut scene = None;
    for v in &views {
        let mut options = baked.options.clone();
        options["camera"] = v["camera"].clone();
        let built = parts_scene(&doc, &options, opts.pixel_size())?;
        // The first view's meshes, so that the renderer knows them again.
        let camera = built.scene.camera;
        let scene = scene.get_or_insert(built.scene);
        scene.camera = camera;
        let r = render_png(scene, &opts).map_err(|e| e.to_string())?;
        let name = v["name"].as_str().ok_or("a view needs a name")?;
        std::fs::write(format!("{out}/{name}.png"), &r.png).map_err(|e| e.to_string())?;
        println!("{name}: {:.1} ms {:?}", r.ms, r.realtime);
    }
    Ok(())
}
