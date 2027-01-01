//! What a DWG hatch fills: arcs in either direction, and islands. The
//! hatches are built as the DWG format stores them, not with our writer.
use std::f64::consts::{PI, TAU};

use acadrust::entities::hatch::HatchStyleType;
use acadrust::entities::{
    BoundaryEdge, BoundaryPath, CircularArcEdge, EllipticArcEdge, EntityType, Hatch, LineEdge,
    PolylineEdge,
};
use acadrust::tables::TableEntry;
use acadrust::types::{Vector2, Vector3};
use acadrust::CadDocument;
use cadview_core::dwg::{export_dwg_bytes, load_dwg_bytes};
use cadview_core::{Document, FillEdge, Shape};
use kurbo::{Point, Shape as _};

fn load_hatch(paths: Vec<BoundaryPath>, style: HatchStyleType) -> Document {
    let mut hatch = Hatch::solid();
    hatch.style = style;
    hatch.paths = paths;
    load(hatch)
}

fn load(hatch: Hatch) -> Document {
    let mut cad = CadDocument::new();
    cad.add_entity(EntityType::Hatch(hatch)).unwrap();
    load_dwg_bytes(&acadrust::DwgWriter::write_to_vec(&cad).unwrap()).unwrap()
}

fn path(edges: Vec<BoundaryEdge>) -> BoundaryPath {
    let mut path = BoundaryPath::external();
    edges.into_iter().for_each(|e| path.add_edge(e));
    path
}

/// A closed polyline boundary of (x, y, bulge) vertices.
fn polyline(vertices: &[(f64, f64, f64)]) -> BoundaryPath {
    path(vec![BoundaryEdge::Polyline(PolylineEdge {
        vertices: vertices
            .iter()
            .map(|&(x, y, bulge)| Vector3::new(x, y, bulge))
            .collect(),
        is_closed: true,
    })])
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> BoundaryPath {
    polyline(&[(x0, y0, 0.0), (x1, y0, 0.0), (x1, y1, 0.0), (x0, y1, 0.0)])
}

fn line(a: (f64, f64), b: (f64, f64)) -> BoundaryEdge {
    BoundaryEdge::Line(LineEdge {
        start: Vector2::new(a.0, a.1),
        end: Vector2::new(b.0, b.1),
    })
}

/// A boundary and its holes, as paths.
type Region = (kurbo::BezPath, Vec<kurbo::BezPath>);

fn regions(doc: &Document) -> Vec<Region> {
    let ring = |edges: &[FillEdge]| {
        let boundary = edges.to_vec();
        let fill = Shape::SolidFill {
            boundary,
            holes: Vec::new(),
        };
        fill.to_bezpath().unwrap()
    };
    doc.entities
        .iter()
        .filter_map(|e| match &e.shape {
            Shape::SolidFill { boundary, holes } => {
                Some((ring(boundary), holes.iter().map(|h| ring(h)).collect()))
            }
            _ => None,
        })
        .collect()
}

/// How many fills cover a point.
fn fills_at(doc: &Document, x: f64, y: f64) -> usize {
    let p = Point::new(x, y);
    regions(doc)
        .iter()
        .filter(|(outer, holes)| {
            outer.winding(p) != 0 && holes.iter().all(|hole| hole.winding(p) == 0)
        })
        .count()
}

fn area(doc: &Document) -> f64 {
    regions(doc)
        .iter()
        .map(|(outer, holes)| {
            outer.area().abs() - holes.iter().map(|h| h.area().abs()).sum::<f64>()
        })
        .sum()
}

/// The fill has the expected area, and still has it after a save and a load.
fn assert_area(doc: &Document, expected: f64) {
    let saved = load_dwg_bytes(&export_dwg_bytes(doc).unwrap()).unwrap();
    for (when, doc) in [("loaded", doc), ("saved and loaded", &saved)] {
        let got = area(doc);
        assert!(
            (got - expected).abs() < 1e-3 * expected,
            "{when}: area {got}, expected {expected}"
        );
    }
}

/// The midpoints of the arcs in a boundary's outline, which is drawn for a
/// hatch that is not solid.
fn arc_midpoints(path: &BoundaryPath) -> Vec<Point> {
    let mut hatch = Hatch::solid();
    hatch.is_solid = false;
    hatch.paths = vec![path.clone()];
    load(hatch)
        .entities
        .iter()
        .filter_map(|e| match e.shape {
            Shape::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                let sweep = (end_angle - start_angle).rem_euclid(TAU);
                let (sin, cos) = (start_angle + sweep / 2.0).sin_cos();
                Some(Point::new(center.x + radius * cos, center.y + radius * sin))
            }
            _ => None,
        })
        .collect()
}

fn assert_near(points: &[Point], x: f64, y: f64) {
    assert!(
        points.iter().any(|p| p.distance(Point::new(x, y)) < 1e-6),
        "no point at ({x}, {y}): {points:?}"
    );
}

/// A half circle bitten out of one side and one added to another: bulges of
/// both signs in one boundary.
#[test]
fn bulges_of_both_signs_keep_their_sides() {
    let outline = polyline(&[
        (0.0, 0.0, 0.0),
        (100.0, 0.0, 1.0),    // right side: out to x = 150
        (100.0, 100.0, -1.0), // top side: in to y = 50
        (0.0, 100.0, 0.0),
    ]);
    let doc = load_hatch(vec![outline.clone()], HatchStyleType::Normal);
    assert_eq!(fills_at(&doc, 140.0, 50.0), 1);
    assert_eq!(fills_at(&doc, 50.0, 90.0), 0);
    assert_eq!(fills_at(&doc, 50.0, 40.0), 1);
    assert_eq!(fills_at(&doc, 50.0, 140.0), 0);
    assert_area(&doc, 10_000.0); // what one half circle adds, the other takes
    let arcs = arc_midpoints(&outline);
    assert_near(&arcs, 150.0, 50.0);
    assert_near(&arcs, 50.0, 50.0);
}

/// A shallow negative bulge: the short arc, not the rest of its circle.
#[test]
fn a_clockwise_outline_keeps_its_short_arcs() {
    let bulge = -0.25;
    let outline = polyline(&[
        (0.0, 0.0, bulge),
        (0.0, 100.0, bulge),
        (100.0, 100.0, bulge),
        (100.0, 0.0, bulge),
    ]);
    let doc = load_hatch(vec![outline.clone()], HatchStyleType::Normal);
    // Four circular segments of sagitta 12.5 on chord 100.
    let included = 4.0 * 0.25_f64.atan();
    let radius = 50.0 / (included / 2.0).sin();
    let segment = radius * radius / 2.0 * (included - included.sin());
    assert_area(&doc, 10_000.0 + 4.0 * segment);
    assert_near(&arc_midpoints(&outline), 50.0, 112.5);
    // Arcs of one direction stay plain arcs, which set queries measure.
    for ent in &doc.entities {
        if let Shape::SolidFill { boundary, .. } = &ent.shape {
            let arcs = boundary
                .iter()
                .filter(|e| matches!(e, FillEdge::ArcTo { .. }));
            assert_eq!(arcs.count(), 4);
        }
    }
}

/// Clockwise edges store their angles negated: these run from 180° over the
/// top to 0°, and both join the line before and after them.
#[test]
fn clockwise_arc_edges_join_their_neighbours() {
    let arc = BoundaryEdge::CircularArc(CircularArcEdge {
        center: Vector2::new(50.0, 100.0),
        radius: 50.0,
        start_angle: -PI,
        end_angle: 0.0,
        counter_clockwise: false,
    });
    let ellipse = BoundaryEdge::EllipticArc(EllipticArcEdge {
        center: Vector2::new(50.0, 100.0),
        major_axis_endpoint: Vector2::new(50.0, 0.0),
        minor_axis_ratio: 0.5,
        start_angle: -PI,
        end_angle: 0.0,
        counter_clockwise: false,
    });
    for (edge, height) in [(arc, 50.0), (ellipse, 25.0)] {
        // Clockwise, and next to an arc of the other direction at the bottom.
        let half = PI * 50.0 * height / 2.0;
        let outline = vec![
            line((0.0, 0.0), (0.0, 100.0)),
            edge.clone(),
            line((100.0, 100.0), (100.0, 0.0)),
        ];
        let mut plain = outline.clone();
        plain.push(line((100.0, 0.0), (0.0, 0.0)));
        let doc = load_hatch(vec![path(plain)], HatchStyleType::Normal);
        assert_eq!(fills_at(&doc, 50.0, 100.0 + 0.8 * height), 1);
        assert_area(&doc, 10_000.0 + half);

        let mut mixed = outline;
        mixed.push(BoundaryEdge::CircularArc(CircularArcEdge {
            center: Vector2::new(50.0, 0.0),
            radius: 50.0,
            start_angle: 0.0,
            end_angle: PI,
            counter_clockwise: true,
        }));
        let doc = load_hatch(vec![path(mixed)], HatchStyleType::Normal);
        assert_eq!(fills_at(&doc, 50.0, 100.0 + 0.8 * height), 1);
        assert_eq!(fills_at(&doc, 50.0, 30.0), 0);
        assert_area(&doc, 10_000.0 + half - PI * 1250.0);
    }
}

/// The box of a clockwise arc reaches its top, wherever its angles start.
#[test]
fn a_clockwise_arc_has_its_whole_box() {
    for turns in [-1.0, 0.0, 1.0] {
        let arc = BoundaryEdge::CircularArc(CircularArcEdge {
            center: Vector2::new(50.0, 100.0),
            radius: 50.0,
            start_angle: -PI + turns * TAU,
            end_angle: turns * TAU,
            counter_clockwise: false,
        });
        let outline = vec![
            line((0.0, 0.0), (0.0, 100.0)),
            arc,
            line((100.0, 100.0), (100.0, 0.0)),
            line((100.0, 0.0), (0.0, 0.0)),
        ];
        let doc = load_hatch(vec![path(outline)], HatchStyleType::Normal);
        for ent in &doc.entities {
            if matches!(ent.shape, Shape::SolidFill { .. } | Shape::Arc { .. }) {
                assert!((ent.shape.bbox().3 - 150.0).abs() < 1e-9, "{:?}", ent.shape);
            }
        }
    }
}

/// A full circle is one edge, whichever way it runs.
#[test]
fn a_full_circle_is_filled() {
    for counter_clockwise in [true, false] {
        let circle = BoundaryEdge::CircularArc(CircularArcEdge {
            center: Vector2::new(0.0, 0.0),
            radius: 50.0,
            start_angle: 0.0,
            end_angle: TAU,
            counter_clockwise,
        });
        let doc = load_hatch(vec![path(vec![circle])], HatchStyleType::Normal);
        assert_area(&doc, PI * 2500.0);
    }
}

/// A clockwise arc is written the way it was read: negated, so that the file
/// joins up for other readers too.
#[test]
fn a_clockwise_arc_is_written_with_negated_angles() {
    let doc = load_hatch(
        vec![polyline(&[
            (0.0, 0.0, 0.0),
            (100.0, 0.0, 0.5),
            (100.0, 100.0, -0.5),
            (0.0, 100.0, 0.0),
        ])],
        HatchStyleType::Normal,
    );
    let bytes = export_dwg_bytes(&doc).unwrap();
    let cad = acadrust::DwgReader::from_stream(std::io::Cursor::new(bytes))
        .read()
        .unwrap();
    let arcs: Vec<CircularArcEdge> = cad
        .entities()
        .filter_map(|e| match e {
            EntityType::Hatch(h) => Some(&h.paths),
            _ => None,
        })
        .flatten()
        .flat_map(|p| &p.edges)
        .filter_map(|e| match e {
            BoundaryEdge::CircularArc(ca) => Some(ca.clone()),
            _ => None,
        })
        .collect();
    let clockwise: Vec<_> = arcs.iter().filter(|a| !a.counter_clockwise).collect();
    assert_eq!((arcs.len(), clockwise.len()), (2, 1));
    let at = |a: f64| {
        let arc = clockwise[0];
        Point::new(
            arc.center.x + arc.radius * a.cos(),
            arc.center.y + arc.radius * a.sin(),
        )
    };
    assert_near(&[at(-clockwise[0].start_angle)], 100.0, 100.0);
    assert_near(&[at(-clockwise[0].end_angle)], 0.0, 100.0);
}

/// Four squares inside one another: every second one is filled.
#[test]
fn an_island_in_a_hole_is_filled_again() {
    let squares = || {
        (0..4)
            .map(|i| 20.0 * f64::from(i))
            .map(|d| rect(d, d, 200.0 - d, 200.0 - d))
            .collect::<Vec<_>>()
    };
    let doc = load_hatch(squares(), HatchStyleType::Normal);
    let filled: Vec<usize> = [10.0, 30.0, 50.0, 100.0]
        .map(|x| fills_at(&doc, x, 100.0))
        .to_vec();
    assert_eq!(filled, [1, 0, 1, 0]);

    // A hatch of its outermost area only has no islands.
    let doc = load_hatch(squares(), HatchStyleType::Outer);
    let filled: Vec<usize> = [10.0, 30.0, 50.0, 100.0]
        .map(|x| fills_at(&doc, x, 100.0))
        .to_vec();
    assert_eq!(filled, [1, 0, 0, 0]);
}

/// Two holes side by side, one with an island: each is cut from the path
/// around it, and a U is not a hole of the larger block between its legs.
#[test]
fn paths_nest_in_the_smallest_one_around_them() {
    let doc = load_hatch(
        vec![
            rect(0.0, 0.0, 300.0, 200.0),
            rect(20.0, 20.0, 140.0, 180.0),
            rect(160.0, 20.0, 280.0, 180.0),
            rect(40.0, 40.0, 120.0, 160.0),
        ],
        HatchStyleType::Normal,
    );
    assert_eq!(fills_at(&doc, 10.0, 100.0), 1);
    assert_eq!(fills_at(&doc, 30.0, 100.0), 0);
    assert_eq!(fills_at(&doc, 80.0, 100.0), 1);
    assert_eq!(fills_at(&doc, 220.0, 100.0), 0);

    let u = [
        (0.0, 0.0),
        (120.0, 0.0),
        (120.0, 110.0),
        (112.0, 110.0),
        (112.0, 8.0),
        (8.0, 8.0),
        (8.0, 110.0),
        (0.0, 110.0),
    ];
    let u: Vec<(f64, f64, f64)> = u.iter().map(|&(x, y)| (x, y, 0.0)).collect();
    let doc = load_hatch(
        vec![polyline(&u), rect(15.0, 15.0, 105.0, 105.0)],
        HatchStyleType::Normal,
    );
    assert_eq!(fills_at(&doc, 4.0, 60.0), 1);
    assert_eq!(fills_at(&doc, 60.0, 60.0), 1);
}

/// A layer's name has no meaning: a fill on a layer for dimensions is drawn.
#[test]
fn a_fill_is_drawn_whatever_its_layer_is_called() {
    let mut cad = CadDocument::new();
    let mut layer = acadrust::tables::Layer::new("A-DIMENSION");
    layer.set_handle(cad.allocate_handle());
    cad.layers.add(layer).unwrap();
    let mut hatch = Hatch::solid();
    hatch.common.layer = "A-DIMENSION".to_string();
    hatch.add_path(rect(0.0, 0.0, 50.0, 50.0));
    cad.add_entity(EntityType::Hatch(hatch)).unwrap();
    let doc = load_dwg_bytes(&acadrust::DwgWriter::write_to_vec(&cad).unwrap()).unwrap();
    assert!(doc.entities.iter().all(|e| e.layer == "A-DIMENSION"));
    assert_eq!(fills_at(&doc, 25.0, 25.0), 1);
}

#[test]
fn saving_and_loading_adds_neither_edges_nor_outlines() {
    let arc = BoundaryEdge::CircularArc(CircularArcEdge {
        center: Vector2::new(10.0, 2.5),
        radius: 2.5,
        start_angle: -PI / 2.0,
        end_angle: PI / 2.0,
        counter_clockwise: true,
    });
    let corners = [(0.0, 0.0), (10.0, 0.0), (10.0, 5.0), (0.0, 5.0)];
    let outline = path(vec![
        line(corners[0], corners[1]),
        arc,
        line(corners[2], corners[3]),
        line(corners[3], corners[0]),
    ]);
    let mut doc = load_hatch(vec![outline], HatchStyleType::Normal);
    for _ in 0..3 {
        assert_eq!(doc.entities.len(), 1, "{:?}", doc.entities);
        let Shape::SolidFill { boundary, .. } = &doc.entities[0].shape else {
            panic!("expected a fill, not {:?}", doc.entities);
        };
        assert_eq!(boundary.len(), 4, "{boundary:?}");
        assert_area(&doc, 50.0 + PI * 2.5 * 2.5 / 2.0);
        doc = load_dwg_bytes(&export_dwg_bytes(&doc).unwrap()).unwrap();
    }
}
