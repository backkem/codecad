//! Arguments of the part methods: numbers and points, sketch planes,
//! profiles, paths, body features and part selections.

use kurbo::{Line, Point};
use serde_json::{json, Map, Value};

use super::defs::world_bbox;
use crate::attrs;
use crate::dispatch::parse_entity_id;
use crate::document::Document;
use crate::solid::kernel::{Aabb3, EvalError};
use crate::solid::part::{parse_def_id, parse_part_id, part_key};
use crate::solid::types::{
    DefId, FeatId, Feature, Op, Path3, Plane3, Point3, Profile2d, Seg2, Seg3, Vec3,
};
use crate::types::{EntityId, LwVertex, Shape};

// ── Argument parsing ───────────────────────────────────────────────────

pub(crate) fn parse(args: &str) -> Result<Value, String> {
    if args.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_str(args).map_err(|e| format!("bad args: {e}"))
}

pub(super) fn finite(v: f64, what: &str) -> Result<f64, String> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(format!("{what} must be a finite number"))
    }
}

pub(crate) fn num(o: &Value, key: &str) -> Result<Option<f64>, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .ok_or_else(|| format!("{key} must be a number"))
            .and_then(|x| finite(x, key))
            .map(Some),
    }
}

pub(super) fn req_num(o: &Value, key: &str) -> Result<f64, String> {
    num(o, key)?.ok_or_else(|| format!("{key} is required"))
}

pub(super) fn nums<const N: usize>(v: &Value, what: &str) -> Result<[f64; N], String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == N)
        .ok_or_else(|| format!("{what} must be an array of {N} numbers"))?;
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = finite(
            x.as_f64()
                .ok_or_else(|| format!("{what} must be an array of {N} numbers"))?,
            what,
        )?;
    }
    Ok(out)
}

pub(super) fn point3(v: &Value, what: &str) -> Result<Point3, String> {
    let [x, y, z] = nums::<3>(v, what)?;
    Ok(Point3::new(x, y, z))
}

fn vec3(v: &Value, what: &str) -> Result<Vec3, String> {
    let [x, y, z] = nums::<3>(v, what)?;
    Ok(Vec3::new(x, y, z))
}

pub(super) fn opt_point3(o: &Value, key: &str) -> Result<Option<Point3>, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => point3(v, key).map(Some),
    }
}

pub(super) fn opt_vec3(o: &Value, key: &str) -> Result<Option<Vec3>, String> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => vec3(v, key).map(Some),
    }
}

pub(crate) fn p3_json(p: Point3) -> Value {
    json!([p.x, p.y, p.z])
}

pub(crate) fn box_json(b: &Aabb3) -> Value {
    json!({ "min": p3_json(b.min), "max": p3_json(b.max) })
}

/// A sketch plane: `"xy" | "xz" | "yz"` (default `"xy"`) or `{origin, x,
/// normal}`, moved to `at` when given. `xy` has normal +Z, `xz` normal -Y
/// (u along X, v along Z, right-handed) and `yz` normal +X.
fn plane_val(o: &Value) -> Result<Plane3, String> {
    let mut plane = match o.get("plane") {
        None | Some(Value::Null) => Plane3::XY,
        Some(Value::String(s)) => match s.as_str() {
            "xy" => Plane3::XY,
            "xz" => Plane3::XZ,
            "yz" => Plane3::YZ,
            other => {
                return Err(format!(
                    "unknown plane '{other}' (xy|xz|yz or {{origin, x, normal}})"
                ))
            }
        },
        Some(p @ Value::Object(_)) => {
            let origin = opt_point3(p, "origin")?.unwrap_or(Point3::ORIGIN);
            let x =
                opt_vec3(p, "x")?.ok_or("a plane object needs x (its u direction) and normal")?;
            let n = opt_vec3(p, "normal")?
                .ok_or("a plane object needs x (its u direction) and normal")?;
            let x = x.normalized().ok_or("plane x must be a non-zero vector")?;
            let n = n
                .normalized()
                .ok_or("plane normal must be a non-zero vector")?;
            if x.dot(n).abs() > 1e-9 {
                return Err("plane x must be perpendicular to its normal".into());
            }
            Plane3 {
                origin,
                x_axis: x,
                normal: n,
            }
        }
        Some(_) => return Err("plane is \"xy\", \"xz\", \"yz\" or {origin, x, normal}".into()),
    };
    if let Some(at) = opt_point3(o, "at")? {
        plane = plane.at(at);
    }
    plane.frame().map_err(|e| e.to_string())?;
    Ok(plane)
}

fn point2(v: &Value) -> Result<(Point, f64), String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 2 || a.len() == 3)
        .ok_or("a profile vertex is [x, y] or [x, y, bulge]")?;
    let f = |i: usize| -> Result<f64, String> {
        finite(
            a[i].as_f64().ok_or("profile coordinates must be numbers")?,
            "profile coordinate",
        )
    };
    let bulge = if a.len() == 3 { f(2)? } else { 0.0 };
    Ok((Point::new(f(0)?, f(1)?), bulge))
}

/// One closed loop: vertices (`[x, y]` or `[x, y, bulge]`), a circle
/// `{center, radius}`, a rectangle `{min, max}`, or a closed 2D entity
/// (closed polyline, circle, full ellipse, closed spline) by id or object.
fn loop_val(doc: &Document, v: &Value) -> Result<Vec<Seg2>, String> {
    let invalid = |e: EvalError| e.to_string();
    match v {
        Value::Array(a) => {
            let mut verts = a.iter().map(point2).collect::<Result<Vec<_>, _>>()?;
            // A repeated first vertex at the end closes nothing new.
            if verts.len() > 2 {
                let (first, last) = (verts[0], verts[verts.len() - 1]);
                if first.0.distance(last.0) <= 1e-12 && last.1 == 0.0 {
                    verts.pop();
                }
            }
            let bulged = verts.iter().any(|(_, b)| *b != 0.0);
            if verts.len() < 3 && !bulged {
                return Err("a profile loop needs at least 3 vertices".into());
            }
            let shape = Shape::LwPolyline {
                vertices: verts
                    .into_iter()
                    .map(|(point, bulge)| LwVertex { point, bulge })
                    .collect(),
                closed: true,
            };
            Profile2d::loop_from_shape(&shape).map_err(invalid)
        }
        Value::Object(o) if o.contains_key("id") => entity_loop(doc, v),
        Value::Object(o) if o.contains_key("center") && o.contains_key("radius") => {
            let [cx, cy] = nums::<2>(&o["center"], "center")?;
            let r = req_num(v, "radius")?;
            if r <= 0.0 {
                return Err("circle radius must be > 0".into());
            }
            Ok(Profile2d::circle(Point::new(cx, cy), r).outer)
        }
        Value::Object(o) if o.contains_key("min") && o.contains_key("max") => {
            let [x0, y0] = nums::<2>(&o["min"], "min")?;
            let [x1, y1] = nums::<2>(&o["max"], "max")?;
            if x0 == x1 || y0 == y1 {
                return Err("a rectangle needs a non-zero width and height".into());
            }
            Ok(Profile2d::rect(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)).outer)
        }
        Value::String(_) => entity_loop(doc, v),
        _ => Err(
            "a profile loop is vertices [[x, y, bulge?], ...], {center, radius}, {min, max} \
                  or a closed 2D entity"
                .into(),
        ),
    }
}

fn entity_loop(doc: &Document, v: &Value) -> Result<Vec<Seg2>, String> {
    let id = match v {
        Value::String(s) => parse_entity_id(s)?,
        Value::Object(o) => parse_entity_id(o["id"].as_str().ok_or("entity id must be a string")?)?,
        _ => unreachable!(),
    };
    let ent = doc
        .entity(id)
        .ok_or_else(|| format!("entity e_{} not found", id.0))?;
    Profile2d::loop_from_shape(&ent.shape).map_err(|e| format!("entity e_{}: {e}", id.0))
}

/// A profile: one loop (see [`loop_val`]) or `{outer, holes}` (the shape
/// `regionClip` returns). Kept as exact lines and arcs.
fn profile_val(doc: &Document, v: &Value) -> Result<Profile2d, String> {
    let profile = match v {
        Value::Object(o) if o.contains_key("outer") => {
            let outer = loop_val(doc, &o["outer"])?;
            let holes = match o.get("holes") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(h)) => h
                    .iter()
                    .map(|x| loop_val(doc, x))
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => return Err("profile holes must be an array of loops".into()),
            };
            Profile2d { outer, holes }
        }
        Value::Null => return Err("profile is required".into()),
        other => Profile2d {
            outer: loop_val(doc, other)?,
            holes: Vec::new(),
        },
    };
    profile.check().map_err(|e| e.to_string())?;
    Ok(profile)
}

/// A sweep path: `[{to: [x, y, z]}, {via: [...], to: [...]}, ...]`, lines
/// and arcs starting at the plane's origin.
fn path_val(v: &Value, start: Point3) -> Result<Path3, String> {
    let a = v
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("path is a non-empty array of {to} (line) and {via, to} (arc) segments")?;
    let mut from = start;
    let mut segs = Vec::with_capacity(a.len());
    for (i, s) in a.iter().enumerate() {
        let to = opt_point3(s, "to")?.ok_or_else(|| format!("path segment {i} needs to"))?;
        segs.push(match opt_point3(s, "via")? {
            Some(via) => Seg3::Arc { from, via, to },
            None => Seg3::Line { from, to },
        });
        from = to;
    }
    Ok(Path3 { segs })
}

/// A body feature from its kind-specific options: `extrude` (profile,
/// plane, at, distance, taper), `revolve` (profile, plane, at, axis,
/// angle), `sweep` (profile, plane, at, path) or `loft` (sections, ruled).
pub(super) fn body_feature(
    doc: &Document,
    kind: &str,
    main: &Value,
    o: &Value,
    op: Op,
    id: FeatId,
) -> Result<Feature, String> {
    match kind {
        "extrude" => {
            let profile = profile_val(doc, main)?;
            let plane = plane_val(o)?;
            let distance = req_num(o, "distance")?;
            if distance == 0.0 {
                return Err("extrude distance must be non-zero (negative extrudes against the plane normal)".into());
            }
            let taper_deg = num(o, "taper")?.unwrap_or(0.0);
            Ok(Feature::Extrude {
                id,
                profile,
                plane,
                distance,
                taper_deg,
                op,
            })
        }
        "revolve" => {
            let profile = profile_val(doc, main)?;
            let plane = plane_val(o)?;
            let axis = o
                .get("axis")
                .ok_or("revolve needs axis: [[u0, v0], [u1, v1]] in profile coordinates")?;
            let ends = axis
                .as_array()
                .filter(|a| a.len() == 2)
                .ok_or("axis is [[u0, v0], [u1, v1]]")?;
            let [u0, v0] = nums::<2>(&ends[0], "axis")?;
            let [u1, v1] = nums::<2>(&ends[1], "axis")?;
            if u0 == u1 && v0 == v1 {
                return Err("revolve axis needs two different points".into());
            }
            let angle_deg = num(o, "angle")?.unwrap_or(360.0);
            if !(angle_deg > 0.0 && angle_deg <= 360.0) {
                return Err("revolve angle must be in (0, 360] degrees".into());
            }
            Ok(Feature::Revolve {
                id,
                profile,
                plane,
                axis: Line::new(Point::new(u0, v0), Point::new(u1, v1)),
                angle_deg,
                op,
            })
        }
        "sweep" => {
            let profile = profile_val(doc, main)?;
            let plane = plane_val(o)?;
            let path = path_val(o.get("path").unwrap_or(&Value::Null), plane.origin)?;
            path.check(&plane).map_err(|e| e.to_string())?;
            Ok(Feature::Sweep {
                id,
                profile,
                plane,
                path,
                op,
            })
        }
        "loft" => {
            let a = main
                .as_array()
                .filter(|a| a.len() >= 2)
                .ok_or("loft needs at least two sections [{profile, plane, at}, ...]")?;
            let sections = a
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let p = profile_val(doc, s.get("profile").unwrap_or(&Value::Null))
                        .map_err(|e| format!("section {i}: {e}"))?;
                    let pl = plane_val(s).map_err(|e| format!("section {i}: {e}"))?;
                    Ok((p, pl))
                })
                .collect::<Result<Vec<_>, String>>()?;
            let ruled = o.get("ruled").and_then(Value::as_bool).unwrap_or(false);
            Ok(Feature::Loft {
                id,
                sections,
                ruled,
                op,
            })
        }
        other => Err(format!("unknown body kind '{other}'")),
    }
}

/// `"world"` (default) or `"local"`.
pub(super) fn local_frame(o: &Value) -> Result<bool, String> {
    match o.get("frame").and_then(Value::as_str) {
        None | Some("world") => Ok(false),
        Some("local") => Ok(true),
        Some(other) => Err(format!("frame is \"world\" or \"local\", got '{other}'")),
    }
}

// ── Part selection ─────────────────────────────────────────────────────

pub(crate) fn part_id_of(v: &Value) -> Result<EntityId, String> {
    match v {
        Value::String(s) => parse_part_id(s),
        Value::Object(o) => o
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "part object missing 'id'".to_string())
            .and_then(parse_part_id),
        _ => Err("a part is an id (p_12) or a part object".into()),
    }
}

/// The keys a part selector may have.
const PART_SELECTOR_KEYS: &str = "ids, def, attrs, has, bounds";

/// A part selection: an id, a list of ids or part objects, or a selector
/// `{ids, def, attrs, has, bounds}` (the entity selector's shape; `bounds`
/// is `{min, max}` with 3 coordinates for a box or 2 for the plan).
pub(super) struct PartSel {
    ids: Option<Vec<EntityId>>,
    def: Option<DefId>,
    attrs: attrs::Updates,
    has: Vec<String>,
    bounds: Option<(Point3, Point3)>,
}

impl PartSel {
    pub(super) fn parse(v: &Value) -> Result<PartSel, String> {
        let mut s = PartSel {
            ids: None,
            def: None,
            attrs: Vec::new(),
            has: Vec::new(),
            bounds: None,
        };
        match v {
            Value::Null => {}
            Value::String(_) => s.ids = Some(vec![part_id_of(v)?]),
            Value::Array(a) => s.ids = Some(a.iter().map(part_id_of).collect::<Result<_, _>>()?),
            Value::Object(o) if o.contains_key("id") => s.ids = Some(vec![part_id_of(v)?]),
            Value::Object(o) => {
                for (k, x) in o {
                    if x.is_null() && k != "attrs" {
                        continue;
                    }
                    match k.as_str() {
                        "ids" => {
                            let a = x.as_array().ok_or("ids must be an array")?;
                            s.ids = Some(a.iter().map(part_id_of).collect::<Result<_, _>>()?);
                        }
                        "def" => {
                            s.def = Some(parse_def_id(
                                x.as_str().ok_or("def must be a definition id (d_3)")?,
                            )?)
                        }
                        "attrs" => {
                            if !x.is_null() {
                                s.attrs = attrs::parse_updates(x)?;
                            }
                        }
                        "has" => {
                            let a = x.as_array().ok_or("has must be an array of keys")?;
                            for k in a {
                                let k = k.as_str().ok_or("has must be an array of keys")?;
                                attrs::check_key(k)?;
                                s.has.push(k.to_string());
                            }
                        }
                        "bounds" => s.bounds = Some(bounds_val(x)?),
                        other => {
                            return Err(format!(
                                "unknown part selector key '{other}' (use {PART_SELECTOR_KEYS})"
                            ))
                        }
                    }
                }
            }
            _ => {
                return Err(format!(
                    "a part selection is an id, a list of ids, or {{{PART_SELECTOR_KEYS}}}"
                ))
            }
        }
        Ok(s)
    }
}

pub(crate) fn bounds_val(v: &Value) -> Result<(Point3, Point3), String> {
    let corner = |k: &str, open: f64| -> Result<Point3, String> {
        let a = v
            .get(k)
            .and_then(Value::as_array)
            .ok_or("bounds is {min: [x, y, z?], max: [x, y, z?]}")?;
        let c = |i: usize| -> Result<f64, String> {
            match a.get(i) {
                Some(x) => x
                    .as_f64()
                    .ok_or_else(|| "bounds coordinates are numbers".to_string()),
                None if i == 2 => Ok(open),
                None => Err("bounds is {min: [x, y, z?], max: [x, y, z?]}".into()),
            }
        };
        Ok(Point3::new(c(0)?, c(1)?, c(2)?))
    };
    let (a, b) = (
        corner("min", f64::NEG_INFINITY)?,
        corner("max", f64::INFINITY)?,
    );
    Ok((
        Point3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
        Point3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
    ))
}

/// The parts a selection picks, in id order (a list of ids keeps its own
/// order). An id that names no part is an error.
pub(super) fn select_parts(doc: &Document, sel: &PartSel) -> Result<Vec<EntityId>, String> {
    if let Some(ids) = &sel.ids {
        for id in ids {
            if doc.part(*id).is_none() {
                return Err(format!("part {} not found", part_key(*id)));
            }
        }
    }
    let mut out = Vec::new();
    let candidates: Vec<EntityId> = match &sel.ids {
        Some(ids) => ids.clone(),
        None => doc.parts.iter().map(|p| p.id).collect(),
    };
    for id in candidates {
        let p = doc.part(id).expect("checked");
        if sel.def.is_some_and(|d| d != p.def) {
            continue;
        }
        if !sel.attrs.iter().all(|(k, v)| p.attrs.get(k) == v.as_ref()) {
            continue;
        }
        if !sel.has.iter().all(|k| p.attrs.contains_key(k)) {
            continue;
        }
        if let Some((lo, hi)) = sel.bounds {
            let solids = doc.solids.get().map_err(|e| format!("bounds: {e}"))?;
            let b = world_bbox(doc, solids, p)?;
            if b.max.x < lo.x
                || b.min.x > hi.x
                || b.max.y < lo.y
                || b.min.y > hi.y
                || b.max.z < lo.z
                || b.min.z > hi.z
            {
                continue;
            }
        }
        out.push(id);
    }
    Ok(out)
}

/// The parts a selection value picks (see [`PartSel`]); null picks all.
pub(crate) fn select_parts_value(doc: &Document, v: &Value) -> Result<Vec<EntityId>, String> {
    select_parts(doc, &PartSel::parse(v)?)
}

pub(super) fn target(doc: &Document, o: &Value) -> Result<Vec<EntityId>, String> {
    let t = o.get("target").ok_or("target is required")?;
    let ids = select_parts(doc, &PartSel::parse(t)?)?;
    Ok(ids)
}

pub(super) fn one_target(doc: &Document, o: &Value) -> Result<EntityId, String> {
    let ids = target(doc, o)?;
    match ids.as_slice() {
        [id] => Ok(*id),
        [] => Err("target selects no part".into()),
        _ => Err(format!(
            "target selects {} parts; this call modifies one part's definition",
            ids.len()
        )),
    }
}
