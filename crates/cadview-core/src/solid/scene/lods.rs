//! The `lods` render option: objects with authored levels of detail.

use std::collections::HashMap;

use serde_json::Value;

use crate::dispatch_3d::select_parts_value;
use crate::document::Document;
use crate::scene3d::{bounds_of, box_center, LodGroup, Scene3d};
use crate::types::EntityId;

use super::cards::add_cards_entry;
use super::impostors::impostor_source;
use super::textures::Textures;

/// The parts a render draws, and the scene item of each.
pub(super) struct DrawnParts<'a> {
    pub(super) doc: &'a Document,
    pub(super) items: HashMap<EntityId, usize>,
}

impl DrawnParts<'_> {
    /// The items of the parts a selector picks, less those not drawn.
    fn select(&self, sel: &Value) -> Result<Vec<usize>, String> {
        let ids = select_parts_value(self.doc, sel)?;
        Ok(ids
            .iter()
            .filter_map(|id| self.items.get(id).copied())
            .collect())
    }
}

/// The `lods` render option: objects with levels of detail, each
/// `{levels: [{select, upTo?} | {cards, upTo?}, ...]}`, nearest level
/// first. A level is drawn while the camera is up to `upTo` mm from the
/// object (the centre of its first level's box) and beyond the level
/// before; the last level without `upTo` reaches to any distance, with it
/// the object is not drawn beyond. A level's parts are those of `select`
/// (a part selector) that the render draws; its cards are one `cards`
/// entry, counted into `cards`.
pub(super) fn add_lods(
    scene: &mut Scene3d,
    o: &Value,
    parts: &DrawnParts<'_>,
    tex: &mut Textures<'_>,
    cards: &mut usize,
) -> Result<(), String> {
    let groups = match o.get("lods") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("lods is a list of {levels: [...]} (see cad.lod)".into()),
    };
    for (g, group) in groups.iter().enumerate() {
        let what = format!("lods[{g}]");
        let levels = match group.get("levels") {
            Some(Value::Array(l)) if !l.is_empty() => l,
            _ => return Err(format!("{what}: levels is a non-empty list")),
        };
        let mut out: Vec<(Vec<usize>, f64)> = Vec::new();
        for l in 0..levels.len() {
            let what = format!("{what}.levels[{l}]");
            let before = out.last().map_or(0.0, |l| l.1);
            let up_to = up_to(levels, l, before, &what)?;
            let items = level_items(scene, levels, l, &what, parts, tex, cards)?;
            out.push((items, up_to));
        }
        if out.last().is_some_and(|l| l.1.is_finite()) {
            // Beyond the last level: nothing.
            out.push((Vec::new(), f64::INFINITY));
        }
        // The object's centre: its first level's box (the first level with
        // items, if the first has none).
        let boxes: Vec<_> = out
            .iter()
            .find(|l| !l.0.is_empty())
            .map(|l| l.0.iter().filter_map(|&i| scene.item_bounds(i)).collect())
            .unwrap_or_default();
        let Some(b) = bounds_of(boxes.iter().flat_map(|b| [b.min, b.max])) else {
            continue;
        };
        scene.lod_groups.push(LodGroup {
            centre: box_center(&b),
            levels: out,
        });
    }
    Ok(())
}

/// The distance level `l` reaches, after checking the level's keys.
/// `before`: the level before's.
pub(super) fn up_to(levels: &[Value], l: usize, before: f64, what: &str) -> Result<f64, String> {
    let Value::Object(m) = &levels[l] else {
        return Err(format!("{what} is {{select, upTo?}} or {{cards, upTo?}}"));
    };
    if let Some(k) = m
        .keys()
        .find(|k| !["select", "cards", "impostor", "upTo"].contains(&k.as_str()))
    {
        return Err(format!(
            "{what}: unknown key '{k}' (select, cards, impostor, upTo)"
        ));
    }
    match m.get("upTo") {
        None | Some(Value::Null) if l + 1 == levels.len() => Ok(f64::INFINITY),
        None | Some(Value::Null) => Err(format!(
            "{what}: upTo (mm) is needed on all levels but the last"
        )),
        Some(v) => v
            .as_f64()
            .filter(|d| d.is_finite() && *d > before)
            .ok_or_else(|| {
                format!("{what}: upTo is a distance in mm, larger than the level before's")
            }),
    }
}

/// The items of level `l`, its cards added to the scene.
fn level_items(
    scene: &mut Scene3d,
    levels: &[Value],
    l: usize,
    what: &str,
    parts: &DrawnParts<'_>,
    tex: &mut Textures<'_>,
    cards: &mut usize,
) -> Result<Vec<usize>, String> {
    let level = &levels[l];
    match (
        level.get("select"),
        level.get("cards"),
        level.get("impostor"),
    ) {
        (Some(sel), None, _) => parts.select(sel).map_err(|e| format!("{what}.select: {e}")),
        (None, Some(c), None) => {
            Ok(add_cards_entry(scene, c, &format!("{what}.cards"), tex, cards)?.collect())
        }
        // An impostor a shell has not made into a card (one that renders
        // does, see impostor_jobs): its source level's parts.
        (None, None, Some(_)) => {
            let sel = impostor_source(levels, l, what)?;
            parts.select(sel).map_err(|e| format!("{what}: {e}"))
        }
        _ => Err(format!("{what} has one of select, cards or impostor")),
    }
}
