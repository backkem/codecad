//! Render prebaked 3D scenes (`cad.bake3d`'s file) natively, with no
//! kernel: the reference the browser's 3D view is compared with. The scene
//! is built by the same core code the browser uses (the bake's document and
//! render options through `solid::scene::parts_scene`).
//!
//! ```text
//! cargo run -p cadview-render3d --release --example bake -- scene.bake3d out.png \
//!     [more.bake3d more.png ...] [--size 960x640] \
//!     [--quality working|realtime|presentation] [--spp 64] [--seed 0] [--raw]
//! ```
//!
//! `--set '{"ground": {"color": "#7a9a5a"}}'` replaces render options of the
//! bake. Several scenes in one run share the compiled shaders.

use cadview_core::solid::baked::Baked;
use cadview_render3d::{render_png, Quality, RenderOptions3d};

const USAGE: &str = "usage: bake <scene.bake3d> <out.png> [<scene> <out> ...] [--size WxH] \
    [--quality q] [--spp n] [--seed n] [--raw] [--adaptive t | --no-adaptive] [--set json]";

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = RenderOptions3d::default();
    // As `cad.render`: presentation renders are denoised unless `--raw`;
    // adaptive sampling only with `--adaptive t`.
    let mut raw = false;
    let mut set = serde_json::Map::new();
    let mut paths: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        let mut val = || rest.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--size" => opts.size = cadview_render::parse_size(&val()?)?,
            "--quality" => opts.quality = val()?.parse::<Quality>()?,
            "--spp" => opts.spp = val()?.parse().map_err(|e| format!("--spp: {e}"))?,
            "--seed" => opts.seed = val()?.parse().map_err(|e| format!("--seed: {e}"))?,
            "--raw" => raw = true,
            "--adaptive" => {
                opts.adaptive = val()?.parse().map_err(|e| format!("--adaptive: {e}"))?
            }
            "--set" => set = serde_json::from_str(&val()?).map_err(|e| format!("--set: {e}"))?,
            "--no-adaptive" => opts.adaptive = 0.0,
            o if o.starts_with("--") => return Err(format!("unknown option {o}\n{USAGE}")),
            _ => paths.push(a.clone()),
        }
    }
    if paths.is_empty() || !paths.len().is_multiple_of(2) {
        return Err(USAGE.into());
    }
    opts.denoise = opts.quality == Quality::Presentation && !raw;
    for pair in paths.as_chunks::<2>().0 {
        render(&pair[0], &pair[1], &opts, &set)?;
    }
    Ok(())
}

fn render(
    from: &str,
    to: &str,
    opts: &RenderOptions3d,
    set: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    let bytes = std::fs::read(from).map_err(|e| format!("{from}: {e}"))?;
    let started = std::time::Instant::now();
    let baked = Baked::from_bytes(&bytes)?;
    let doc = baked.document();
    let mut options = baked.options.clone();
    if let Some(o) = options.as_object_mut() {
        o.extend(set.clone());
    }
    let built = cadview_core::solid::scene::parts_scene(&doc, &options, opts.pixel_size())?;
    let load_ms = started.elapsed().as_secs_f64() * 1e3;
    // A camera the options place is used as given.
    let opts = RenderOptions3d {
        fit: built.fit,
        ..opts.clone()
    };
    let r = render_png(&built.scene, &opts).map_err(|e| e.to_string())?;
    std::fs::write(to, &r.png).map_err(|e| format!("{to}: {e}"))?;
    println!(
        "{}: {} parts, {} triangles, chord {} mm; load {load_ms:.1} ms, render {:.1} ms ({}){}",
        to,
        built.parts,
        built.triangles,
        built.chord,
        r.ms,
        r.adapter,
        r.trace
            .map(|t| format!(", {} spp in {:.0} ms", t.samples, t.trace_ms))
            .or(r.realtime.map(|l| format!(
                ", light: {} cells, {} nodes, {:.0} ms cells, {:.0} ms rays",
                l.cells, l.nodes, l.cells_ms, l.links_ms
            )))
            .unwrap_or_default()
    );
    Ok(())
}
