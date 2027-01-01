//! Hatches, solid fills and polygon booleans, and the closed rings they
//! take as boundaries.

use super::args::{
    add_styled, ent_json, entity_id_val, ok, parse_args, point_val, shape_of, Style, R,
};
use super::Method;
use crate::construct;
use crate::document::Document;
use crate::hatch;
use crate::region;
use crate::types::{FillEdge, LwVertex, Shape};
use kurbo::{Line, Point};
use serde::Deserialize;
use serde_json::{json, Value};
use std::f64::consts::TAU;

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "addHatch",
        args: "{boundary, holes?, angle?, spacing?, pattern?: lines|cross|solid, layer?}",
        desc: "Line hatch clipped to boundary minus holes (rings: points, {center,radius} or entity id)",
        run: add_hatch,
    },
    Method {
        name: "addFill",
        args: "{boundary, holes?, layer?, color?, transparency?}",
        desc: "Solid fill (DWG SOLID hatch). Circle/arc rings stay exact",
        run: add_fill,
    },
    Method {
        name: "regionClip",
        args: "{subject, clip, op?: intersect|union|subtract|xor}",
        desc: "Polygon boolean. Returns [{outer, holes, area}]",
        run: region_clip,
    },
];

// ── Rings ─────────────────────────────────────────────────────────────────

/// Sample an arc into points (for polygon-only consumers: hatch clipping,
/// region booleans). Chord error ~ r/2000.
fn sample_arc(c: Point, r: f64, start: f64, sweep: f64, out: &mut Vec<Point>, include_start: bool) {
    let step = 2.0 * (1.0 - 5e-4f64).acos();
    let n = ((sweep.abs() / step).ceil() as usize).clamp(4, 2048);
    let first = if include_start { 0 } else { 1 };
    for i in first..=n {
        let a = start + sweep * i as f64 / n as f64;
        out.push(Point::new(c.x + r * a.cos(), c.y + r * a.sin()));
    }
}

/// A closed ring as abstract fill edges plus a sampled polygon.
struct Ring {
    edges: Vec<FillEdge>,
    poly: Vec<Point>,
}

fn ring_from_points(pts: Vec<Point>) -> Result<Ring, String> {
    if pts.len() < 3 {
        return Err("a boundary ring needs at least 3 points".into());
    }
    Ok(Ring {
        edges: pts.iter().map(|p| FillEdge::LineTo(*p)).collect(),
        poly: pts,
    })
}

fn ring_circle(c: Point, r: f64) -> Result<Ring, String> {
    if r <= 0.0 {
        return Err("circle ring radius must be > 0".into());
    }
    let mut poly = Vec::new();
    sample_arc(c, r, 0.0, TAU, &mut poly, true);
    poly.pop(); // last == first
    Ok(Ring {
        edges: vec![FillEdge::ArcTo {
            center: c,
            radius: r,
            start_angle: 0.0,
            end_angle: TAU,
        }],
        poly,
    })
}

/// Parse a ring: array of points, {center, radius}, or an entity reference
/// (circle, closed polyline, polyline with bulges).
fn ring_val(doc: &Document, v: &Value) -> Result<Ring, String> {
    match v {
        Value::Array(a) => {
            let pts = a.iter().map(point_val).collect::<Result<Vec<_>, _>>()?;
            ring_from_points(pts)
        }
        Value::Object(o)
            if o.contains_key("center") && o.contains_key("radius") && !o.contains_key("id") =>
        {
            let c = point_val(&o["center"])?;
            let r = o["radius"].as_f64().ok_or("radius must be a number")?;
            ring_circle(c, r)
        }
        _ => {
            let id = entity_id_val(v)?;
            match shape_of(doc, id)? {
                Shape::Circle(c) => ring_circle(c.center, c.radius),
                Shape::Polyline { points, .. } => ring_from_points(points),
                Shape::LwPolyline { vertices, .. } => lw_ring(vertices),
                _ => Err(format!(
                    "entity e_{} can't be used as a boundary (use a circle or polyline)",
                    id.0
                )),
            }
        }
    }
}

/// Fill ring from bulge vertices. FillEdge arcs are counter-clockwise, so
/// a ring whose arcs are all clockwise is reversed first.
fn lw_ring(mut v: Vec<LwVertex>) -> Result<Ring, String> {
    let n = v.len();
    if n < 2 {
        return Err("polyline boundary needs at least 2 vertices".into());
    }
    let has_ccw = v.iter().any(|x| x.bulge > 1e-12);
    let has_cw = v.iter().any(|x| x.bulge < -1e-12);
    if has_ccw && has_cw {
        return Err(
            "polyline boundaries with both CW and CCW arc segments are not supported".into(),
        );
    }
    if has_cw {
        // Reverse: segment i (v[i]->v[i+1], bulge b_i) becomes v[i+1]->v[i] with -b_i.
        let pts: Vec<Point> = v.iter().rev().map(|x| x.point).collect();
        let mut bulges: Vec<f64> = Vec::with_capacity(n);
        for i in 0..n {
            // new segment i goes from pts[i] = v[n-1-i] to pts[i+1] = v[n-2-i]
            let orig = (2 * n - 2 - i) % n; // segment v[n-2-i] -> v[n-1-i]
            bulges.push(-v[orig].bulge);
        }
        v = pts
            .into_iter()
            .zip(bulges)
            .map(|(point, bulge)| LwVertex { point, bulge })
            .collect();
    }
    let mut edges = Vec::new();
    let mut poly = Vec::new();
    for i in 0..n {
        let p0 = v[i].point;
        let p1 = v[(i + 1) % n].point;
        match construct::bulge_arc(p0, p1, v[i].bulge) {
            Some((c, r, s, e)) => {
                let sweep = (e - s).rem_euclid(TAU);
                edges.push(FillEdge::ArcTo {
                    center: c,
                    radius: r,
                    start_angle: s,
                    end_angle: s + sweep,
                });
                let first = poly.is_empty();
                sample_arc(c, r, s, sweep, &mut poly, first);
            }
            None => {
                edges.push(FillEdge::LineTo(p1));
                if poly.is_empty() {
                    poly.push(p0);
                }
                poly.push(p1);
            }
        }
    }
    if poly.len() > 1 && (poly[0] - *poly.last().expect("non-empty")).hypot() < 1e-9 {
        poly.pop();
    }
    Ok(Ring { edges, poly })
}

/// List of rings for region booleans: a single ring (array of points), an
/// array of rings / entity references, or a single entity reference.
fn rings_val(doc: &Document, v: &Value) -> Result<Vec<Vec<Point>>, String> {
    if let Value::Array(a) = v {
        let single = a
            .first()
            .and_then(|f| f.as_array())
            .is_some_and(|f| f.first().is_some_and(|x| x.is_number()));
        if single {
            return Ok(vec![ring_val(doc, v)?.poly]);
        }
        return a.iter().map(|r| ring_val(doc, r).map(|x| x.poly)).collect();
    }
    Ok(vec![ring_val(doc, v)?.poly])
}

fn parse_region(
    doc: &Document,
    boundary: &Value,
    holes: &Option<Vec<Value>>,
) -> Result<(Ring, Vec<Ring>), String> {
    let outer = ring_val(doc, boundary)?;
    let holes = holes
        .iter()
        .flatten()
        .map(|h| ring_val(doc, h))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((outer, holes))
}

// ── Methods ───────────────────────────────────────────────────────────────

fn add_hatch(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        boundary: Value,
        #[serde(default)]
        holes: Option<Vec<Value>>,
        #[serde(default = "default_hatch_angle")]
        angle: f64,
        #[serde(default = "default_hatch_spacing")]
        spacing: f64,
        #[serde(default)]
        pattern: Option<String>,
        #[serde(flatten)]
        style: Style,
    }
    let a: A = parse_args(args)?;
    let pattern = a
        .pattern
        .clone()
        .unwrap_or_else(|| "lines".into())
        .to_ascii_uppercase();
    if pattern == "SOLID" {
        return add_fill(doc, args);
    }
    if a.spacing.is_nan() || a.spacing <= 0.0 {
        return Err("hatch spacing must be > 0".into());
    }
    let (outer, holes) = parse_region(doc, &a.boundary, &a.holes)?;
    let mut rings = vec![outer.poly];
    rings.extend(holes.into_iter().map(|h| h.poly));
    let angles: Vec<f64> = match pattern.as_str() {
        "LINES" | "ANSI31" => vec![a.angle],
        "CROSS" | "ANSI37" | "NET" => vec![a.angle, a.angle + 90.0],
        o => return Err(format!("unknown hatch pattern '{o}' (lines|cross|solid)")),
    };
    let mut ids = Vec::new();
    for ang in angles {
        for (p, q) in hatch::hatch_lines_for_rings(&rings, ang.to_radians(), a.spacing) {
            let id = add_styled(doc, Shape::Line(Line::new(p, q)), &a.style);
            ids.push(format!("e_{}", id.0));
        }
    }
    ok(json!({ "lines": ids.len(), "ids": ids }))
}

fn default_hatch_angle() -> f64 {
    45.0
}

fn default_hatch_spacing() -> f64 {
    5.0
}

fn add_fill(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        boundary: Value,
        #[serde(default)]
        holes: Option<Vec<Value>>,
        #[serde(flatten)]
        style: Style,
    }
    let a: A = parse_args(args)?;
    let (outer, holes) = parse_region(doc, &a.boundary, &a.holes)?;
    let id = add_styled(
        doc,
        Shape::SolidFill {
            boundary: outer.edges,
            holes: holes.into_iter().map(|h| h.edges).collect(),
        },
        &a.style,
    );
    ok(ent_json(doc, id))
}

fn region_clip(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        subject: Value,
        clip: Value,
        #[serde(default)]
        op: Option<String>,
    }
    let a: A = parse_args(args)?;
    let op = region::BoolOp::parse(a.op.as_deref())?;
    let conv = |rs: Vec<Vec<Point>>| -> Vec<Vec<[f64; 2]>> {
        rs.into_iter()
            .map(|r| r.into_iter().map(|p| [p.x, p.y]).collect())
            .collect()
    };
    let s = conv(rings_val(doc, &a.subject)?);
    let c = conv(rings_val(doc, &a.clip)?);
    let out: Vec<Value> = region::boolean(&s, &c, op)
        .iter()
        .map(|r| json!({ "outer": r.outer, "holes": r.holes, "area": region::region_area(r) }))
        .collect();
    ok(json!(out))
}
