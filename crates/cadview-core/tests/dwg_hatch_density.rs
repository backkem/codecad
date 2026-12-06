//! A DWG whose pattern hatch is far too dense for its boundary still loads:
//! the fill is left out, everything else is read. Built by hand, no file.
use acadrust::entities::{
    BoundaryEdge, BoundaryPath, EntityType, Hatch, HatchPattern, HatchPatternLine, Line,
    PolylineEdge,
};
use acadrust::types::{Vector2, Vector3};
use cadview_core::Shape;

fn dense_hatch_dwg() -> Vec<u8> {
    let mut cad = acadrust::CadDocument::new();
    cad.add_entity(EntityType::Line(Line::from_points(
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(60.0, 30.0, 0.0),
    )))
    .unwrap();

    // Rows 0.005 apart with dashes 0.003 long over 60 x 30 units: more
    // than 10^8 segments. Stored as a HATCH stores them, scale included.
    let mut hatch = Hatch::with_pattern(HatchPattern {
        name: "DENSE".to_string(),
        description: String::new(),
        lines: vec![HatchPatternLine {
            angle: 0.0,
            base_point: Vector2::new(0.0, 0.0),
            offset: Vector2::new(0.005, 0.005),
            dash_lengths: vec![0.001, -0.002],
        }],
    });
    hatch.pattern_scale = 0.01;
    let mut path = BoundaryPath::external();
    path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(
        vec![
            Vector2::new(0.0, 0.0),
            Vector2::new(60.0, 0.0),
            Vector2::new(60.0, 30.0),
            Vector2::new(0.0, 30.0),
        ],
        true,
    )));
    hatch.add_path(path);
    cad.add_entity(EntityType::Hatch(hatch)).unwrap();

    acadrust::DwgWriter::write_to_vec(&cad).unwrap()
}

#[test]
fn too_dense_hatch_is_skipped_and_the_rest_loads() {
    let bytes = dense_hatch_dwg();
    let started = std::time::Instant::now();
    let doc = cadview_core::dwg::load_dwg_bytes(&bytes).expect("loads");
    assert!(started.elapsed().as_secs_f64() < 10.0);

    let lines = doc
        .entities
        .iter()
        .filter(|e| matches!(e.shape, Shape::Line(_)))
        .count();
    // The drawn line and the hatch boundary's four edges; no pattern
    // segments.
    assert_eq!(lines, 1 + 4, "{} entities", doc.entities.len());
}
