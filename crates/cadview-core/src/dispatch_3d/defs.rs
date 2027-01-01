//! Storing definitions (checked by the kernel where there is one), the
//! wording of its refusals, and a part as scripts see it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::args::{box_json, p3_json};
use super::R;
use crate::attrs;
use crate::document::Document;
use crate::solid::eval::Solids;
use crate::solid::kernel::{Aabb3, EvalError};
use crate::solid::part::{apply_point, def_key, part_key, tool_defs, Part};
use crate::solid::types::{DefId, FeatId, Feature, PartDef};
use crate::types::EntityId;

// ── Evaluation and errors ──────────────────────────────────────────────

/// The reason of an evaluation error without the "feature N:" prefix, and
/// the feature it names.
fn reason_of(e: &EvalError) -> (Option<FeatId>, String) {
    match e {
        EvalError::Unsupported { feature, what } => (
            *feature,
            format!("{what} is not supported by this kernel yet"),
        ),
        EvalError::Invalid { feature, reason } => (*feature, reason.clone()),
        EvalError::Selector { feature, reason } => {
            (Some(*feature), format!("edge selector: {reason}"))
        }
        EvalError::UnknownTool { feature, def } => (
            Some(*feature),
            format!("tool definition {} is not known", def_key(*def)),
        ),
        EvalError::ToolCycle { feature, def } => (
            Some(*feature),
            format!("tool definition {} refers back to this part", def_key(*def)),
        ),
        EvalError::Kernel { feature, message } => (*feature, format!("kernel: {message}")),
    }
}

/// "part p_3 (\"side\"), feature 2 (hole): reason".
pub(crate) fn refusal(def: &PartDef, who: &str, e: &EvalError) -> String {
    let (feature, reason) = reason_of(e);
    let name = if def.name.is_empty() {
        String::new()
    } else {
        format!(" (\"{}\")", def.name)
    };
    let feat = match feature {
        Some(f) => {
            let kind = def
                .features
                .iter()
                .find(|x| x.id() == f)
                .map(Feature::kind_name)
                .unwrap_or("?");
            format!(", feature {} ({kind})", f.0)
        }
        None => String::new(),
    };
    format!("{who}{name}{feat}: {reason}")
}

/// Who a definition stands for in messages: its parts, or the definition.
pub(super) fn who(doc: &Document, def: DefId) -> String {
    let parts: Vec<String> = doc
        .parts
        .iter()
        .filter(|p| p.def == def)
        .map(|p| part_key(p.id))
        .collect();
    match parts.as_slice() {
        [] => format!("definition {}", def_key(def)),
        [one] => format!("part {one}"),
        many => format!("parts {}", many.join(", ")),
    }
}

/// The definitions that reach `id` through tool references (not `id`).
fn dependents(defs: &BTreeMap<DefId, PartDef>, id: DefId) -> Vec<DefId> {
    let mut out = Vec::new();
    let mut frontier = vec![id];
    while let Some(cur) = frontier.pop() {
        for d in defs.values() {
            if d.id != id && !out.contains(&d.id) && tool_defs(d).any(|t| t == cur) {
                out.push(d.id);
                frontier.push(d.id);
            }
        }
    }
    out
}

/// Store `def` (new or changed) if the kernel accepts it and every
/// definition that uses it as a tool; otherwise leave the definitions as
/// they were and return the refusal.
pub(super) fn commit_def(doc: &mut Document, method: &str, def: PartDef) -> Result<(), String> {
    let id = def.id;
    // A definition may not reach itself through its tools (checked here
    // too, so a build without a kernel never stores a cycle).
    let mut seen = BTreeSet::new();
    let mut todo: Vec<DefId> = tool_defs(&def).collect();
    while let Some(t) = todo.pop() {
        if t == id {
            return Err(format!(
                "{method}: {}: a tool of this part uses the part itself",
                who(doc, id)
            ));
        }
        if seen.insert(t) {
            if let Some(td) = doc.part_defs.get(&t) {
                todo.extend(tool_defs(td));
            }
        }
    }
    let old = doc.part_defs.insert(id, def);
    if let Ok(solids) = doc.solids.get() {
        let mut check = vec![id];
        check.extend(dependents(&doc.part_defs, id));
        for d in check {
            let def = &doc.part_defs[&d];
            if let Err(e) = solids.solid(&doc.part_defs, def) {
                let msg = format!("{method}: {}", refusal(def, &who(doc, d), &e));
                match old {
                    Some(o) => doc.part_defs.insert(id, o),
                    None => doc.part_defs.remove(&id),
                };
                return Err(msg);
            }
        }
    }
    Ok(())
}

/// Drop definitions no part uses, directly or as a tool.
pub(super) fn gc_defs(doc: &mut Document) -> Vec<DefId> {
    let mut keep: BTreeSet<DefId> = doc.parts.iter().map(|p| p.def).collect();
    let mut frontier: Vec<DefId> = keep.iter().copied().collect();
    while let Some(d) = frontier.pop() {
        if let Some(def) = doc.part_defs.get(&d) {
            for t in tool_defs(def) {
                if keep.insert(t) {
                    frontier.push(t);
                }
            }
        }
    }
    let gone: Vec<DefId> = doc
        .part_defs
        .keys()
        .filter(|d| !keep.contains(d))
        .copied()
        .collect();
    for d in &gone {
        doc.part_defs.remove(d);
    }
    gone
}

pub(super) fn world_bbox(doc: &Document, solids: &Solids, p: &Part) -> Result<Aabb3, String> {
    let def = &doc.part_defs[&p.def];
    solids
        .bbox(&doc.part_defs, def, &p.placement)
        .map_err(|e| refusal(def, &format!("part {}", part_key(p.id)), &e))
}

// ── Results ────────────────────────────────────────────────────────────

/// A part as scripts see it. With `geometry`, also its tight box in the
/// world and in its own frame, its volume and its centroid (needs a
/// kernel).
pub(super) fn part_json(doc: &Document, p: &Part, geometry: bool) -> Result<Value, String> {
    let def = doc.part_defs.get(&p.def).ok_or_else(|| {
        format!(
            "part {}: definition {} is missing",
            part_key(p.id),
            def_key(p.def)
        )
    })?;
    let mut v = json!({
        "id": part_key(p.id),
        "def": def_key(p.def),
        "name": def.name,
        "placement": {
            "translation": [p.placement.translation.x, p.placement.translation.y, p.placement.translation.z],
            "rotation": p.placement.rotation,
        },
        "features": def.features.iter().map(|f| json!({"id": f.id().0, "kind": f.kind_name()})).collect::<Vec<_>>(),
        "instances": doc.parts.iter().filter(|q| q.def == p.def).count(),
    });
    if !p.attrs.is_empty() {
        v["attrs"] = attrs::to_json(&p.attrs);
    }
    if geometry {
        let solids = doc.solids.get()?;
        let who = format!("part {}", part_key(p.id));
        let err = |e: EvalError| refusal(def, &who, &e);
        let world = solids
            .tight_bbox(&doc.part_defs, def, &p.placement)
            .map_err(err)?;
        let local = solids.local_bbox(&doc.part_defs, def).map_err(err)?;
        let mass = solids.mass(&doc.part_defs, def).map_err(err)?;
        v["bbox"] = box_json(&world.aabb);
        v["localBbox"] = box_json(&local.aabb);
        // 0: both boxes are exact. Otherwise each side lies at most this far
        // (mm) outside the solid (a box the kernel cannot make exact).
        v["bboxTol"] = json!(world.tol.max(local.tol));
        v["volume"] = json!(mass.volume);
        v["centroid"] = match mass.centroid {
            Some(c) => p3_json(apply_point(&p.placement, c)),
            None => Value::Null,
        };
    }
    Ok(v)
}

/// The result of a creating or modifying call: the part, with geometry
/// when a kernel is present.
pub(super) fn result_of(doc: &Document, id: EntityId) -> R {
    let p = doc.part(id).expect("part exists");
    Ok(part_json(doc, p, doc.solids.is_some())?.to_string())
}
