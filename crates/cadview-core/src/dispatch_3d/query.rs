//! Reading parts: lists, one part, a definition's tree, projected views,
//! and what `describe` and a DWG save say about parts.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::args::{parse, part_id_of, select_parts, PartSel};
use super::defs::part_json;
use super::R;
use crate::document::Document;
use crate::solid::part::{def_key, parse_def_id, parse_part_id, part_key, tool_defs};

/// `parts({...selector, geometry?})`: every part the selector picks.
/// `geometry` (default true) adds box, volume and centroid and needs a
/// kernel; `geometry: false` lists ids, definitions, placements and
/// attributes in any build.
pub(super) fn parts(doc: &mut Document, args: &str) -> R {
    let mut o = parse(args)?;
    let geometry = match o.as_object_mut().and_then(|m| m.remove("geometry")) {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => b,
        Some(_) => return Err("parts: geometry must be a boolean".into()),
    };
    if geometry {
        doc.solids
            .get()
            .map_err(|e| format!("parts: {e} (pass geometry: false to list parts without it)"))?;
    }
    let sel_v = match &o {
        Value::Object(m) if m.is_empty() => Value::Null,
        other => other.clone(),
    };
    let ids = select_parts(doc, &PartSel::parse(&sel_v)?).map_err(|e| format!("parts: {e}"))?;
    let out = ids
        .iter()
        .map(|id| part_json(doc, doc.part(*id).expect("selected"), geometry))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("parts: {e}"))?;
    Ok(Value::Array(out).to_string())
}

pub(super) fn part(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let id = part_id_of(o.get("id").ok_or("part: id is required")?)?;
    let p = doc
        .part(id)
        .ok_or_else(|| format!("part {} not found", part_key(id)))?;
    let geometry = o.get("geometry").and_then(Value::as_bool).unwrap_or(true);
    Ok(part_json(doc, p, geometry)
        .map_err(|e| format!("part: {e}"))?
        .to_string())
}

/// The whole feature tree of a definition (by `d_` id, or a part's).
pub(super) fn part_def(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let v = o
        .get("def")
        .or_else(|| o.get("id"))
        .ok_or("partDef: def is required")?;
    let s = v
        .as_str()
        .or_else(|| v.get("id").and_then(Value::as_str))
        .ok_or("partDef: def is a definition id (d_3) or a part (p_12)")?;
    let def_id = if s.starts_with("p_") {
        let pid = parse_part_id(s)?;
        doc.part(pid)
            .ok_or_else(|| format!("part {s} not found"))?
            .def
    } else {
        parse_def_id(s)?
    };
    let def = doc
        .part_defs
        .get(&def_id)
        .ok_or_else(|| format!("definition {} not found", def_key(def_id)))?;
    Ok(json!({
        "id": def_key(def.id),
        "name": def.name,
        "features": serde_json::to_value(&def.features).map_err(|e| e.to_string())?,
        "parts": doc.parts.iter().filter(|p| p.def == def.id).map(|p| part_key(p.id)).collect::<Vec<_>>(),
        "tools": tool_defs(def).map(def_key).collect::<Vec<_>>(),
    })
    .to_string())
}

/// What `describe()` says about parts: counts, attribute keys in use, and
/// which kernel (if any) answers geometry queries.
pub fn describe_parts(doc: &Document) -> Value {
    let mut keys: BTreeMap<&str, usize> = BTreeMap::new();
    for p in &doc.parts {
        for k in p.attrs.keys() {
            *keys.entry(k.as_str()).or_default() += 1;
        }
    }
    json!({
        "parts": doc.parts.len(),
        "partDefs": doc.part_defs.len(),
        "partAttrs": keys,
        "solidKernel": doc.solids.kernel_name(),
    })
}

/// What a DWG save leaves out: DWG holds no solids here, so every part is
/// dropped (saveJson keeps them).
pub fn dwg_part_losses(doc: &Document) -> Value {
    json!({
        "dropped": doc.parts.len(),
        "defs": doc.part_defs.len(),
        "note": if doc.parts.is_empty() { "" } else { "DWG export holds 2D only; saveJson keeps parts" },
    })
}

pub(super) fn project(doc: &mut Document, args: &str) -> R {
    parse(args)
        .and_then(|o| crate::solid::project::project(doc, &o))
        .map(|v| v.to_string())
        .map_err(|e| format!("project: {e}"))
}

pub(super) fn view_points(doc: &mut Document, args: &str) -> R {
    parse(args)
        .and_then(|o| crate::solid::project::view_points(doc, &o))
        .map(|v| v.to_string())
        .map_err(|e| format!("viewPoints: {e}"))
}

/// Checks one `cards` render-option entry (cad.cards): how many cards it
/// makes and the box of their bottom points.
pub(super) fn cards(_doc: &mut Document, args: &str) -> R {
    let e = crate::solid::scene::cards_entry(&parse(args)?, "cards")?;
    let lo = e.points.iter().fold([f64::INFINITY; 3], |a, p| {
        [a[0].min(p.x), a[1].min(p.y), a[2].min(p.z)]
    });
    let hi = e.points.iter().fold([f64::NEG_INFINITY; 3], |a, p| {
        [a[0].max(p.x), a[1].max(p.y), a[2].max(p.z)]
    });
    let bounds = if e.points.is_empty() {
        Value::Null
    } else {
        json!({"min": lo, "max": hi})
    };
    Ok(json!({
        "count": e.points.len(),
        "texture": e.texture,
        "size": e.size,
        "bounds": bounds,
    })
    .to_string())
}
