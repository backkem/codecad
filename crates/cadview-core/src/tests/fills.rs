//! Triangulated fills and DWG hatch patterns.

use crate::hatch::generate_dwg_hatch_fill;
use crate::tessellate::triangulate_polygon;
use crate::Shape;
use kurbo::Point;

#[test]
fn simple_rect_with_hole() {
    let outer = vec![
        Point::new(0.0, 0.0),
        Point::new(10.0, 0.0),
        Point::new(10.0, 10.0),
        Point::new(0.0, 10.0),
    ];
    let hole = vec![
        Point::new(3.0, 3.0),
        Point::new(7.0, 3.0),
        Point::new(7.0, 7.0),
        Point::new(3.0, 7.0),
    ];
    let (triangles, tri_indices) = triangulate_polygon(&outer, &[hole]);
    assert!(!tri_indices.is_empty(), "should produce triangles");
    let center = [5.0f32, 5.0f32];
    let mut inside_count = 0;
    for chunk in tri_indices.chunks(3) {
        let a = triangles[chunk[0] as usize];
        let b = triangles[chunk[1] as usize];
        let c = triangles[chunk[2] as usize];
        if point_in_triangle(center, a, b, c) {
            inside_count += 1;
        }
    }
    assert_eq!(
        inside_count, 0,
        "center (5,5) should be in the hole, not covered by any triangle"
    );

    let corner = [1.0f32, 1.0f32];
    let mut corner_inside = 0;
    for chunk in tri_indices.chunks(3) {
        let a = triangles[chunk[0] as usize];
        let b = triangles[chunk[1] as usize];
        let c = triangles[chunk[2] as usize];
        if point_in_triangle(corner, a, b, c) {
            corner_inside += 1;
        }
    }
    assert!(corner_inside > 0, "corner (1,1) should be covered by fill");
}

fn point_in_triangle(p: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

fn sign(p1: [f32; 2], p2: [f32; 2], p3: [f32; 2]) -> f32 {
    (p1[0] - p3[0]) * (p2[1] - p3[1]) - (p2[0] - p3[0]) * (p1[1] - p3[1])
}

#[test]
fn hatch_grid_pattern() {
    let boundary = vec![
        Point::new(0.0, 0.0),
        Point::new(2000.0, 0.0),
        Point::new(2000.0, 2000.0),
        Point::new(0.0, 2000.0),
    ];
    let pattern = acadrust::entities::HatchPattern {
        name: "GRID".to_string(),
        description: String::new(),
        lines: vec![
            acadrust::entities::HatchPatternLine {
                angle: 0.0,
                base_point: acadrust::types::Vector2::new(0.0, 0.0),
                offset: acadrust::types::Vector2::new(0.0, 600.0),
                dash_lengths: vec![],
            },
            acadrust::entities::HatchPatternLine {
                angle: std::f64::consts::FRAC_PI_2,
                base_point: acadrust::types::Vector2::new(0.0, 0.0),
                offset: acadrust::types::Vector2::new(-600.0, 0.0),
                dash_lengths: vec![],
            },
        ],
    };
    let shapes = generate_dwg_hatch_fill(&boundary, &pattern, 0.0, 1.0, false)
        .expect("hatch within the segment limit");

    let mut horiz = 0;
    let mut vert = 0;
    for s in &shapes {
        if let Shape::Line(l) = s {
            let dx = (l.p1.x - l.p0.x).abs();
            let dy = (l.p1.y - l.p0.y).abs();
            if dx > dy * 10.0 {
                horiz += 1;
            }
            if dy > dx * 10.0 {
                vert += 1;
            }
        }
    }
    assert!(horiz >= 2, "should have horizontal lines, got {horiz}");
    assert!(vert >= 2, "should have vertical lines, got {vert}");
}

#[test]
fn hatch_dashed_pattern() {
    let boundary = vec![
        Point::new(0.0, 0.0),
        Point::new(3000.0, 0.0),
        Point::new(3000.0, 3000.0),
        Point::new(0.0, 3000.0),
    ];
    let pattern = acadrust::entities::HatchPattern {
        name: "HERRING".to_string(),
        description: String::new(),
        lines: vec![
            acadrust::entities::HatchPatternLine {
                angle: std::f64::consts::FRAC_PI_4,
                base_point: acadrust::types::Vector2::new(0.0, 0.0),
                offset: acadrust::types::Vector2::new(0.0, 265.2),
                dash_lengths: vec![937.5, -562.5],
            },
            acadrust::entities::HatchPatternLine {
                angle: 2.3562,
                base_point: acadrust::types::Vector2::new(0.0, 0.0),
                offset: acadrust::types::Vector2::new(0.0, 265.2),
                dash_lengths: vec![750.0, -562.5, 187.5, 0.0],
            },
        ],
    };
    let shapes = generate_dwg_hatch_fill(&boundary, &pattern, 0.0, 1.0, false)
        .expect("hatch within the segment limit");

    let mut short = 0;
    let mut long = 0;
    for s in &shapes {
        if let Shape::Line(l) = s {
            let len = ((l.p1.x - l.p0.x).powi(2) + (l.p1.y - l.p0.y).powi(2)).sqrt();
            if len < 1000.0 {
                short += 1;
            } else {
                long += 1;
            }
        }
    }
    assert!(short > long, "dashed pattern should have more short segments than long, got {short} short vs {long} long");
    assert!(
        shapes.len() > 20,
        "should have many segments, got {}",
        shapes.len()
    );
}

#[test]
fn herringbone_far_from_origin() {
    let pattern = acadrust::entities::HatchPattern {
        name: "FP_7".to_string(),
        description: String::new(),
        lines: vec![
            acadrust::entities::HatchPatternLine {
                angle: std::f64::consts::FRAC_PI_4,
                base_point: acadrust::types::Vector2::new(0.0, 0.0),
                offset: acadrust::types::Vector2::new(0.0, 265.2),
                dash_lengths: vec![937.5, -562.5],
            },
            acadrust::entities::HatchPatternLine {
                angle: 2.3562,
                base_point: acadrust::types::Vector2::new(0.0, 0.0),
                offset: acadrust::types::Vector2::new(0.0, 265.2),
                dash_lengths: vec![750.0, -562.5, 187.5, 0.0],
            },
        ],
    };

    let near_boundary = vec![
        Point::new(0.0, 0.0),
        Point::new(3000.0, 0.0),
        Point::new(3000.0, 3000.0),
        Point::new(0.0, 3000.0),
    ];
    let near_shapes = generate_dwg_hatch_fill(&near_boundary, &pattern, 0.0, 1.0, false)
        .expect("hatch within the segment limit");
    let (near_45, near_135) = count_families(&near_shapes);

    let far_boundary = vec![
        Point::new(19000.0, 0.0),
        Point::new(22000.0, 0.0),
        Point::new(22000.0, 3000.0),
        Point::new(19000.0, 3000.0),
    ];
    let far_shapes = generate_dwg_hatch_fill(&far_boundary, &pattern, 0.0, 1.0, false)
        .expect("hatch within the segment limit");
    let (far_45, far_135) = count_families(&far_shapes);

    assert!(near_45 > 0, "near boundary should have 45deg lines");
    assert!(near_135 > 0, "near boundary should have 135deg lines");
    assert!(far_45 > 0, "far boundary should have 45deg lines, got 0");
    assert!(far_135 > 0, "far boundary should have 135deg lines, got 0");

    let ratio = far_45.min(far_135) as f64 / far_45.max(far_135) as f64;
    assert!(
        ratio > 0.3,
        "far families should be roughly balanced, ratio={ratio:.2}"
    );
}

fn count_families(shapes: &[Shape]) -> (usize, usize) {
    let mut n45 = 0;
    let mut n135 = 0;
    for s in shapes {
        if let Shape::Line(l) = s {
            let angle = (l.p1.y - l.p0.y).atan2(l.p1.x - l.p0.x);
            if angle.abs() < 1.2 {
                n45 += 1;
            } else {
                n135 += 1;
            }
        }
    }
    (n45, n135)
}

#[test]
fn herringbone_135_isolated() {
    let boundary = vec![
        Point::new(0.0, 0.0),
        Point::new(3000.0, 0.0),
        Point::new(3000.0, 3000.0),
        Point::new(0.0, 3000.0),
    ];
    let pat = acadrust::entities::HatchPattern {
        name: "TEST".to_string(),
        description: String::new(),
        lines: vec![acadrust::entities::HatchPatternLine {
            angle: 2.3562,
            base_point: acadrust::types::Vector2::new(0.0, 0.0),
            offset: acadrust::types::Vector2::new(0.0, 265.2),
            dash_lengths: vec![],
        }],
    };
    let shapes = generate_dwg_hatch_fill(&boundary, &pat, 0.0, 1.0, false)
        .expect("hatch within the segment limit");
    assert!(
        !shapes.is_empty(),
        "135deg family should produce lines, got 0"
    );
}
