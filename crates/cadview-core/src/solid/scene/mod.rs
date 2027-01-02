//! The document's parts as a [`Scene3d`]: the 3D branch of `cad.render`.
//!
//! Every decision about what a part render shows is made here, in core,
//! from the render options a script passes (the same JSON object as the 2D
//! `cad.render`): which parts, their colours, the tessellation tolerance,
//! the view, edges, depth cues, cutaways and exploded views. Meshes come
//! from the document's evaluator (`Document::solids`), so this code links
//! no kernel; a shell only hands the scene to a backend
//! (`cadview-render3d`).
//!
//! Colours are a render option, not part data: by default each part gets
//! the next palette colour; `colorBy: "def"` gives the parts of one
//! definition one colour; `colorBy: {attr: "key"}` gives parts with equal
//! values of that attribute one colour, and a value written `"#rrggbb"` is
//! used as the colour itself. The core gives the attribute no meaning
//! beyond this option.
//!
//! Materials work the same way: `materials: {attr, map, default}` maps the
//! values of one attribute to physical parameters (colour, metallic,
//! roughness, transmission, index of refraction, emission, clear coat, a
//! procedural pattern). The names in the map are the script's; the core
//! sees only numbers. `environment` (a studio or sky dome with a sun) and
//! `exposure` (stops) light the presentation render.
//!
//! This file builds the scene; each option is read in the file that owns it.

mod cards;
mod colors;
mod impostors;
mod lighting;
mod lods;
mod look;
mod materials;
mod textures;
mod values;
mod view;

pub use cards::{cards_entry, CardsEntry, MAX_CARDS};
pub use impostors::{impostor_jobs, with_impostor_cards, ImpostorJob, IMPOSTOR_PIXELS};
pub use textures::{texture_names, Textures};
pub use view::{camera_path, DEFAULT_FPS};

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::dispatch_3d::select_parts_value;
use crate::document::Document;
use crate::scene3d::{union_box, Material, MeshLods, Scene3d};
use crate::solid::eval::Solids;
use crate::solid::kernel::Aabb3;
use crate::solid::part::part_key;
use crate::solid::Part;
use crate::types::EntityId;

use cards::add_cards;
use colors::ColorBy;
use lighting::{environment, lights_option, portals_option};
use lods::{add_lods, DrawnParts};
use look::{apply_look, switch};
use materials::MaterialMap;
use view::{camera_or_view, clip_mode, clip_planes, explode, fit_option};

/// Margin the camera fit leaves around the scene (the 2D renderer's).
const FIT_SPAN: f64 = 1.2;

/// A scene of parts and what went into it.
#[derive(Debug, Clone)]
pub struct PartsScene {
    pub scene: Scene3d,
    /// Parts drawn.
    pub parts: usize,
    /// Cards drawn (the `cards` option).
    pub cards: usize,
    /// Images the options name that the document has not loaded: drawn
    /// without them (a shell that reads files loads them first, so for it
    /// this is empty).
    pub missing_images: Vec<String>,
    /// Triangles over all drawn parts.
    pub triangles: usize,
    /// Tessellation chord (mm).
    pub chord: f64,
    /// The kernel that tessellated.
    pub kernel: String,
    /// Fit the camera to the scene before drawing: true for a named view,
    /// false when the options place the camera themselves (`camera`).
    pub fit: bool,
}

/// Is this `cad.render` call a 3D one? `mode: "3d" | "2d"` decides; without
/// it a `view` option means 3D, and so does a document that has parts and
/// no 2D entities.
pub fn wants_3d(doc: &Document, o: &Value) -> Result<bool, String> {
    match o.get("mode").and_then(Value::as_str) {
        Some("3d") => Ok(true),
        Some("2d") => Ok(false),
        Some(other) => Err(format!("mode is \"2d\" or \"3d\", got '{other}'")),
        None if o.get("mode").is_some_and(|m| !m.is_null()) => {
            Err("mode is \"2d\" or \"3d\"".into())
        }
        None => Ok(o.get("view").is_some_and(|v| !v.is_null())
            || (!doc.parts.is_empty() && doc.entities.is_empty())),
    }
}

/// The chord (mm) for an image of `pixels` (the shorter side) showing a
/// scene whose box has diagonal `diag`: a quarter pixel, rounded down to a
/// power of two between 2^-7 and 2 mm, so nearby sizes share a cached mesh.
pub fn auto_chord(diag: f64, pixels: u32) -> f64 {
    let per_px = diag.max(1e-9) * FIT_SPAN / pixels.max(1) as f64;
    let c = 0.25 * per_px;
    2f64.powi(c.log2().floor() as i32).clamp(2f64.powi(-7), 2.0)
}

/// Builds the scene `cad.render` draws for the document's parts, for an
/// image of `pixels` (width, height in device pixels).
pub fn parts_scene(doc: &Document, o: &Value, pixels: (u32, u32)) -> Result<PartsScene, String> {
    let solids = doc.solids.get()?;
    let parts = selected_parts(doc, o)?;
    let chord = chord(doc, solids, o, &parts, pixels)?;
    let color_by = ColorBy::from_options(o)?;
    let (camera, placed) = camera_or_view(o)?;
    let mut scene = Scene3d {
        camera,
        portals: portals_option(o)?,
        lights: lights_option(o)?,
        ..Scene3d::default()
    };

    let mut tex = Textures::new(doc);
    let materials = MaterialMap::from_options(o, &mut tex)?;
    let auto_lod = switch(
        o,
        "lod",
        "lod is true (default: coarser meshes far away) or false",
    )?;
    let colors = color_by.colors(doc);
    for p in &parts {
        let mesh = solids
            .render_mesh(&doc.part_defs, &doc.part_defs[&p.def], chord)
            .map_err(|e| format!("part {}: {e}", part_key(p.id)))?;
        let [r, g, b] = colors[&p.id];
        let base = Material::from_srgb8(r, g, b);
        scene.add_shared(mesh, p.placement, materials.material_of(p, base, &mut tex));
    }
    let triangles = scene.items.iter().map(|i| i.mesh.triangles.len()).sum();
    let drawn = DrawnParts {
        doc,
        items: parts.iter().enumerate().map(|(i, p)| (p.id, i)).collect(),
    };
    let mut cards = add_cards(&mut scene, o, &mut tex)?;

    if let Some(env) = o.get("environment").filter(|v| !v.is_null()) {
        scene.environment = environment(env)?;
    }
    apply_look(&mut scene, o, &mut tex)?;
    scene.clip_planes = clip_planes(o)?;
    scene.clip_mode = clip_mode(o)?;
    explode(&mut scene, o)?;
    // Levels of detail last, on the placements as drawn (exploded).
    add_lods(&mut scene, o, &drawn, &mut tex, &mut cards)?;
    if auto_lod {
        scene.mesh_lods = mesh_lods(doc, solids, &parts, chord, scene.items.len());
    }
    scene.cull = switch(o, "cull", "cull is true (default) or false")?;

    let (textures, missing_images) = tex.finish();
    scene.textures = textures;
    Ok(PartsScene {
        scene,
        cards,
        missing_images,
        parts: parts.len(),
        triangles,
        chord,
        kernel: solids.kernel_name(),
        fit: fit_option(o, placed)?,
    })
}

/// The parts the `select` option picks; an error when it picks none.
fn selected_parts<'a>(doc: &'a Document, o: &Value) -> Result<Vec<&'a Part>, String> {
    let sel = o.get("select").cloned().unwrap_or(Value::Null);
    let ids = select_parts_value(doc, &sel)?;
    if ids.is_empty() {
        return Err("no parts to draw (the document has none, or select picks none)".into());
    }
    let by_id = parts_by_id(doc);
    Ok(ids.iter().map(|id| by_id[id]).collect())
}

/// The document's parts by id, in one pass (`Document::part` is a linear
/// search).
fn parts_by_id(doc: &Document) -> HashMap<EntityId, &Part> {
    doc.parts.iter().map(|p| (p.id, p)).collect()
}

/// The world box of `parts`, or `None` for no parts.
fn parts_box(doc: &Document, solids: &Solids, parts: &[&Part]) -> Result<Option<Aabb3>, String> {
    let mut all: Option<Aabb3> = None;
    for p in parts {
        let b = solids
            .bbox(&doc.part_defs, &doc.part_defs[&p.def], &p.placement)
            .map_err(|e| format!("part {}: {e}", part_key(p.id)))?;
        all = Some(all.map_or(b, |a| union_box(&a, &b)));
    }
    Ok(all)
}

/// The tessellation tolerance: the `chord` option, or one that suits the
/// size of `parts` in the image.
fn chord(
    doc: &Document,
    solids: &Solids,
    o: &Value,
    parts: &[&Part],
    pixels: (u32, u32),
) -> Result<f64, String> {
    let all = parts_box(doc, solids, parts)?.expect("at least one part");
    match o.get("chord") {
        None | Some(Value::Null) => {
            let diag = all.min.distance(all.max);
            Ok(auto_chord(diag, pixels.0.min(pixels.1)))
        }
        Some(v) => v
            .as_f64()
            .filter(|c| c.is_finite() && *c > 0.0)
            .ok_or_else(|| "chord must be a positive number (mm)".into()),
    }
}

/// The automatic levels of detail of a scene's `items` items, which start
/// with the parts. Parts' levels come from the evaluator's cache; cards have
/// none. Levels are an optimisation: a part they fail for is drawn whole.
fn mesh_lods(
    doc: &Document,
    solids: &Solids,
    parts: &[&Part],
    chord: f64,
    items: usize,
) -> Vec<Option<Arc<MeshLods>>> {
    let mut lods: Vec<_> = parts
        .iter()
        .map(|p| {
            solids
                .mesh_lods(&doc.part_defs, &doc.part_defs[&p.def], chord)
                .ok()
                .flatten()
        })
        .collect();
    lods.resize(items, None);
    lods
}

#[cfg(test)]
pub(crate) mod tests {
    /// A small PNG: `w` x `h` pixels of `rgba`.
    pub(crate) fn png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut enc = png::Encoder::new(&mut bytes, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        let data: Vec<u8> = (0..w * h).flat_map(|_| rgba).collect();
        wr.write_image_data(&data).unwrap();
        drop(wr);
        bytes
    }
}
