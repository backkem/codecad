//! A herringbone floor: a DWG hatch pattern of two dashed line families at
//! right angles, as a real drawing stores it, over a 3 x 3 m square.

use cadview_core::hatch::generate_dwg_hatch_fill;
use cadview_core::Shape;
use kurbo::{Line, Point};
use std::f64::consts::FRAC_PI_4;

const SIDE: f64 = 3000.0;

/// The pattern's segments over the square, as (45° family, 135° family).
fn families() -> (Vec<Line>, Vec<Line>) {
    let boundary = [(0.0, 0.0), (SIDE, 0.0), (SIDE, SIDE), (0.0, SIDE)].map(Point::from);
    let family = |angle: f64, dash_lengths: Vec<f64>| acadrust::entities::HatchPatternLine {
        angle,
        base_point: acadrust::types::Vector2::new(0.0, 0.0),
        offset: acadrust::types::Vector2::new(0.0, 265.2),
        dash_lengths,
    };
    let pattern = acadrust::entities::HatchPattern {
        name: "FP_7".to_string(),
        description: String::new(),
        lines: vec![
            family(FRAC_PI_4, vec![937.5, -562.5]),
            family(3.0 * FRAC_PI_4, vec![750.0, -562.5, 187.5, 0.0]),
        ],
    };
    let shapes = generate_dwg_hatch_fill(&boundary, &pattern, 0.0, 1.0, false)
        .expect("hatch within the segment limit");
    let lines = shapes.iter().map(|s| match s {
        Shape::Line(l) => *l,
        other => panic!("a pattern fill is lines, got {other:?}"),
    });
    // A direction in [0, 180) degrees, whichever way the segment runs.
    lines
        .filter(|l| l.p0.distance(l.p1) > 1e-6)
        .partition(|l| (direction(l) - FRAC_PI_4).abs() < 1e-3)
}

fn direction(l: &Line) -> f64 {
    let d = l.p1 - l.p0;
    d.y.atan2(d.x).rem_euclid(std::f64::consts::PI)
}

#[test]
fn both_families_run_at_their_angle_inside_the_boundary() {
    let (a, b) = families();
    assert!(!a.is_empty() && !b.is_empty());
    for l in &b {
        assert!((direction(l) - 3.0 * FRAC_PI_4).abs() < 1e-3, "{l:?}");
    }
    let inside = |v: f64| (-1e-6..=SIDE + 1e-6).contains(&v);
    for l in a.iter().chain(&b) {
        for p in [l.p0, l.p1] {
            assert!(inside(p.x) && inside(p.y), "{l:?} leaves the boundary");
        }
    }
}

/// How much of the square a family draws, worked out row by row: row `k`
/// starts at (0, 265.2 k) and repeats every 1500 along `angle`, drawing the
/// stretches `dashes` of each repeat.
fn drawn_length(angle: f64, dashes: &[(f64, f64)]) -> f64 {
    let (sin, cos) = angle.sin_cos();
    let mut total = 0.0;
    for k in -30..=30 {
        let base = 265.2 * f64::from(k);
        // The part of the row inside the square, as distances along it.
        let (left, right) = (0.0_f64, SIDE / cos);
        let (bottom, top) = (-base / sin, (SIDE - base) / sin);
        let lo = left.min(right).max(bottom);
        let hi = left.max(right).min(top);
        for n in -10..=10 {
            let start = 1500.0 * f64::from(n);
            for (a, b) in dashes {
                total += ((start + b).min(hi) - (start + a).max(lo)).max(0.0);
            }
        }
    }
    total
}

#[test]
fn dashes_cover_what_the_pattern_says() {
    let (a, b) = families();
    let long = drawn_length(FRAC_PI_4, &[(0.0, 937.5)]);
    let split = drawn_length(3.0 * FRAC_PI_4, &[(0.0, 750.0), (1312.5, 1500.0)]);
    for (family, expected) in [(a, long), (b, split)] {
        let length = |l: &Line| l.p0.distance(l.p1);
        let total: f64 = family.iter().map(length).sum();
        assert!(
            (total / expected - 1.0).abs() < 1e-6,
            "drew {total}, expected {expected}"
        );
        for l in &family {
            assert!(length(l) <= 937.5 + 1e-6, "{l:?} is longer than a dash");
        }
    }
}
