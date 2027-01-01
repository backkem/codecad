//! Layers, and which entity sits on which, survive a save and reload
//! through a DWG file.
use cadview_core::{load_dwg, save_dwg, Document};
use kurbo::Point;

#[test]
fn roundtrip_layers() {
    let mut doc = Document::new();
    doc.ensure_layer("TEST_RED");
    doc.ensure_layer("TEST_BLUE");
    doc.add_line(
        Point::new(0.0, 0.0),
        Point::new(100.0, 0.0),
        "TEST_RED",
        None,
    );
    doc.add_line(
        Point::new(0.0, 50.0),
        Point::new(100.0, 50.0),
        "TEST_BLUE",
        None,
    );
    doc.add_circle(Point::new(50.0, 25.0), 10.0, "0", None);

    let tmp = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("layers.dwg");
    save_dwg(&doc, tmp.to_str().unwrap()).expect("save failed");
    let doc2 = load_dwg(tmp.to_str().unwrap()).expect("reload failed");
    std::fs::remove_file(&tmp).ok();

    for name in ["TEST_RED", "TEST_BLUE"] {
        assert!(
            doc2.layers.iter().any(|l| l.name == name),
            "{name} layer missing"
        );
        let on_layer = doc2.entities.iter().filter(|e| e.layer == name).count();
        assert_eq!(on_layer, 1, "entities on {name}");
    }
    assert_eq!(doc2.entities.len(), 3);
}
