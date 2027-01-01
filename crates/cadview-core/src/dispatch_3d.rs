//! `cad_call` methods for solid parts (ladder rung 3D1a).
//!
//! A part is a placed instance of a definition; a definition is a feature
//! tree in a general shape language (extrude, revolve, sweep, loft, hole,
//! boolean, fillet, chamfer). Nothing here knows what a part is for: a
//! domain library builds its own vocabulary out of these calls and keeps
//! its meaning in attributes. See docs/api-surface.md, "Solid parts".
//!
//! Conventions:
//!
//! - Coordinates are world millimetres, Z up, angles in degrees. A call
//!   that modifies a part takes positions in world coordinates and moves
//!   them into the part's own frame; `frame: "local"` gives them in that
//!   frame directly.
//! - A modification changes the part's definition, so every part sharing
//!   it changes too (like editing a block definition). `copy3d` with
//!   `unique: true` gives a copy with a definition of its own.
//! - Where a kernel is present (`Document::solids`), every new or changed
//!   definition is evaluated before it is stored. A refusal fails the call
//!   with the part, the feature and the reason, and the document is left
//!   as it was. Without a kernel the definition is checked for shape
//!   (closed profiles, sane numbers) and stored; geometry queries then
//!   fail with `solid::eval::NO_KERNEL`.

mod args;
mod defs;
mod query;

use std::collections::BTreeMap;

use serde_json::{json, Value};

pub(crate) use args::{bounds_val, num, p3_json, parse, part_id_of, select_parts_value};
pub(crate) use defs::refusal;
pub use query::{describe_parts, dwg_part_losses};

use crate::attrs::{self, Attrs};
use crate::dispatch::Method;
use crate::document::Document;
use crate::solid::part::{
    compose, def_key, inverse, mirror_features, mirrored_placement, next_feat_id, part_key,
    place_feature, rotation_about, tool_defs, Part,
};
use crate::solid::types::{
    CapSide, DefId, Depth, EdgeSel, FeatId, Feature, Op, PartDef, Placement, Point3, RoundFallback,
    ToolRef, Vec3,
};
use crate::types::EntityId;
use args::{
    body_feature, finite, local_frame, nums, one_target, opt_point3, opt_vec3, point3, req_num,
    select_parts, target, PartSel,
};
use defs::{commit_def, gc_defs, part_json, result_of, who};
use query::{cards, part, part_def, parts, project, view_points};

type R = Result<String, String>;

/// Part methods, as `dispatch::Method` rows.
pub(crate) const METHODS: &[Method] = &[
    Method {
        name: "extrude",
        args: "{profile, plane?, at?, distance, taper?, attrs?, name?}",
        desc: "New part: a profile extruded along its plane normal",
        run: |doc, args| create(doc, "extrude", args),
    },
    Method {
        name: "revolve",
        args: "{profile, plane?, at?, axis, angle?, attrs?, name?}",
        desc: "New part: a profile turned about an axis in its plane",
        run: |doc, args| create(doc, "revolve", args),
    },
    Method {
        name: "sweep",
        args: "{profile, plane?, at?, path, attrs?, name?}",
        desc: "New part: a profile carried along a path of lines and arcs",
        run: |doc, args| create(doc, "sweep", args),
    },
    Method {
        name: "loft",
        args: "{sections, ruled?, attrs?, name?}",
        desc: "New part: a solid through profiles on planes",
        run: |doc, args| create(doc, "loft", args),
    },
    Method {
        name: "cut",
        args: "{target, tool, frame?}",
        desc: "Subtract a tool (extrude|revolve|sweep|loft body, or another part) from a part",
        run: |doc, args| modify_boolean(doc, "cut", args, Op::Subtract),
    },
    Method {
        name: "union",
        args: "{target, tool, frame?}",
        desc: "Add a tool body to a part",
        run: |doc, args| modify_boolean(doc, "union", args, Op::Add),
    },
    Method {
        name: "intersect",
        args: "{target, tool, frame?}",
        desc: "Keep what a part and a tool body share",
        run: |doc, args| modify_boolean(doc, "intersect", args, Op::Intersect),
    },
    Method {
        name: "hole",
        args: "{target, at, dir?, dia, depth?, cbore?, frame?}",
        desc: "Drill a hole (blind, through, counterbored)",
        run: hole,
    },
    Method {
        name: "fillet3d",
        args: "{target, edges, radius, fallback?, frame?}",
        desc: "Round selected edges of a part",
        run: fillet3d,
    },
    Method {
        name: "chamfer3d",
        args: "{target, edges, d, d2?, frame?}",
        desc: "Bevel selected edges of a part",
        run: chamfer3d,
    },
    Method {
        name: "move3d",
        args: "{target, by}",
        desc: "Move parts by [dx, dy, dz]",
        run: move3d,
    },
    Method {
        name: "rotate3d",
        args: "{target, angle, axis?, about?}",
        desc: "Rotate parts about an axis (degrees)",
        run: rotate3d,
    },
    Method {
        name: "copy3d",
        args: "{target, move?, rotate?, count?, attrs?, unique?}",
        desc: "Placed copies sharing the definition (unique: own definitions)",
        run: copy3d,
    },
    Method {
        name: "remove3d",
        args: "{target}",
        desc: "Remove parts; unused definitions go too",
        run: remove3d,
    },
    Method {
        name: "setPartAttrs",
        args: "{target, attrs, replace?}",
        desc: "Merge attributes into parts",
        run: set_part_attrs,
    },
    Method {
        name: "removePartAttrs",
        args: "{target, keys}",
        desc: "Remove attribute keys from parts",
        run: remove_part_attrs,
    },
    Method {
        name: "parts",
        args: "{ids?, def?, attrs?, has?, bounds?, geometry?}",
        desc: "Parts with placement, attributes, box, volume, centroid",
        run: parts,
    },
    Method {
        name: "part",
        args: "{id, geometry?}",
        desc: "One part",
        run: part,
    },
    Method {
        name: "partDef",
        args: "{def}",
        desc: "A definition's whole feature tree",
        run: part_def,
    },
    Method {
        name: "mirror3d",
        args: "{target, point?, normal, copy?, attrs?}",
        desc: "Mirror parts across a plane (a mirrored definition, shared)",
        run: mirror3d,
    },
    Method {
        name: "project",
        args: "{view | from, up?, parts?, origin?, at?, scale?, name?, layers?, hidden?, silhouettes?, smooth?, partAttrs?, place?, exact?, chord?}",
        desc: "Project parts into a view: one block of exact 2D lines, arcs and ellipses, and its insert",
        run: project,
    },
    Method {
        name: "viewPoints",
        args: "{points, view | from, up?, parts?, origin?, at?, scale?}",
        desc: "Where 3D points land on the sheet in the view project draws with the same options",
        run: view_points,
    },
    Method {
        name: "cards",
        args: "{texture, size, points, facing?, jitter?, seed?, material?, alphaCutoff?}",
        desc: "Check one entry of the cards render option: how many cards, and the box of their points",
        run: cards,
    },
];

// ── Create ─────────────────────────────────────────────────────────────

fn name_of(o: &Value) -> Result<String, String> {
    match o.get("name") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err("name must be a string".into()),
    }
}

fn create(doc: &mut Document, method: &str, args: &str) -> R {
    let o = parse(args)?;
    let main = match method {
        "loft" => o.get("sections").cloned().unwrap_or(Value::Null),
        _ => o.get("profile").cloned().unwrap_or(Value::Null),
    };
    let feature = body_feature(doc, method, &main, &o, Op::Add, FeatId(1))
        .map_err(|e| format!("{method}: {e}"))?;
    let attrs = attrs::parse_opt(&o.get("attrs").cloned())?;
    let name = name_of(&o)?;

    let next = doc.next_id();
    let def_id = doc.alloc_def_id();
    let def = PartDef {
        id: def_id,
        name,
        features: vec![feature],
    };
    if let Err(e) = commit_def(doc, method, def) {
        doc.set_next_id(next);
        return Err(e);
    }
    let id = doc.alloc_id();
    doc.parts.push(Part {
        id,
        def: def_id,
        placement: Placement::IDENTITY,
        attrs,
    });
    // The kernel accepted the feature but may still fail to report the
    // part's geometry (an unsupported box or volume): then the call fails
    // as a whole and the document stays as it was.
    result_of(doc, id).map_err(|e| {
        doc.parts.retain(|p| p.id != id);
        doc.part_defs.remove(&def_id);
        doc.set_next_id(next);
        format!("{method}: {e}")
    })
}

// ── Modify ─────────────────────────────────────────────────────────────

/// Add `feature` (given in world coordinates unless `local`) to the
/// definition of part `id`.
fn add_feature(doc: &mut Document, method: &str, id: EntityId, feature: Feature, local: bool) -> R {
    let p = doc.part(id).expect("selected").clone();
    let feature = if local {
        feature
    } else {
        place_feature(&inverse(&p.placement), &feature)
    };
    let old = doc.part_defs[&p.def].clone();
    let mut def = old.clone();
    def.features.push(feature);
    commit_def(doc, method, def)?;
    // As in `create`: a part whose geometry cannot be reported is not kept.
    result_of(doc, id).map_err(|e| {
        doc.part_defs.insert(old.id, old);
        format!("{method}: {e}")
    })
}

fn modify_boolean(doc: &mut Document, method: &str, args: &str, op: Op) -> R {
    let o = parse(args)?;
    let id = one_target(doc, &o).map_err(|e| format!("{method}: {e}"))?;
    let local = local_frame(&o)?;
    let tool = o.get("tool").ok_or_else(|| {
        format!("{method}: tool is required ({{extrude|revolve|sweep|loft: ...}} or {{part}})")
    })?;
    let def_id = doc.part(id).expect("selected").def;
    let fid = next_feat_id(&doc.part_defs[&def_id]);
    let kinds = ["extrude", "revolve", "sweep", "loft", "part"];
    let kind = kinds
        .iter()
        .find(|k| tool.get(**k).is_some())
        .ok_or_else(|| {
            format!("{method}: tool needs one of extrude, revolve, sweep, loft or part")
        })?;
    if *kind == "part" {
        let tid = part_id_of(&tool["part"]).map_err(|e| format!("{method}: tool: {e}"))?;
        let t = doc
            .part(tid)
            .ok_or_else(|| format!("{method}: tool part {} not found", part_key(tid)))?;
        if tid == id {
            return Err(format!("{method}: a part cannot be its own tool"));
        }
        // The tool as placed now, in the world (moved into the target's
        // frame by add_feature). Moving the tool later does not move the
        // cut; editing the tool's definition does change it.
        let feature = Feature::Boolean {
            id: fid,
            op,
            tool: ToolRef::Def(t.def, t.placement),
        };
        return add_feature(doc, method, id, feature, false);
    }
    let main = tool.get(*kind).expect("found");
    let feature =
        body_feature(doc, kind, main, tool, op, fid).map_err(|e| format!("{method}: {e}"))?;
    add_feature(doc, method, id, feature, local)
}

fn hole(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let id = one_target(doc, &o).map_err(|e| format!("hole: {e}"))?;
    let local = local_frame(&o)?;
    let at = opt_point3(&o, "at")?.ok_or("hole: at is required")?;
    let dir = opt_vec3(&o, "dir")?
        .unwrap_or(Vec3::new(0.0, 0.0, -1.0))
        .normalized()
        .ok_or("hole: dir must be a non-zero vector")?;
    let dia = req_num(&o, "dia").map_err(|e| format!("hole: {e}"))?;
    if dia <= 0.0 {
        return Err("hole: dia must be > 0".into());
    }
    let depth = match o.get("depth") {
        None | Some(Value::Null) => Depth::Through,
        Some(Value::String(s)) if s == "through" => Depth::Through,
        Some(v) => {
            let d = finite(
                v.as_f64().ok_or("hole: depth is a number or \"through\"")?,
                "depth",
            )?;
            if d <= 0.0 {
                return Err("hole: depth must be > 0".into());
            }
            Depth::Blind(d)
        }
    };
    let cbore = match o.get("cbore").or_else(|| o.get("counterbore")) {
        None | Some(Value::Null) => None,
        Some(v) => {
            let [cd, ch] = nums::<2>(v, "counterbore")?;
            if cd <= dia || ch <= 0.0 {
                return Err(
                    "hole: counterbore is [dia, depth] with dia larger than the hole and depth > 0"
                        .into(),
                );
            }
            Some((cd, ch))
        }
    };
    let def_id = doc.part(id).expect("selected").def;
    let feature = Feature::Hole {
        id: next_feat_id(&doc.part_defs[&def_id]),
        at,
        dir,
        dia,
        depth,
        cbore,
    };
    add_feature(doc, "hole", id, feature, local)
}

/// Edges: `"all"`, `{cap: "start"|"end"|"both", feature?, segs?}`,
/// `{lateral: [segs], feature?}` or `{near: [[x, y, z], ...]}`. `feature`
/// defaults to the definition's first feature.
fn edges_val(o: &Value, def: &PartDef) -> Result<EdgeSel, String> {
    let first = def.features.first().map(Feature::id).unwrap_or(FeatId(1));
    let e = o.get("edges").unwrap_or(&Value::Null);
    let feature = |v: &Value| -> Result<FeatId, String> {
        match v.get("feature") {
            None | Some(Value::Null) => Ok(first),
            Some(f) => {
                let n = f
                    .as_u64()
                    .ok_or("edges.feature is a feature id (a number)")?;
                // A number too large for an id names no feature either.
                let id = u32::try_from(n).ok().map(FeatId);
                id.filter(|id| def.features.iter().any(|x| x.id() == *id))
                    .ok_or_else(|| format!("edges.feature: the definition has no feature {n}"))
            }
        }
    };
    let segs = |v: &Value| -> Result<Vec<usize>, String> {
        v.as_array()
            .ok_or("segment lists are arrays of indices")?
            .iter()
            .map(|x| {
                x.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| "segment indices are whole numbers".to_string())
            })
            .collect()
    };
    match e {
        Value::String(s) if s == "all" => Ok(EdgeSel::All),
        Value::Object(m) if m.contains_key("cap") => {
            let side = match m["cap"].as_str() {
                Some("start") => CapSide::Start,
                Some("end") => CapSide::End,
                Some("both") => CapSide::Both,
                _ => return Err("edges.cap is \"start\", \"end\" or \"both\"".into()),
            };
            let s = match m.get("segs") {
                None | Some(Value::Null) => None,
                Some(v) => Some(segs(v)?),
            };
            Ok(EdgeSel::Cap {
                feature: feature(e)?,
                side,
                segs: s,
            })
        }
        Value::Object(m) if m.contains_key("lateral") => Ok(EdgeSel::Lateral {
            feature: feature(e)?,
            segs: segs(&m["lateral"])?,
        }),
        Value::Object(m) if m.contains_key("near") => {
            let pts = m["near"]
                .as_array()
                .ok_or("edges.near is an array of points")?
                .iter()
                .map(|p| point3(p, "edges.near point"))
                .collect::<Result<Vec<_>, _>>()?;
            if pts.is_empty() {
                return Err("edges.near needs at least one point".into());
            }
            Ok(EdgeSel::Near { points: pts })
        }
        _ => Err(
            "edges is \"all\", {cap, feature?, segs?}, {lateral, feature?} or {near: [points]}"
                .into(),
        ),
    }
}

fn fillet3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let id = one_target(doc, &o).map_err(|e| format!("fillet3d: {e}"))?;
    let local = local_frame(&o)?;
    let def = &doc.part_defs[&doc.part(id).expect("selected").def];
    let edges = edges_val(&o, def).map_err(|e| format!("fillet3d: {e}"))?;
    let radius = req_num(&o, "radius").map_err(|e| format!("fillet3d: {e}"))?;
    if radius <= 0.0 {
        return Err("fillet3d: radius must be > 0".into());
    }
    let fallback = match o.get("fallback").and_then(Value::as_str) {
        None | Some("error") => RoundFallback::Error,
        Some("visual") => RoundFallback::Visual,
        Some(other) => {
            return Err(format!(
                "fillet3d: fallback is \"error\" or \"visual\", got '{other}'"
            ))
        }
    };
    let feature = Feature::Fillet {
        id: next_feat_id(def),
        edges,
        radius,
        fallback,
    };
    add_feature(doc, "fillet3d", id, feature, local)
}

fn chamfer3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let id = one_target(doc, &o).map_err(|e| format!("chamfer3d: {e}"))?;
    let local = local_frame(&o)?;
    let def = &doc.part_defs[&doc.part(id).expect("selected").def];
    let edges = edges_val(&o, def).map_err(|e| format!("chamfer3d: {e}"))?;
    let d1 = req_num(&o, "d").map_err(|e| format!("chamfer3d: {e}"))?;
    let d2 = num(&o, "d2")?.unwrap_or(d1);
    if d1 <= 0.0 || d2 <= 0.0 {
        return Err("chamfer3d: d (and d2) must be > 0".into());
    }
    let feature = Feature::Chamfer {
        id: next_feat_id(def),
        edges,
        d1,
        d2,
    };
    add_feature(doc, "chamfer3d", id, feature, local)
}

// ── Place ──────────────────────────────────────────────────────────────

fn keys(ids: &[EntityId]) -> Vec<String> {
    ids.iter().map(|i| part_key(*i)).collect()
}

fn move3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let ids = target(doc, &o).map_err(|e| format!("move3d: {e}"))?;
    let by = opt_vec3(&o, "by")?.ok_or("move3d: by: [dx, dy, dz] is required")?;
    let t = Placement {
        rotation: Placement::IDENTITY.rotation,
        translation: by,
    };
    for id in &ids {
        let p = doc.part_mut(*id).expect("selected");
        p.placement = compose(&t, &p.placement);
    }
    Ok(json!({ "moved": keys(&ids) }).to_string())
}

/// `{angle, axis = [0, 0, 1], about = [0, 0, 0]}` as a placement.
fn rotation_val(o: &Value) -> Result<Placement, String> {
    let angle = req_num(o, "angle")?;
    let axis = opt_vec3(o, "axis")?.unwrap_or(Vec3::Z);
    let about = opt_point3(o, "about")?.unwrap_or(Point3::ORIGIN);
    rotation_about(axis, angle, about)
}

fn rotate3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let ids = target(doc, &o).map_err(|e| format!("rotate3d: {e}"))?;
    let r = rotation_val(&o).map_err(|e| format!("rotate3d: {e}"))?;
    for id in &ids {
        let p = doc.part_mut(*id).expect("selected");
        p.placement = compose(&r, &p.placement);
    }
    Ok(json!({ "rotated": keys(&ids) }).to_string())
}

fn copy3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let ids = target(doc, &o).map_err(|e| format!("copy3d: {e}"))?;
    let mv = opt_vec3(&o, "move")?.unwrap_or(Vec3::new(0.0, 0.0, 0.0));
    let rot = match o.get("rotate") {
        None | Some(Value::Null) => Placement::IDENTITY,
        Some(r) => rotation_val(r).map_err(|e| format!("copy3d: rotate: {e}"))?,
    };
    let step = compose(
        &Placement {
            rotation: Placement::IDENTITY.rotation,
            translation: mv,
        },
        &rot,
    );
    let count = match o.get("count") {
        None | Some(Value::Null) => 1,
        Some(v) => {
            let n = v.as_u64().filter(|n| (1..=10_000).contains(n));
            n.ok_or("copy3d: count is a whole number from 1 to 10000")? as usize
        }
    };
    let updates = match o.get("attrs") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => attrs::parse_updates(v)?,
    };
    let unique = o.get("unique").and_then(Value::as_bool).unwrap_or(false);
    let snapshot_next = doc.next_id();
    let mut made = Vec::new();
    let mut new_defs = Vec::new();
    for id in &ids {
        let src = doc.part(*id).expect("selected").clone();
        let mut attrs: Attrs = src.attrs.clone();
        if let Err(e) = attrs::apply(&mut attrs, &updates, false) {
            doc.set_next_id(snapshot_next);
            return Err(format!("copy3d: {e}"));
        }
        let mut placement = src.placement;
        for _ in 0..count {
            placement = compose(&step, &placement);
            let def = if unique {
                let mut d = doc.part_defs[&src.def].clone();
                d.id = doc.alloc_def_id();
                let did = d.id;
                doc.part_defs.insert(did, d);
                new_defs.push(did);
                did
            } else {
                src.def
            };
            let nid = doc.alloc_id();
            doc.parts.push(Part {
                id: nid,
                def,
                placement,
                attrs: attrs.clone(),
            });
            made.push(nid);
        }
    }
    let geometry = doc.solids.is_some();
    let out = match made
        .iter()
        .map(|id| part_json(doc, doc.part(*id).expect("made"), geometry))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(out) => out,
        Err(e) => {
            // Leave the document as it was: no copies, no new definitions.
            doc.parts.retain(|p| !made.contains(&p.id));
            for d in &new_defs {
                doc.part_defs.remove(d);
            }
            doc.set_next_id(snapshot_next);
            return Err(format!("copy3d: {e}"));
        }
    };
    let single = matches!(o.get("target"), Some(Value::String(_))) && count == 1
        || matches!(o.get("target"), Some(Value::Object(m)) if m.contains_key("id")) && count == 1;
    Ok(if single {
        out.into_iter().next().unwrap_or(Value::Null).to_string()
    } else {
        Value::Array(out).to_string()
    })
}

/// The mirrored definition of `src` (see `solid::part`, "Mirror images"),
/// with its tools mirrored too: an existing definition with exactly those
/// features is reused (so mirroring back finds the original), otherwise a
/// new one is stored and listed in `made`.
fn mirrored_def(
    doc: &mut Document,
    src: DefId,
    memo: &mut BTreeMap<DefId, DefId>,
    made: &mut Vec<DefId>,
) -> Result<DefId, String> {
    if let Some(d) = memo.get(&src) {
        return Ok(*d);
    }
    let def = doc
        .part_defs
        .get(&src)
        .cloned()
        .ok_or_else(|| format!("definition {} is missing", def_key(src)))?;
    let mut tools = BTreeMap::new();
    for t in tool_defs(&def).collect::<Vec<_>>() {
        let m = mirrored_def(doc, t, memo, made)?;
        tools.insert(t, m);
    }
    let features = mirror_features(&def.features, &|d| tools.get(&d).copied().unwrap_or(d))
        .map_err(|e| format!("{}: {e}", who(doc, src)))?;
    let id = match doc.part_defs.values().find(|d| d.features == features) {
        Some(existing) => existing.id,
        None => {
            let id = doc.alloc_def_id();
            doc.part_defs.insert(
                id,
                PartDef {
                    id,
                    name: def.name.clone(),
                    features,
                },
            );
            made.push(id);
            id
        }
    };
    memo.insert(src, id);
    Ok(id)
}

/// `mirror3d({target, point?, normal, copy?, attrs?})`: the parts
/// reflected across the plane through `point` (default the origin) with
/// `normal`. A reflection is not a rigid motion, so a mirrored part places
/// a mirrored definition (made once per definition and shared by all its
/// mirrored parts). In place by default; `copy: true` keeps the originals
/// and adds the images (with `attrs` merged into theirs).
fn mirror3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let ids = target(doc, &o).map_err(|e| format!("mirror3d: {e}"))?;
    let point = opt_point3(&o, "point")?.unwrap_or(Point3::ORIGIN);
    let normal = opt_vec3(&o, "normal")?
        .ok_or("mirror3d: normal: [nx, ny, nz] (the mirror plane's normal) is required")?
        .normalized()
        .ok_or("mirror3d: normal must be a non-zero vector")?;
    let copy = o.get("copy").and_then(Value::as_bool).unwrap_or(false);
    let updates = match o.get("attrs") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => attrs::parse_updates(v)?,
    };
    let (before_defs, before_parts, before_next) =
        (doc.part_defs.clone(), doc.parts.clone(), doc.next_id());
    let restore = |doc: &mut Document, e: String| {
        doc.part_defs = before_defs.clone();
        doc.parts = before_parts.clone();
        doc.set_next_id(before_next);
        Err(format!("mirror3d: {e}"))
    };
    let mut memo = BTreeMap::new();
    let mut made = Vec::new();
    for id in &ids {
        let src = doc.part(*id).expect("selected").def;
        if let Err(e) = mirrored_def(doc, src, &mut memo, &mut made) {
            return restore(doc, e);
        }
    }
    if let Ok(solids) = doc.solids.get() {
        for d in &made {
            let def = &doc.part_defs[d];
            if let Err(e) = solids.solid(&doc.part_defs, def) {
                let msg = refusal(def, &who(doc, *d), &e);
                return restore(doc, msg);
            }
        }
    }
    let mut out_ids = Vec::new();
    for id in &ids {
        let p = doc.part(*id).expect("selected").clone();
        let placement = mirrored_placement(&p.placement, point, normal);
        let def = memo[&p.def];
        if copy {
            let mut a = p.attrs.clone();
            if let Err(e) = attrs::apply(&mut a, &updates, false) {
                return restore(doc, e);
            }
            let nid = doc.alloc_id();
            doc.parts.push(Part {
                id: nid,
                def,
                placement,
                attrs: a,
            });
            out_ids.push(nid);
        } else {
            let q = doc.part_mut(*id).expect("selected");
            q.def = def;
            q.placement = placement;
            if let Err(e) = attrs::apply(&mut q.attrs, &updates, false) {
                return restore(doc, e);
            }
            out_ids.push(*id);
        }
    }
    let gone = if copy { Vec::new() } else { gc_defs(doc) };
    // As in create and copy3d: parts whose geometry cannot be reported are
    // not kept.
    let geometry = doc.solids.is_some();
    let out = match out_ids
        .iter()
        .map(|id| part_json(doc, doc.part(*id).expect("made"), geometry))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(out) => out,
        Err(e) => return restore(doc, e),
    };
    let single = matches!(o.get("target"), Some(Value::String(_)))
        || matches!(o.get("target"), Some(Value::Object(m)) if m.contains_key("id"));
    if copy {
        return Ok(if single {
            out.into_iter().next().unwrap_or(Value::Null).to_string()
        } else {
            Value::Array(out).to_string()
        });
    }
    Ok(json!({
        "mirrored": keys(&out_ids),
        "defsMade": made.iter().map(|d| def_key(*d)).collect::<Vec<_>>(),
        "defsRemoved": gone.iter().map(|d| def_key(*d)).collect::<Vec<_>>(),
    })
    .to_string())
}

fn remove3d(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let ids = target(doc, &o).map_err(|e| format!("remove3d: {e}"))?;
    doc.parts.retain(|p| !ids.contains(&p.id));
    let gone = gc_defs(doc);
    Ok(json!({
        "removed": keys(&ids),
        "defsRemoved": gone.iter().map(|d| def_key(*d)).collect::<Vec<_>>(),
    })
    .to_string())
}

// ── Attributes ─────────────────────────────────────────────────────────

fn update_part_attrs(
    doc: &mut Document,
    target_v: &Value,
    updates: &attrs::Updates,
    replace: bool,
) -> R {
    let ids = select_parts(doc, &PartSel::parse(target_v)?)?;
    let mut next = Vec::with_capacity(ids.len());
    for id in &ids {
        let mut a = doc.part(*id).expect("selected").attrs.clone();
        attrs::apply(&mut a, updates, replace).map_err(|m| format!("{}: {m}", part_key(*id)))?;
        next.push(a);
    }
    for (id, a) in ids.iter().zip(next) {
        doc.part_mut(*id).expect("selected").attrs = a;
    }
    Ok(json!({ "updated": keys(&ids) }).to_string())
}

fn set_part_attrs(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let t = o.get("target").ok_or("setPartAttrs: target is required")?;
    let updates = attrs::parse_updates(o.get("attrs").ok_or("setPartAttrs: attrs is required")?)?;
    let replace = o.get("replace").and_then(Value::as_bool).unwrap_or(false);
    update_part_attrs(doc, t, &updates, replace)
}

fn remove_part_attrs(doc: &mut Document, args: &str) -> R {
    let o = parse(args)?;
    let t = o
        .get("target")
        .ok_or("removePartAttrs: target is required")?;
    let keys: Vec<String> = o
        .get("keys")
        .and_then(Value::as_array)
        .ok_or("removePartAttrs: keys is an array of attribute keys")?
        .iter()
        .map(|k| {
            k.as_str()
                .map(str::to_string)
                .ok_or_else(|| "removePartAttrs: keys are strings".to_string())
        })
        .collect::<Result<_, _>>()?;
    let updates: attrs::Updates = keys.into_iter().map(|k| (k, None)).collect();
    update_part_attrs(doc, t, &updates, false)
}
