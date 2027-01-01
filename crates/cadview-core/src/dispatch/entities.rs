//! Adding entities: lines, circles, arcs, polylines, splines and text.

use super::args::{
    add_styled, ent_json, entity_result, ok, parse_args, parse_vertices, pt, text_height,
    verts_to_shape, Style, R,
};
use super::Method;
use crate::annotate::{self, HAlign, VAlign};
use crate::document::Document;
use crate::spline;
use crate::types::Shape;
use kurbo::{Circle, Line, Point};
use serde::Deserialize;
use serde_json::json;
use std::f64::consts::PI;

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "addLine",
        args: "{start, end, layer?, color?, linetype?, lineweight?, transparency?}",
        desc: "Add line",
        run: add_line,
    },
    Method {
        name: "addCircle",
        args: "{center, radius, layer?, color?, linetype?, lineweight?, transparency?}",
        desc: "Add circle",
        run: add_circle,
    },
    Method {
        name: "addArc",
        args: "{center, radius, from?, to?, p1?, p2?, shortest?, layer?, color?, linetype?, lineweight?, transparency?}",
        desc: "Add arc (degrees or point-based)",
        run: add_arc,
    },
    Method {
        name: "addPolyline",
        args: "{points: [x,y] | [x,y,bulge], closed?, bulges?, layer?, color?, ...}",
        desc: "Add polyline; nonzero bulge makes that segment an arc",
        run: add_polyline,
    },
    Method {
        name: "addSpline",
        args: "{points, fit?, degree?, closed?, layer?, color?, ...}",
        desc: "Add B-spline: control points, or fit=true to pass through the points",
        run: add_spline,
    },
    Method {
        name: "addText",
        args: "{text, at, height?, rotation?, align?, valign?, layer?, color?}",
        desc: "Add single-line TEXT. rotation in degrees; align left|center|right; valign baseline|middle|top",
        run: add_text,
    },
];

fn add_line(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        start: [f64; 2],
        end: [f64; 2],
        #[serde(flatten)]
        style: Style,
    }
    let a: Args = parse_args(args)?;
    let line = Line::new(pt(a.start), pt(a.end));
    let id = add_styled(doc, Shape::Line(line), &a.style);
    entity_result(doc, id)
}

fn add_circle(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        center: [f64; 2],
        radius: f64,
        #[serde(flatten)]
        style: Style,
    }
    let a: Args = parse_args(args)?;
    let circle = Circle::new(pt(a.center), a.radius);
    let id = add_styled(doc, Shape::Circle(circle), &a.style);
    entity_result(doc, id)
}

fn add_arc(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        center: [f64; 2],
        radius: f64,
        #[serde(default)]
        from: f64,
        #[serde(default = "default_arc_to")]
        to: f64,
        #[serde(default)]
        shortest: bool,
        // Point-based alternative: pass p1/p2 instead of from/to
        #[serde(default)]
        p1: Option<[f64; 2]>,
        #[serde(default)]
        p2: Option<[f64; 2]>,
        #[serde(flatten)]
        style: Style,
    }
    let a: Args = parse_args(args)?;
    let center = pt(a.center);

    let (mut from_rad, mut to_rad) = if let (Some(p1), Some(p2)) = (a.p1, a.p2) {
        // Point-based: compute angles from tangent points, always shortest
        let a1 = (p1[1] - a.center[1]).atan2(p1[0] - a.center[0]);
        let a2 = (p2[1] - a.center[1]).atan2(p2[0] - a.center[0]);
        // Pick the order that gives the short arc (CCW sweep < PI)
        let mut sweep = a2 - a1;
        if sweep < 0.0 {
            sweep += 2.0 * PI;
        }
        if sweep > PI {
            (a2, a1) // swap to get the short arc
        } else {
            (a1, a2)
        }
    } else {
        (a.from.to_radians(), a.to.to_radians())
    };

    if a.shortest {
        let mut sweep = to_rad - from_rad;
        while sweep < 0.0 {
            sweep += 2.0 * PI;
        }
        while sweep >= 2.0 * PI {
            sweep -= 2.0 * PI;
        }
        if sweep > PI {
            std::mem::swap(&mut from_rad, &mut to_rad);
        }
    }

    let arc = Shape::Arc {
        center,
        radius: a.radius,
        start_angle: from_rad,
        end_angle: to_rad,
    };
    let id = add_styled(doc, arc, &a.style);
    entity_result(doc, id)
}

fn default_arc_to() -> f64 {
    360.0
}

fn add_polyline(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        points: Vec<Vec<f64>>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        bulges: Option<Vec<f64>>,
        #[serde(flatten)]
        style: Style,
    }
    let a: A = parse_args(args)?;
    let v = parse_vertices(&a.points, &a.bulges)?;
    let id = add_styled(doc, verts_to_shape(v, a.closed), &a.style);
    ok(ent_json(doc, id))
}

fn add_spline(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        points: Vec<[f64; 2]>,
        #[serde(default)]
        fit: bool,
        #[serde(default = "default_degree")]
        degree: usize,
        #[serde(default)]
        closed: bool,
        #[serde(flatten)]
        style: Style,
    }
    let a: A = parse_args(args)?;
    let mut pts: Vec<Point> = a.points.iter().map(|p| pt(*p)).collect();
    if pts.len() < 2 {
        return Err("spline needs at least 2 points".into());
    }
    if a.degree < 1 {
        return Err("spline degree must be >= 1".into());
    }
    if a.closed && (pts[0] - *pts.last().expect("non-empty")).hypot() > 1e-12 {
        pts.push(pts[0]);
    }
    let (degree, knots, ctrl) = if a.fit {
        spline::interpolate(&pts, a.degree)?
    } else {
        let p = a.degree.min(pts.len() - 1);
        (p, spline::clamped_knots(pts.len(), p), pts)
    };
    let id = add_styled(
        doc,
        Shape::Spline {
            degree: degree as i32,
            knots,
            control_points: ctrl,
            closed: false,
        },
        &a.style,
    );
    ok(ent_json(doc, id))
}

fn default_degree() -> usize {
    3
}

fn add_text(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        text: String,
        at: [f64; 2],
        #[serde(default = "text_height")]
        height: f64,
        /// Degrees, CCW.
        #[serde(default)]
        rotation: f64,
        #[serde(default)]
        align: Option<String>,
        #[serde(default)]
        valign: Option<String>,
        #[serde(flatten)]
        style: Style,
    }
    let a: A = parse_args(args)?;
    if a.height <= 0.0 {
        return Err("text height must be > 0".into());
    }
    let h = HAlign::parse(a.align.as_deref())?;
    let v = VAlign::parse(a.valign.as_deref())?;
    let rot = a.rotation.to_radians();
    let pos = annotate::aligned_text_position(&a.text, pt(a.at), a.height, rot, h, v);
    let id = add_styled(
        doc,
        Shape::Text {
            text: a.text.clone(),
            position: pos,
            height: a.height,
            rotation: rot,
        },
        &a.style,
    );
    let width = crate::text::text_width(&a.text, a.height);
    ok(json!({
        "id": format!("e_{}", id.0),
        "width": width,
        "height": a.height,
        "at": a.at,
        "position": [pos.x, pos.y],
        "rotation": a.rotation,
    }))
}
