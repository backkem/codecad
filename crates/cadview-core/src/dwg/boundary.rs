//! Hatch boundaries: a DWG boundary path as abstract [`FillEdge`]s and back.

use std::f64::consts::{PI, TAU};

use acadrust::entities::{
    BoundaryEdge, BoundaryPath, CircularArcEdge, EllipticArcEdge, LineEdge, LwVertex, PolylineEdge,
    SplineEdge,
};
use acadrust::types::{Vector2, Vector3};
use kurbo::{Line, Point};

use crate::types::{FillEdge, Shape};

/// Convert FillEdge sequence to acadrust BoundaryPath edges.
pub(super) fn fill_edges_to_boundary_path(edges: &[FillEdge], path: &mut BoundaryPath) {
    // The boundary is closed: it starts where its last edge ends.
    let mut prev = edges.last().and_then(FillEdge::end).unwrap_or(Point::ZERO);
    for edge in edges {
        match edge {
            // A point the boundary is at already needs no edge.
            FillEdge::LineTo(p) if meets(prev, *p) && edges.len() > 1 => {}
            FillEdge::LineTo(p) => {
                path.add_edge(BoundaryEdge::Line(LineEdge {
                    start: Vector2::new(prev.x, prev.y),
                    end: Vector2::new(p.x, p.y),
                }));
            }
            FillEdge::ArcTo {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                path.add_edge(BoundaryEdge::CircularArc(CircularArcEdge {
                    center: Vector2::new(center.x, center.y),
                    radius: *radius,
                    start_angle: *start_angle,
                    end_angle: *end_angle,
                    // ArcTo is always counter-clockwise (a full circle has
                    // sweep 2π).
                    counter_clockwise: true,
                }));
            }
            // A clockwise circular arc (see `clockwise_arc`).
            FillEdge::EllipseArcTo {
                center,
                major_axis: (radius, 0.0),
                minor_ratio: -1.0,
                start_param,
                end_param,
            } if *radius > 0.0 => {
                path.add_edge(BoundaryEdge::CircularArc(CircularArcEdge {
                    center: Vector2::new(center.x, center.y),
                    radius: *radius,
                    start_angle: *start_param,
                    end_angle: *end_param,
                    counter_clockwise: false,
                }));
            }
            FillEdge::EllipseArcTo {
                center,
                major_axis,
                minor_ratio,
                start_param,
                end_param,
            } => {
                // The parameters of a mirrored ellipse are the negated ones
                // a DWG stores for a clockwise edge.
                path.add_edge(BoundaryEdge::EllipticArc(EllipticArcEdge {
                    center: Vector2::new(center.x, center.y),
                    major_axis_endpoint: Vector2::new(major_axis.0, major_axis.1),
                    minor_axis_ratio: minor_ratio.abs(),
                    start_angle: *start_param,
                    end_angle: *end_param,
                    counter_clockwise: *minor_ratio >= 0.0,
                }));
            }
            FillEdge::SplineTo {
                degree,
                knots,
                control_points,
            } => {
                path.add_edge(BoundaryEdge::Spline(SplineEdge {
                    degree: *degree,
                    rational: false,
                    periodic: false,
                    knots: knots.clone(),
                    control_points: control_points
                        .iter()
                        .map(|p| Vector3::new(p.x, p.y, 1.0))
                        .collect(),
                    fit_points: Vec::new(),
                    start_tangent: Vector2::new(0.0, 0.0),
                    end_tangent: Vector2::new(0.0, 0.0),
                }));
            }
            FillEdge::PolylineTo(pts) => {
                let mut from = prev;
                for p in pts {
                    path.add_edge(BoundaryEdge::Line(LineEdge {
                        start: Vector2::new(from.x, from.y),
                        end: Vector2::new(p.x, p.y),
                    }));
                    from = *p;
                }
            }
        }
        prev = edge.end().unwrap_or(prev);
    }
}

/// The vertices of a polyline boundary edge, which stores each bulge as z.
fn bulge_vertices(pe: &PolylineEdge) -> Vec<LwVertex> {
    pe.vertices
        .iter()
        .map(|v| LwVertex {
            location: Vector2::new(v.x, v.y),
            bulge: v.z,
            start_width: 0.0,
            end_width: 0.0,
        })
        .collect()
}

/// The start and end angle (or ellipse parameter) of an arc edge taken
/// counter-clockwise.
fn ccw_angles(start: f64, end: f64, counter_clockwise: bool) -> (f64, f64) {
    if counter_clockwise {
        (start, end)
    } else {
        opposite_angles(start, end)
    }
}

/// The angles of an arc edge when it runs the other way. A DWG stores a
/// clockwise edge's angles negated: it runs from -start down to -end.
fn opposite_angles(start: f64, end: f64) -> (f64, f64) {
    let sweep = if end < start {
        end - start + TAU
    } else {
        end - start
    };
    let from = (-end).rem_euclid(TAU);
    (from, from + sweep)
}

/// A clockwise arc as a fill edge, from the negated angles a DWG stores.
/// [`FillEdge::ArcTo`] only runs counter-clockwise, so it is a circle whose
/// minor axis is mirrored.
fn clockwise_arc(center: Point, radius: f64, start: f64, end: f64) -> FillEdge {
    FillEdge::EllipseArcTo {
        center,
        major_axis: (radius, 0.0),
        minor_ratio: -1.0,
        start_param: start,
        end_param: end,
    }
}

/// Which ways the arcs of a boundary run: (counter-clockwise, clockwise).
fn arc_directions(path: &BoundaryPath) -> (bool, bool) {
    let mut ccw = false;
    let mut cw = false;
    for edge in &path.edges {
        match edge {
            BoundaryEdge::CircularArc(CircularArcEdge {
                counter_clockwise, ..
            })
            | BoundaryEdge::EllipticArc(EllipticArcEdge {
                counter_clockwise, ..
            }) => {
                ccw |= *counter_clockwise;
                cw |= !*counter_clockwise;
            }
            BoundaryEdge::Polyline(pe) => {
                ccw |= pe.vertices.iter().any(|v| v.z > 1e-10);
                cw |= pe.vertices.iter().any(|v| v.z < -1e-10);
            }
            BoundaryEdge::Line(_) | BoundaryEdge::Spline(_) => {}
        }
    }
    (ccw, cw)
}

/// The same boundary walked the other way round.
fn reversed(path: &BoundaryPath) -> BoundaryPath {
    let mut back = BoundaryPath::with_flags(path.flags);
    for edge in path.edges.iter().rev() {
        back.add_edge(match edge {
            BoundaryEdge::Line(le) => BoundaryEdge::Line(LineEdge {
                start: le.end,
                end: le.start,
            }),
            BoundaryEdge::CircularArc(ca) => {
                let (start_angle, end_angle) = opposite_angles(ca.start_angle, ca.end_angle);
                BoundaryEdge::CircularArc(CircularArcEdge {
                    start_angle,
                    end_angle,
                    counter_clockwise: !ca.counter_clockwise,
                    ..ca.clone()
                })
            }
            BoundaryEdge::EllipticArc(ea) => {
                let (start_angle, end_angle) = opposite_angles(ea.start_angle, ea.end_angle);
                BoundaryEdge::EllipticArc(EllipticArcEdge {
                    start_angle,
                    end_angle,
                    counter_clockwise: !ea.counter_clockwise,
                    ..ea.clone()
                })
            }
            BoundaryEdge::Polyline(pe) => {
                // A bulge belongs to the segment after its vertex, which is
                // the segment before it on the way back.
                let n = pe.vertices.len();
                let vertices = (0..n)
                    .rev()
                    .map(|i| {
                        let v = &pe.vertices[i];
                        Vector3::new(v.x, v.y, -pe.vertices[(i + n - 1) % n].z)
                    })
                    .collect();
                BoundaryEdge::Polyline(PolylineEdge {
                    vertices,
                    is_closed: pe.is_closed,
                })
            }
            BoundaryEdge::Spline(se) => {
                let ends = se.knots.first().unwrap_or(&0.0) + se.knots.last().unwrap_or(&0.0);
                BoundaryEdge::Spline(SplineEdge {
                    knots: se.knots.iter().rev().map(|k| ends - k).collect(),
                    control_points: se.control_points.iter().rev().copied().collect(),
                    fit_points: se.fit_points.iter().rev().copied().collect(),
                    start_tangent: Vector2::new(-se.end_tangent.x, -se.end_tangent.y),
                    end_tangent: Vector2::new(-se.start_tangent.x, -se.start_tangent.y),
                    ..se.clone()
                })
            }
        });
    }
    back
}

/// Centre, radius and the angles of `p0` and `p1` on the arc a non-zero
/// bulge makes of the segment between them. `None` when they coincide.
fn bulge_arc(p0: Point, p1: Point, bulge: f64) -> Option<(Point, f64, f64, f64)> {
    let included = 4.0 * bulge.atan();
    let dx = p1.x - p0.x;
    let dy = p1.y - p0.y;
    let chord = (dx * dx + dy * dy).sqrt();
    if chord < 1e-12 {
        return None;
    }
    let radius = chord / (2.0 * (included / 2.0).sin().abs());
    let sagitta = bulge * chord / 2.0;
    let mx = (p0.x + p1.x) / 2.0;
    let my = (p0.y + p1.y) / 2.0;
    let nx = -dy / chord;
    let ny = dx / chord;
    let d = radius - sagitta.abs();
    let sign = if bulge > 0.0 { 1.0 } else { -1.0 };
    let cx = mx + sign * d * nx;
    let cy = my + sign * d * ny;
    Some((
        Point::new(cx, cy),
        radius,
        (p0.y - cy).atan2(p0.x - cx),
        (p1.y - cy).atan2(p1.x - cx),
    ))
}

/// Convert an LwPolyline to abstract FillEdge sequence, preserving
/// bulge arcs as arc edges instead of pre-tessellating them.
fn lwpolyline_to_edges(vertices: &[LwVertex], closed: bool) -> Vec<FillEdge> {
    let n = vertices.len();
    if n == 0 {
        return Vec::new();
    }

    let mut edges = Vec::new();
    let segments = if closed { n } else { n - 1 };

    // First vertex as the starting point
    let v0 = &vertices[0];
    edges.push(FillEdge::LineTo(Point::new(v0.location.x, v0.location.y)));

    for i in 0..segments {
        let j = (i + 1) % n;
        let vi = &vertices[i];
        let vj = &vertices[j];
        let p0 = Point::new(vi.location.x, vi.location.y);
        let p1 = Point::new(vj.location.x, vj.location.y);

        if vi.bulge.abs() < 1e-10 {
            edges.push(FillEdge::LineTo(p1));
        } else {
            let Some((center, radius, start_angle, end_angle)) = bulge_arc(p0, p1, vi.bulge) else {
                edges.push(FillEdge::LineTo(p1));
                continue;
            };
            edges.push(if vi.bulge > 0.0 {
                FillEdge::ArcTo {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                }
            } else {
                clockwise_arc(center, radius, -start_angle, -end_angle)
            });
        }
    }
    edges
}

/// Tessellate an ellipse (or elliptic arc) into polyline points.
fn ellipse_to_points(
    cx: f64,
    cy: f64,
    major_x: f64,
    major_y: f64,
    minor_ratio: f64,
    start_param: f64,
    end_param: f64,
) -> Vec<Point> {
    let major_len = (major_x * major_x + major_y * major_y).sqrt();
    if major_len < 1e-12 {
        return Vec::new();
    }

    let rot = major_y.atan2(major_x);
    let cos_r = rot.cos();
    let sin_r = rot.sin();
    let a = major_len;
    let b = major_len * minor_ratio;

    let mut sweep = end_param - start_param;
    if sweep <= 0.0 {
        sweep += 2.0 * PI;
    }

    let circumference_approx = PI * (3.0 * (a + b) - ((3.0 * a + b) * (a + 3.0 * b)).sqrt());
    let steps = ((circumference_approx * sweep / (2.0 * PI) / 2.0).ceil() as usize).clamp(16, 128);

    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = start_param + sweep * i as f64 / steps as f64;
        let lx = a * t.cos();
        let ly = b * t.sin();
        pts.push(Point::new(
            cx + lx * cos_r - ly * sin_r,
            cy + lx * sin_r + ly * cos_r,
        ));
    }
    pts
}

/// Evaluate a B-spline curve and return tessellated points.
fn spline_to_points(
    degree: i32,
    knots: &[f64],
    control_points: &[Vector3],
    fit_points: &[Vector3],
) -> Vec<Point> {
    let d = degree as usize;

    // If we have control points and knots, use De Boor evaluation
    if control_points.len() >= 2 && knots.len() > control_points.len() + d {
        let n = control_points.len();
        let t_min = knots[d];
        let t_max = knots[n];
        if (t_max - t_min).abs() < 1e-12 {
            return Vec::new();
        }

        let steps = (n * 8).clamp(32, 256);
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = t_min + (t_max - t_min) * i as f64 / steps as f64;
            let t = t.min(t_max - 1e-10); // avoid endpoint issues
            let p = de_boor(d, knots, control_points, t);
            pts.push(p);
        }
        return pts;
    }

    // Fallback: use fit points as polyline
    if fit_points.len() >= 2 {
        return fit_points.iter().map(|p| Point::new(p.x, p.y)).collect();
    }

    // Last resort: connect control points directly
    control_points
        .iter()
        .map(|p| Point::new(p.x, p.y))
        .collect()
}

/// De Boor's algorithm for B-spline evaluation at parameter t.
fn de_boor(degree: usize, knots: &[f64], cps: &[Vector3], t: f64) -> Point {
    // Find knot span
    let n = cps.len();
    let mut k = degree;
    for i in degree..n {
        if t >= knots[i] && t < knots[i + 1] {
            k = i;
            break;
        }
    }

    let mut d: Vec<[f64; 2]> = (0..=degree)
        .map(|j| {
            let idx = (k as isize - degree as isize + j as isize) as usize;
            let idx = idx.min(n - 1);
            [cps[idx].x, cps[idx].y]
        })
        .collect();

    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let idx = k as isize - degree as isize + j as isize;
            let left = knots[idx as usize];
            let right = knots[idx as usize + degree + 1 - r];
            let denom = right - left;
            if denom.abs() < 1e-12 {
                continue;
            }
            let alpha = (t - left) / denom;
            d[j][0] = (1.0 - alpha) * d[j - 1][0] + alpha * d[j][0];
            d[j][1] = (1.0 - alpha) * d[j - 1][1] + alpha * d[j][1];
        }
    }

    Point::new(d[degree][0], d[degree][1])
}

/// Convert a hatch boundary path to abstract FillEdge sequence.
/// All edge types stored parametrically for zoom-adaptive rendering.
///
/// A boundary whose arcs all run clockwise is read the other way round, so
/// that they become plain [`FillEdge::ArcTo`]s.
pub(super) fn boundary_path_to_edges(path: &BoundaryPath) -> Vec<FillEdge> {
    if arc_directions(path) == (false, true) {
        edges_in_order(&reversed(path))
    } else {
        edges_in_order(path)
    }
}

fn edges_in_order(path: &BoundaryPath) -> Vec<FillEdge> {
    let mut edges: Vec<FillEdge> = Vec::new();

    for edge in &path.edges {
        match edge {
            BoundaryEdge::Line(le) => {
                // Say where the line starts only if the edge before it ends
                // elsewhere.
                let start = Point::new(le.start.x, le.start.y);
                let joined = edges.last().and_then(FillEdge::end);
                if !joined.is_some_and(|end| meets(end, start)) {
                    edges.push(FillEdge::LineTo(start));
                }
                edges.push(FillEdge::LineTo(Point::new(le.end.x, le.end.y)));
            }
            BoundaryEdge::Polyline(pe) => {
                let verts = bulge_vertices(pe);
                // Preserve bulge arcs as abstract ArcTo edges
                edges.extend(lwpolyline_to_edges(&verts, pe.is_closed));
            }
            BoundaryEdge::CircularArc(ca) => {
                let center = Point::new(ca.center.x, ca.center.y);
                edges.push(if ca.counter_clockwise {
                    FillEdge::ArcTo {
                        center,
                        radius: ca.radius,
                        start_angle: ca.start_angle,
                        end_angle: ca.end_angle,
                    }
                } else {
                    clockwise_arc(center, ca.radius, ca.start_angle, ca.end_angle)
                });
            }
            BoundaryEdge::EllipticArc(ea) => {
                let direction = if ea.counter_clockwise { 1.0 } else { -1.0 };
                edges.push(FillEdge::EllipseArcTo {
                    center: Point::new(ea.center.x, ea.center.y),
                    major_axis: (ea.major_axis_endpoint.x, ea.major_axis_endpoint.y),
                    minor_ratio: direction * ea.minor_axis_ratio,
                    start_param: ea.start_angle,
                    end_param: ea.end_angle,
                });
            }
            BoundaryEdge::Spline(se) => {
                let cps: Vec<Point> = se
                    .control_points
                    .iter()
                    .map(|p| Point::new(p.x, p.y))
                    .collect();
                if !cps.is_empty() && se.knots.len() > cps.len() {
                    edges.push(FillEdge::SplineTo {
                        degree: se.degree,
                        knots: se.knots.clone(),
                        control_points: cps,
                    });
                } else {
                    // Fallback: fit points as polyline
                    let pts: Vec<Point> =
                        se.fit_points.iter().map(|p| Point::new(p.x, p.y)).collect();
                    if !pts.is_empty() {
                        edges.push(FillEdge::PolylineTo(pts));
                    }
                }
            }
        }
    }

    // The first line had nothing before it, but the ring closes on its start.
    if let (Some(BoundaryEdge::Line(_)), [FillEdge::LineTo(start), _, .., last]) =
        (path.edges.first(), edges.as_slice())
    {
        if last.end().is_some_and(|end| meets(end, *start)) {
            edges.remove(0);
        }
    }

    edges
}

/// Whether two ends of boundary edges are the same point.
fn meets(a: Point, b: Point) -> bool {
    (a - b).hypot() < 1e-9
}

/// Convert a hatch boundary path to renderable shapes (lines, arcs, polylines).
pub(super) fn hatch_boundary_to_shapes(path: &BoundaryPath) -> Vec<Shape> {
    let mut shapes = Vec::new();
    for edge in &path.edges {
        match edge {
            BoundaryEdge::Line(le) => {
                shapes.push(Shape::Line(Line::new(
                    Point::new(le.start.x, le.start.y),
                    Point::new(le.end.x, le.end.y),
                )));
            }
            BoundaryEdge::CircularArc(ca) => {
                let (start, end) = ccw_angles(ca.start_angle, ca.end_angle, ca.counter_clockwise);
                shapes.push(Shape::Arc {
                    center: Point::new(ca.center.x, ca.center.y),
                    radius: ca.radius,
                    start_angle: start,
                    end_angle: end,
                });
            }
            BoundaryEdge::Polyline(pe) => {
                // Convert to abstract shapes, preserving bulge arcs
                let verts = bulge_vertices(pe);
                let n = verts.len();
                let segments = if pe.is_closed { n } else { n.saturating_sub(1) };
                for i in 0..segments {
                    let j = (i + 1) % n;
                    let p0 = Point::new(verts[i].location.x, verts[i].location.y);
                    let p1 = Point::new(verts[j].location.x, verts[j].location.y);
                    if verts[i].bulge.abs() < 1e-10 {
                        shapes.push(Shape::Line(Line::new(p0, p1)));
                    } else {
                        let Some((center, radius, at_p0, at_p1)) =
                            bulge_arc(p0, p1, verts[i].bulge)
                        else {
                            continue;
                        };
                        // An Arc runs counter-clockwise.
                        let (start_angle, end_angle) = if verts[i].bulge > 0.0 {
                            (at_p0, at_p1)
                        } else {
                            (at_p1, at_p0)
                        };
                        shapes.push(Shape::Arc {
                            center,
                            radius,
                            start_angle,
                            end_angle,
                        });
                    }
                }
            }
            BoundaryEdge::EllipticArc(ea) => {
                let (start, end) = ccw_angles(ea.start_angle, ea.end_angle, ea.counter_clockwise);
                let pts = ellipse_to_points(
                    ea.center.x,
                    ea.center.y,
                    ea.major_axis_endpoint.x,
                    ea.major_axis_endpoint.y,
                    ea.minor_axis_ratio,
                    start,
                    end,
                );
                if pts.len() >= 2 {
                    shapes.push(Shape::Polyline {
                        points: pts,
                        closed: false,
                    });
                }
            }
            BoundaryEdge::Spline(se) => {
                // Convert spline edge control points to Vector3 for reuse
                let cps: Vec<Vector3> = se
                    .control_points
                    .iter()
                    .map(|p| Vector3::new(p.x, p.y, p.z))
                    .collect();
                let fit: Vec<Vector3> = se
                    .fit_points
                    .iter()
                    .map(|p| Vector3::new(p.x, p.y, 0.0))
                    .collect();
                let pts = spline_to_points(se.degree, &se.knots, &cps, &fit);
                if pts.len() >= 2 {
                    shapes.push(Shape::Polyline {
                        points: pts,
                        closed: false,
                    });
                }
            }
        }
    }
    shapes
}
