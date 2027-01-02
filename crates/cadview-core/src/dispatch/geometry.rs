//! Pure geometry: intersections, tangents, projections, distances. Nothing
//! here changes the document.

use super::args::{entity_id_val, line_val, ok, parse_args, parse_entity_id, pt, shape_of, R};
use super::Method;
use crate::construct;
use crate::document::{Document, EntityJson};
use crate::geo;
use crate::hatch::entity_endpoints;
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "lineLineIntersection",
        args: "{l1, l2, segments?}",
        desc: "Intersection of two lines (point pairs or line ids); null if parallel/missing",
        run: line_line_intersection,
    },
    Method {
        name: "lineCircleIntersection",
        args: "{line, center, radius}",
        desc: "Line/circle intersections",
        run: line_circle_intersection,
    },
    Method {
        name: "circleCircleIntersection",
        args: "{c1, r1, c2, r2}",
        desc: "Circle/circle intersections",
        run: circle_circle_intersection,
    },
    Method {
        name: "tangentLines",
        args: "{c1, r1, c2, r2, kind?: outer|inner}",
        desc: "Tangent lines to two circles: [[p1, p2], ...]",
        run: tangent_lines,
    },
    Method {
        name: "tangentFromPoint",
        args: "{point, center, radius}",
        desc: "Tangent points on a circle seen from a point",
        run: tangent_from_point,
    },
    Method {
        name: "projectOntoCircle",
        args: "{point, center, radius}",
        desc: "Nearest point on circle",
        run: project_onto_circle,
    },
    Method {
        name: "projectOnto",
        args: "{point, line}",
        desc: "Perpendicular projection onto line",
        run: project_onto,
    },
    Method {
        name: "angleOf",
        args: "{point, center}",
        desc: "Angle in degrees from center to point",
        run: angle_of,
    },
    Method {
        name: "distance",
        args: "{a, b}",
        desc: "Distance between points",
        run: distance,
    },
    Method {
        name: "midpoint",
        args: "{a, b}",
        desc: "Midpoint of two points",
        run: midpoint,
    },
    Method {
        name: "direction",
        args: "{a, b}",
        desc: "Direction a->b in degrees",
        run: direction,
    },
    Method {
        name: "pointsAlong",
        args: "{id, at?: [distance], count?}",
        desc: "A curve's length, and its points and directions at distances from its start (or count evenly spaced ones)",
        run: points_along,
    },
    Method {
        name: "connectedTo",
        args: "{id, tolerance?}",
        desc: "Entities sharing an endpoint",
        run: connected_to,
    },
];

fn line_line_intersection(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        l1: Value,
        l2: Value,
        #[serde(default)]
        segments: bool,
    }
    let a: A = parse_args(args)?;
    let (p0, p1) = line_val(doc, &a.l1)?;
    let (q0, q1) = line_val(doc, &a.l2)?;
    ok(
        match construct::line_line_intersection(p0, p1, q0, q1, a.segments) {
            Some(p) => json!([p.x, p.y]),
            None => Value::Null,
        },
    )
}

fn line_circle_intersection(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        line: [[f64; 2]; 2],
        center: [f64; 2],
        radius: f64,
    }
    let a: Args = parse_args(args)?;
    let pts = geo::line_circle_intersection(pt(a.line[0]), pt(a.line[1]), pt(a.center), a.radius);
    let result: Vec<[f64; 2]> = pts.iter().map(|p| [p.x, p.y]).collect();
    Ok(json!(result).to_string())
}

fn circle_circle_intersection(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        c1: [f64; 2],
        r1: f64,
        c2: [f64; 2],
        r2: f64,
    }
    let a: Args = parse_args(args)?;
    let pts = geo::circle_circle_intersection(pt(a.c1), a.r1, pt(a.c2), a.r2);
    let result: Vec<[f64; 2]> = pts.iter().map(|p| [p.x, p.y]).collect();
    Ok(json!(result).to_string())
}

fn tangent_lines(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        c1: [f64; 2],
        r1: f64,
        c2: [f64; 2],
        r2: f64,
        #[serde(default)]
        kind: Option<String>,
    }
    let a: A = parse_args(args)?;
    let inner = match a.kind.as_deref().unwrap_or("outer") {
        "outer" | "external" => false,
        "inner" | "internal" | "cross" => true,
        o => return Err(format!("unknown tangent kind '{o}' (outer|inner)")),
    };
    let lines = construct::tangent_lines(pt(a.c1), a.r1, pt(a.c2), a.r2, inner);
    let v: Vec<[[f64; 2]; 2]> = lines
        .iter()
        .map(|(p, q)| [[p.x, p.y], [q.x, q.y]])
        .collect();
    ok(json!(v))
}

fn tangent_from_point(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        point: [f64; 2],
        center: [f64; 2],
        radius: f64,
    }
    let a: A = parse_args(args)?;
    let pts = construct::tangent_from_point(pt(a.point), pt(a.center), a.radius);
    let v: Vec<[f64; 2]> = pts.iter().map(|p| [p.x, p.y]).collect();
    ok(json!(v))
}

fn project_onto_circle(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        point: [f64; 2],
        center: [f64; 2],
        radius: f64,
    }
    let a: Args = parse_args(args)?;
    let p = geo::project_onto_circle(pt(a.point), pt(a.center), a.radius);
    Ok(json!([p.x, p.y]).to_string())
}

fn project_onto(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        point: [f64; 2],
        line: [[f64; 2]; 2],
    }
    let a: Args = parse_args(args)?;
    let p = geo::project_onto(pt(a.point), pt(a.line[0]), pt(a.line[1]));
    Ok(json!([p.x, p.y]).to_string())
}

fn angle_of(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        point: [f64; 2],
        center: [f64; 2],
    }
    let a: Args = parse_args(args)?;
    let deg = geo::angle_of(pt(a.point), pt(a.center));
    Ok(json!(deg).to_string())
}

fn distance(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        a: [f64; 2],
        b: [f64; 2],
    }
    let a: Args = parse_args(args)?;
    let d = geo::distance(pt(a.a), pt(a.b));
    Ok(json!(d).to_string())
}

fn midpoint(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        a: [f64; 2],
        b: [f64; 2],
    }
    let a: Args = parse_args(args)?;
    let m = geo::midpoint(pt(a.a), pt(a.b));
    Ok(json!([m.x, m.y]).to_string())
}

fn direction(_doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        a: [f64; 2],
        b: [f64; 2],
    }
    let a: Args = parse_args(args)?;
    let d = geo::direction(pt(a.a), pt(a.b));
    Ok(json!(d).to_string())
}

/// Most points one call gives.
const MAX_ALONG: usize = 100_000;

fn points_along(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        id: Value,
        #[serde(default)]
        at: Option<Vec<f64>>,
        #[serde(default)]
        count: Option<usize>,
    }
    let a: A = parse_args(args)?;
    let id = entity_id_val(&a.id)?;
    let curve = crate::along::Along::of(&shape_of(doc, id)?)
        .map_err(|e| format!("pointsAlong: entity e_{}: {e}", id.0))?;
    let length = curve.length();
    let at = match (a.at, a.count) {
        (Some(_), Some(_)) => return Err("pointsAlong: give at or count, not both".into()),
        (at, None) => at.unwrap_or_default(),
        (None, Some(n)) if n < 2 => return Err("pointsAlong: count is 2 or more".into()),
        (None, Some(n)) => (0..n.min(MAX_ALONG + 1))
            .map(|i| length * i as f64 / (n - 1) as f64)
            .collect(),
    };
    if at.len() > MAX_ALONG {
        return Err(format!("pointsAlong: at most {MAX_ALONG} points a call"));
    }
    let (points, directions): (Vec<_>, Vec<_>) = at
        .iter()
        .map(|s| curve.at(*s))
        .map(|(p, d)| ([p.x, p.y], [d.x, d.y]))
        .unzip();
    ok(json!({
        "length": length,
        "closed": curve.closed,
        "at": at,
        "points": points,
        "directions": directions,
    }))
}

fn connected_to(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        id: String,
        #[serde(default = "default_tolerance")]
        tolerance: f64,
    }
    let a: Args = parse_args(args)?;
    let eid = parse_entity_id(&a.id)?;
    let ent = doc
        .entity(eid)
        .ok_or(format!("entity {} not found", a.id))?;
    let tol = a.tolerance;

    // Collect endpoints of the source entity
    let src_pts = entity_endpoints(&ent.shape);
    if src_pts.is_empty() {
        return Ok("[]".to_string());
    }

    // Find all other entities sharing an endpoint within tolerance
    let mut connected: Vec<EntityJson> = Vec::new();
    for other in &doc.entities {
        if other.id == eid {
            continue;
        }
        let other_pts = entity_endpoints(&other.shape);
        let shares = src_pts
            .iter()
            .any(|sp| other_pts.iter().any(|op| geo::distance(*sp, *op) < tol));
        if shares {
            connected.push(other.to_json(doc));
        }
    }
    serde_json::to_string(&connected).map_err(|e| e.to_string())
}

fn default_tolerance() -> f64 {
    0.01
}
