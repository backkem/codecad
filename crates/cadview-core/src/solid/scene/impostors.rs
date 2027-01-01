//! Impostor levels: a far level of an object as an image of its detailed one.

use std::cell::LazyCell;

use serde_json::Value;

use crate::dispatch_3d::select_parts_value;
use crate::document::Document;
use crate::scene3d::box_center;
use crate::solid::kernel::Aabb3;
use crate::solid::types::Point3;
use crate::solid::Part;

use super::{parts_box, parts_by_id};

/// Pixels high of an impostor's image unless it says (`{impostor:
/// {pixels}}`).
pub const IMPOSTOR_PIXELS: u32 = 256;

/// One impostor card a shell renders: a far level of an object made from
/// its detailed level. The shell draws `options` (a 3D `cad.render`
/// options object: the detailed level's parts alone, from the front,
/// orthographic, framed to their box) at `pixels`, once on black and once
/// on white, takes the alpha from the difference, keeps the image as
/// `name` (`Document::add_image`) and passes [`with_impostor_cards`]'s
/// options on.
#[derive(Debug, Clone, PartialEq)]
pub struct ImpostorJob {
    /// Which `lods` entry and level.
    pub group: usize,
    pub level: usize,
    pub options: Value,
    pub pixels: (u32, u32),
    /// The card's width and height (mm): the box's x and z extents.
    pub size: [f64; 2],
    /// The middle of the card's bottom edge: the box's centre at its
    /// bottom.
    pub base: Point3,
    /// The image's name: a hash of what it shows, so a shell renders each
    /// once and a bake carries it.
    pub name: String,
}

/// The parts an impostor at `levels[l]` is made from: the selector of the
/// first level with parts (`select`; the most detailed).
pub(super) fn impostor_source<'v>(
    levels: &'v [Value],
    l: usize,
    what: &str,
) -> Result<&'v Value, String> {
    levels[..l]
        .iter()
        .find_map(|v| v.get("select"))
        .ok_or_else(|| format!("{what}: an impostor needs a level with parts before it"))
}

/// The impostor levels of the `lods` option (`{impostor: true | {pixels},
/// upTo?}`), each made from the object's first level with parts.
pub fn impostor_jobs(doc: &Document, o: &Value) -> Result<Vec<ImpostorJob>, String> {
    let Some(Value::Array(groups)) = o.get("lods") else {
        return Ok(Vec::new());
    };
    let mut jobs = Vec::new();
    // Made only when there is an impostor.
    let by_id = LazyCell::new(|| parts_by_id(doc));
    for (g, group) in groups.iter().enumerate() {
        let Some(Value::Array(levels)) = group.get("levels") else {
            continue;
        };
        for (l, level) in levels.iter().enumerate() {
            let Some(imp) = level.get("impostor") else {
                continue;
            };
            let what = format!("lods[{g}].levels[{l}]");
            let pixels = impostor_pixels(imp, &what)?;
            let sel = impostor_source(levels, l, &what)?;
            let ids = select_parts_value(doc, sel).map_err(|e| format!("{what}: {e}"))?;
            let parts: Vec<&Part> = ids.iter().filter_map(|id| by_id.get(id).copied()).collect();
            let b = parts_box(doc, doc.solids.get()?, &parts)
                .map_err(|e| format!("{what}: {e}"))?
                .ok_or_else(|| format!("{what}: the impostor's source level has no parts"))?;
            jobs.push(impostor_job(o, sel, &b, pixels, (g, l)));
        }
    }
    Ok(jobs)
}

fn impostor_pixels(imp: &Value, what: &str) -> Result<u32, String> {
    match imp {
        Value::Bool(true) => Ok(IMPOSTOR_PIXELS),
        Value::Object(m) => match m.get("pixels") {
            None | Some(Value::Null) => Ok(IMPOSTOR_PIXELS),
            Some(v) => v
                .as_u64()
                .filter(|p| (16..=1024).contains(p))
                .map(|p| p as u32)
                .ok_or_else(|| format!("{what}: impostor pixels is 16 to 1024")),
        },
        _ => Err(format!("{what}: impostor is true or {{pixels}}")),
    }
}

/// The job for the level `at` (group, level): the parts `sel` picks, whose
/// box is `b`, in the look of `o`, seen square from the front.
fn impostor_job(
    o: &Value,
    sel: &Value,
    b: &Aabb3,
    pixels: u32,
    (group, level): (usize, usize),
) -> ImpostorJob {
    let (dx, dz) = ((b.max.x - b.min.x).max(1e-6), (b.max.z - b.min.z).max(1e-6));
    let c = box_center(b);
    let w = ((pixels as f64 * dx / dz).round() as u32).clamp(1, 2048);
    let mut opts = o.as_object().cloned().unwrap_or_default();
    for k in [
        "lods",
        "cards",
        "ground",
        "camera",
        "view",
        "projection",
        "clip",
        "clipMode",
        "explode",
        "background",
        "fit",
        "lights",
        "portals",
        "size",
        "out",
        "quality",
        "spp",
    ] {
        opts.remove(k);
    }
    let reach = (b.max.y - b.min.y).max(dx).max(dz);
    opts.insert("select".into(), sel.clone());
    opts.insert("edges".into(), Value::Bool(false));
    opts.insert("lod".into(), Value::Bool(false));
    opts.insert("cull".into(), Value::Bool(false));
    opts.insert(
        "camera".into(),
        serde_json::json!({
            "eye": [c.x, c.y - 2.0 * reach, c.z],
            "target": [c.x, c.y, c.z],
            "height": dz,
        }),
    );
    let options = Value::Object(opts);
    let name = format!(
        "impostor-{:016x}.png",
        fnv1a(format!("{options}{w}x{pixels}").as_bytes())
    );
    ImpostorJob {
        group,
        level,
        options,
        pixels: (w, pixels),
        size: [dx, dz],
        base: Point3::new(c.x, c.y, b.min.z),
        name,
    }
}

/// `o` with each of `jobs`' impostor levels made into its card: `{cards:
/// {texture: name, size, points: [base], facing: "camera-y"}, upTo}`.
pub fn with_impostor_cards(o: &Value, jobs: &[ImpostorJob]) -> Value {
    let mut out = o.clone();
    for j in jobs {
        let Some(level) = out
            .get_mut("lods")
            .and_then(|g| g.get_mut(j.group))
            .and_then(|g| g.get_mut("levels"))
            .and_then(|l| l.get_mut(j.level))
        else {
            continue;
        };
        let up_to = level.get("upTo").cloned();
        let mut card = serde_json::json!({
            "cards": {
                "texture": j.name,
                "size": j.size,
                "points": [[j.base.x, j.base.y, j.base.z]],
                "facing": "camera-y",
            }
        });
        if let Some(u) = up_to {
            card["upTo"] = u;
        }
        *level = card;
    }
    out
}

/// 64-bit FNV-1a: a hash that stays the same across builds.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}
