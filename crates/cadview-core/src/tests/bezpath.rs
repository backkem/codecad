//! Shapes as exact Bezier paths.

use crate::*;
use kurbo::{BezPath, Circle, Line, ParamCurve, Point};
use std::f64::consts::PI;

// ── to_bezpath tests ──────────────────────────────────────────

#[test]
fn line_to_bezpath() {
    let s = Shape::Line(Line::new(Point::new(0.0, 0.0), Point::new(10.0, 5.0)));
    let path = s.to_bezpath().unwrap();
    let els: Vec<_> = path.elements().to_vec();
    assert_eq!(els.len(), 2);
    assert!(matches!(els[0], kurbo::PathEl::MoveTo(_)));
    assert!(matches!(els[1], kurbo::PathEl::LineTo(_)));
}

#[test]
fn circle_to_bezpath() {
    let s = Shape::Circle(Circle::new(Point::new(5.0, 5.0), 3.0));
    let path = s.to_bezpath().unwrap();
    let els: Vec<_> = path.elements().to_vec();
    assert!(els.len() >= 4);
    assert!(matches!(els[0], kurbo::PathEl::MoveTo(_)));
    assert!(matches!(els.last().unwrap(), kurbo::PathEl::ClosePath));
}

#[test]
fn arc_to_bezpath_endpoints() {
    let center = Point::new(0.0, 0.0);
    let r = 10.0;
    let s = Shape::Arc {
        center,
        radius: r,
        start_angle: 0.0,
        end_angle: PI / 2.0,
    };
    let path = s.to_bezpath().unwrap();
    let els: Vec<_> = path.elements().to_vec();
    if let kurbo::PathEl::MoveTo(p) = els[0] {
        assert!((p.x - r).abs() < 0.5, "start x should be ~{r}, got {}", p.x);
        assert!(p.y.abs() < 0.5, "start y should be ~0, got {}", p.y);
    } else {
        panic!("expected MoveTo");
    }
    let end = path.segments().last().unwrap().end();
    assert!(end.x.abs() < 0.5, "end x should be ~0, got {}", end.x);
    assert!(
        (end.y - r).abs() < 0.5,
        "end y should be ~{r}, got {}",
        end.y
    );
}

#[test]
fn polyline_to_bezpath() {
    let s = Shape::Polyline {
        points: vec![
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(1.0, 1.0),
        ],
        closed: true,
    };
    let path = s.to_bezpath().unwrap();
    let els: Vec<_> = path.elements().to_vec();
    assert_eq!(els.len(), 4);
    assert!(matches!(els.last().unwrap(), kurbo::PathEl::ClosePath));
}

#[test]
fn lwpolyline_straight_to_bezpath() {
    let s = Shape::LwPolyline {
        vertices: vec![
            LwVertex {
                point: Point::new(0.0, 0.0),
                bulge: 0.0,
            },
            LwVertex {
                point: Point::new(10.0, 0.0),
                bulge: 0.0,
            },
            LwVertex {
                point: Point::new(10.0, 10.0),
                bulge: 0.0,
            },
        ],
        closed: false,
    };
    let path = s.to_bezpath().unwrap();
    let els: Vec<_> = path.elements().to_vec();
    assert_eq!(els.len(), 3);
}

#[test]
fn lwpolyline_bulge_to_bezpath() {
    let s = Shape::LwPolyline {
        vertices: vec![
            LwVertex {
                point: Point::new(0.0, 0.0),
                bulge: 1.0,
            },
            LwVertex {
                point: Point::new(10.0, 0.0),
                bulge: 0.0,
            },
        ],
        closed: false,
    };
    let path = s.to_bezpath().unwrap();
    let els: Vec<_> = path.elements().to_vec();
    assert!(els.len() >= 2);
    assert!(
        els.iter().any(|e| matches!(e, kurbo::PathEl::CurveTo(..))),
        "bulge arc should produce CurveTo elements"
    );
}

#[test]
fn curve_path_to_bezpath() {
    let mut bp = BezPath::new();
    bp.move_to(Point::new(0.0, 0.0));
    bp.curve_to(
        Point::new(1.0, 2.0),
        Point::new(3.0, 2.0),
        Point::new(4.0, 0.0),
    );
    let s = Shape::CurvePath {
        path: bp.clone(),
        closed: false,
    };
    let path = s.to_bezpath().unwrap();
    assert_eq!(path.elements().len(), bp.elements().len());
}

#[test]
fn ellipse_to_bezpath() {
    let s = Shape::Ellipse {
        center: Point::new(0.0, 0.0),
        major_axis: (10.0, 0.0),
        minor_ratio: 0.5,
        start_param: 0.0,
        end_param: 2.0 * PI,
    };
    let path = s.to_bezpath().unwrap();
    assert!(path.elements().len() >= 4);
}

#[test]
fn block_insert_returns_none() {
    let s = Shape::BlockInsert {
        block_name: "X".to_string(),
        position: Point::ZERO,
        rotation: 0.0,
        x_scale: 1.0,
        y_scale: 1.0,
    };
    assert!(s.to_bezpath().is_none());
}

#[test]
fn text_returns_none() {
    let s = Shape::Text {
        text: "hello".to_string(),
        position: Point::ZERO,
        height: 10.0,
        rotation: 0.0,
    };
    assert!(s.to_bezpath().is_none());
}

#[test]
fn solid_fill_to_bezpath() {
    let s = Shape::SolidFill {
        boundary: vec![
            FillEdge::LineTo(Point::new(0.0, 0.0)),
            FillEdge::LineTo(Point::new(10.0, 0.0)),
            FillEdge::LineTo(Point::new(10.0, 10.0)),
            FillEdge::LineTo(Point::new(0.0, 10.0)),
        ],
        holes: vec![vec![
            FillEdge::LineTo(Point::new(2.0, 2.0)),
            FillEdge::LineTo(Point::new(8.0, 2.0)),
            FillEdge::LineTo(Point::new(8.0, 8.0)),
            FillEdge::LineTo(Point::new(2.0, 8.0)),
        ]],
    };
    let path = s.to_bezpath().unwrap();
    let moves = path
        .elements()
        .iter()
        .filter(|e| matches!(e, kurbo::PathEl::MoveTo(_)))
        .count();
    assert_eq!(moves, 2, "should have 2 MoveTo elements (boundary + hole)");
}
