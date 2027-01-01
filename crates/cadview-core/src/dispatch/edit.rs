//! Changing entities in place or copying them: move, rotate, mirror, array,
//! offset, trim, extend, fillet and chamfer.

use super::args::{
    default_true, ent_json, entity_id_val, entity_result, ok, parse_args, parse_entity_id,
    parse_target, point_val, pt, shape_of, R,
};
use super::Method;
use crate::construct::{self, Curve, ExtendEnd};
use crate::document::Document;
use crate::geo;
use crate::types::{EntityId, Shape};
use kurbo::{Affine, Point};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "remove",
        args: "{target}",
        desc: "Delete entities by ID(s) or selector",
        run: remove,
    },
    Method {
        name: "move",
        args: "{target, dx, dy}",
        desc: "Translate entities",
        run: move_entities,
    },
    Method {
        name: "copy",
        args: "{target, dx, dy}",
        desc: "Duplicate entities with offset",
        run: copy_entities,
    },
    Method {
        name: "rotate",
        args: "{target, center, angle}",
        desc: "Rotate entities (degrees)",
        run: rotate,
    },
    Method {
        name: "mirror",
        args: "{target, p1, p2}",
        desc: "Mirror entities across a line",
        run: mirror,
    },
    Method {
        name: "array",
        args: "{target, polar?: {center, count, angle?, rotate?} | rect?: {rows, cols, dx, dy}}",
        desc: "Polar or rectangular array; returns the new copies",
        run: array,
    },
    Method {
        name: "offset",
        args: "{id, distance}",
        desc: "Parallel offset (lines, arcs, circles)",
        run: offset,
    },
    Method {
        name: "trim",
        args: "{id, cut, keep}",
        desc: "Trim entity at point. keep='start'|'end'",
        run: trim,
    },
    Method {
        name: "trimTo",
        args: "{id, boundary, keep}",
        desc: "Trim line/arc/circle at its intersections with boundary entities, keeping the piece containing 'keep'",
        run: trim_to,
    },
    Method {
        name: "extendTo",
        args: "{id, boundary, end?: start|end|nearest}",
        desc: "Extend a line/arc until it meets the boundary",
        run: extend_to,
    },
    Method {
        name: "fillet",
        args: "{a, b, radius, pick?: [pa, pb]}",
        desc: "Tangent arc between lines/arcs/circles; trims/extends both. Returns {arc, a, b}",
        run: fillet,
    },
    Method {
        name: "chamfer",
        args: "{a, b, d1, d2?, pick?}",
        desc: "Bevel two lines. Returns {line, a, b}",
        run: chamfer,
    },
];

fn remove(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        target: Value,
    }
    let a: Args = parse_args(args)?;
    let ids = parse_target(doc, &a.target)?;
    let mut removed = Vec::new();
    for id in ids {
        if doc.remove_entity(id).is_some() {
            removed.push(format!("e_{}", id.0));
        }
    }
    Ok(json!({ "removed": removed }).to_string())
}

fn move_entities(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        target: Value,
        dx: f64,
        dy: f64,
    }
    let a: Args = parse_args(args)?;
    let ids = parse_target(doc, &a.target)?;
    let mut moved = Vec::new();
    for id in ids {
        if doc.move_entity(id, a.dx, a.dy) {
            moved.push(format!("e_{}", id.0));
        }
    }
    Ok(json!({ "moved": moved }).to_string())
}

fn copy_entities(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        target: Value,
        dx: f64,
        dy: f64,
    }
    let a: Args = parse_args(args)?;
    let ids = parse_target(doc, &a.target)?;
    let mut copied = Vec::new();
    for id in ids {
        if let Some(new_id) = doc.copy_entity(id, a.dx, a.dy) {
            copied.push(
                doc.entity(new_id)
                    .expect("entity was just added")
                    .to_json(doc),
            );
        }
    }
    Ok(json!(copied).to_string())
}

fn rotate(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        target: Value,
        center: [f64; 2],
        angle: f64, // degrees, CCW
    }
    let a: Args = parse_args(args)?;
    let ids = parse_target(doc, &a.target)?;
    let center = pt(a.center);
    let mut rotated = Vec::new();
    for id in ids {
        if doc.rotate_entity(id, center, a.angle) {
            rotated.push(format!("e_{}", id.0));
        }
    }
    Ok(json!({ "rotated": rotated }).to_string())
}

fn mirror(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        target: Value,
        p1: [f64; 2],
        p2: [f64; 2],
    }
    let a: Args = parse_args(args)?;
    let ids = parse_target(doc, &a.target)?;
    let p1 = pt(a.p1);
    let p2 = pt(a.p2);
    let mut mirrored = Vec::new();
    for id in ids {
        if doc.mirror_entity(id, p1, p2) {
            mirrored.push(format!("e_{}", id.0));
        }
    }
    Ok(json!({ "mirrored": mirrored }).to_string())
}

fn array(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Polar {
        center: [f64; 2],
        count: usize,
        #[serde(default = "full_turn")]
        angle: f64,
        #[serde(default = "default_true")]
        rotate: bool,
    }
    #[derive(Deserialize)]
    struct Rect {
        rows: usize,
        cols: usize,
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
    }
    #[derive(Deserialize)]
    struct A {
        target: Value,
        #[serde(default)]
        polar: Option<Polar>,
        #[serde(default)]
        rect: Option<Rect>,
    }
    let a: A = parse_args(args)?;
    let ids = parse_target(doc, &a.target)?;
    let mut sources = Vec::new();
    for id in &ids {
        sources.push(
            doc.entity(*id)
                .cloned()
                .ok_or_else(|| format!("entity e_{} not found", id.0))?,
        );
    }
    let xforms: Vec<Affine> = match (a.polar, a.rect) {
        (Some(p), None) => {
            if p.count < 1 {
                return Err("polar count must be >= 1".into());
            }
            // Reference point for non-rotating copies: centre of the selection.
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for e in &sources {
                let b = e.shape.bbox();
                x0 = x0.min(b.0);
                y0 = y0.min(b.1);
                x1 = x1.max(b.2);
                y1 = y1.max(b.3);
            }
            let rp = Point::new((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            construct::polar_array_transforms(pt(p.center), p.count, p.angle, p.rotate, rp)
        }
        (None, Some(r)) => {
            if r.rows < 1 || r.cols < 1 {
                return Err("rect rows and cols must be >= 1".into());
            }
            construct::rect_array_transforms(r.rows, r.cols, r.dx, r.dy)
        }
        _ => return Err("array needs exactly one of {polar} or {rect}".into()),
    };
    let mut out = Vec::new();
    for xf in xforms {
        for src in &sources {
            let id = doc.alloc_id();
            let mut e = src.clone();
            e.id = id;
            e.shape = e.shape.transformed(xf);
            doc.entities.push(e);
            out.push(ent_json(doc, id));
        }
    }
    ok(json!(out))
}

fn full_turn() -> f64 {
    360.0
}

fn offset(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        id: String,
        distance: f64,
    }
    let a: Args = parse_args(args)?;
    let eid = parse_entity_id(&a.id)?;
    let ent = doc
        .entity(eid)
        .ok_or(format!("entity {} not found", a.id))?;
    let layer = ent.layer.clone();
    let src_attrs = ent.attrs.clone();
    let color = ent.color;
    let d = a.distance;

    let new_id = match &ent.shape {
        Shape::Line(line) => {
            let (nx, ny) = geo::normal(line.p0, line.p1);
            let p0 = Point::new(line.p0.x + nx * d, line.p0.y + ny * d);
            let p1 = Point::new(line.p1.x + nx * d, line.p1.y + ny * d);
            Some(doc.add_line(p0, p1, &layer, color))
        }
        Shape::Circle(circle) => {
            let new_r = circle.radius + d;
            if new_r > 0.0 {
                Some(doc.add_circle(circle.center, new_r, &layer, color))
            } else {
                None
            }
        }
        Shape::Arc {
            center,
            radius,
            start_angle,
            end_angle,
            ..
        } => {
            let new_r = radius + d;
            if new_r > 0.0 {
                Some(doc.add_arc(*center, new_r, *start_angle, *end_angle, &layer, color))
            } else {
                None
            }
        }
        _ => None,
    };
    match new_id {
        Some(id) => {
            if let Some(e) = doc.entity_mut(id) {
                e.attrs = src_attrs;
            }
            entity_result(doc, id)
        }
        None => Err(format!("cannot offset entity {}", a.id)),
    }
}

fn trim(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        id: String,
        cut: [f64; 2],
        keep: String, // "start"/"from" or "end"/"to"
    }
    let a: Args = parse_args(args)?;
    let eid = parse_entity_id(&a.id)?;
    let cut = pt(a.cut);
    match doc.trim_entity(eid, cut, &a.keep) {
        Some(new_id) => entity_result(doc, new_id),
        None => Err(format!("cannot trim entity {}", a.id)),
    }
}

fn boundary_of(doc: &Document, v: &Value, exclude: EntityId) -> Result<Vec<Curve>, String> {
    let mut ids = parse_target(doc, v)?;
    ids.retain(|i| *i != exclude);
    construct::boundary_curves(doc, &ids)
}

fn trim_to(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        id: Value,
        boundary: Value,
        keep: [f64; 2],
    }
    let a: A = parse_args(args)?;
    let id = entity_id_val(&a.id)?;
    let shape = shape_of(doc, id)?;
    let b = boundary_of(doc, &a.boundary, id)?;
    let new = construct::trim_to_shape(&shape, &b, pt(a.keep))?;
    construct::set_shape(doc, id, new);
    ok(ent_json(doc, id))
}

fn extend_to(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        id: Value,
        boundary: Value,
        #[serde(default)]
        end: Option<String>,
    }
    let a: A = parse_args(args)?;
    let id = entity_id_val(&a.id)?;
    let shape = shape_of(doc, id)?;
    let b = boundary_of(doc, &a.boundary, id)?;
    let which = match a.end.as_deref() {
        None | Some("nearest") | Some("auto") => ExtendEnd::Nearest,
        Some("start") | Some("from") => ExtendEnd::Start,
        Some("end") | Some("to") => ExtendEnd::End,
        Some(o) => return Err(format!("unknown end '{o}' (start|end|nearest)")),
    };
    let new = construct::extend_to_shape(&shape, &b, which)?;
    construct::set_shape(doc, id, new);
    ok(ent_json(doc, id))
}

/// Picks: `pick: [[x,y],[x,y]]` or `pickA` / `pickB`.
fn picks(
    pick: &Option<Value>,
    pa: Option<[f64; 2]>,
    pb: Option<[f64; 2]>,
) -> Result<(Option<Point>, Option<Point>), String> {
    let mut a = pa.map(pt);
    let mut b = pb.map(pt);
    if let Some(Value::Array(arr)) = pick {
        if let Some(v) = arr.first() {
            if !v.is_null() {
                a = Some(point_val(v)?);
            }
        }
        if let Some(v) = arr.get(1) {
            if !v.is_null() {
                b = Some(point_val(v)?);
            }
        }
    }
    Ok((a, b))
}

/// A new entity that joins two others (a fillet arc, a chamfer line) gets
/// the attributes both of them have with equal values.
fn joined_attrs(doc: &mut Document, id: EntityId, a: EntityId, b: EntityId) {
    let (Some(ea), Some(eb)) = (doc.entity(a), doc.entity(b)) else {
        return;
    };
    let shared = crate::attrs::common(&ea.attrs, &eb.attrs);
    if let Some(e) = doc.entity_mut(id) {
        e.attrs = shared;
    }
}

fn fillet(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        #[serde(alias = "id1")]
        a: Value,
        #[serde(alias = "id2")]
        b: Value,
        radius: f64,
        #[serde(default)]
        pick: Option<Value>,
        #[serde(default, rename = "pickA")]
        pick_a: Option<[f64; 2]>,
        #[serde(default, rename = "pickB")]
        pick_b: Option<[f64; 2]>,
        #[serde(default)]
        layer: Option<String>,
    }
    let a: A = parse_args(args)?;
    let ia = entity_id_val(&a.a)?;
    let ib = entity_id_val(&a.b)?;
    if ia == ib {
        return Err("fillet needs two different entities".into());
    }
    let (pa, pb) = picks(&a.pick, a.pick_a, a.pick_b)?;
    let sa = shape_of(doc, ia)?;
    let sb = shape_of(doc, ib)?;
    let res = construct::fillet_shapes(&sa, &sb, a.radius, pa, pb)?;
    construct::set_shape(doc, ia, res.a);
    construct::set_shape(doc, ib, res.b);
    let arc = match res.arc {
        Some(shape) => {
            let style = doc.entity(ia).expect("checked above").clone();
            let id = construct::add_like(doc, &style, shape, a.layer.as_deref());
            joined_attrs(doc, id, ia, ib);
            ent_json(doc, id)
        }
        None => Value::Null,
    };
    ok(json!({ "arc": arc, "a": ent_json(doc, ia), "b": ent_json(doc, ib) }))
}

fn chamfer(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        a: Value,
        b: Value,
        d1: f64,
        #[serde(default)]
        d2: Option<f64>,
        #[serde(default)]
        pick: Option<Value>,
        #[serde(default, rename = "pickA")]
        pick_a: Option<[f64; 2]>,
        #[serde(default, rename = "pickB")]
        pick_b: Option<[f64; 2]>,
        #[serde(default)]
        layer: Option<String>,
    }
    let a: A = parse_args(args)?;
    let ia = entity_id_val(&a.a)?;
    let ib = entity_id_val(&a.b)?;
    if ia == ib {
        return Err("chamfer needs two different entities".into());
    }
    let (pa, pb) = picks(&a.pick, a.pick_a, a.pick_b)?;
    let sa = shape_of(doc, ia)?;
    let sb = shape_of(doc, ib)?;
    let (line, na, nb) = construct::chamfer_shapes(&sa, &sb, a.d1, a.d2.unwrap_or(a.d1), pa, pb)?;
    construct::set_shape(doc, ia, na);
    construct::set_shape(doc, ib, nb);
    let line = match line {
        Some(shape) => {
            let style = doc.entity(ia).expect("checked above").clone();
            let id = construct::add_like(doc, &style, shape, a.layer.as_deref());
            joined_attrs(doc, id, ia, ib);
            ent_json(doc, id)
        }
        None => Value::Null,
    };
    ok(json!({ "line": line, "a": ent_json(doc, ia), "b": ent_json(doc, ib) }))
}
