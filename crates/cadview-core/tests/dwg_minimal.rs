//! The smallest DWGs worth opening in another CAD program: each is written,
//! read back and compared. The files stay in the test's temporary folder
//! (`target/tmp/codecad-minimal-dwg`), to open by hand when a program
//! refuses what this crate writes.
use cadview_core::{load_dwg, save_dwg, BlockDef, Document, Shape};
use kurbo::{Circle, Line, Point};
use std::path::PathBuf;

fn out(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codecad-minimal-dwg");
    std::fs::create_dir_all(&dir).expect("create output dir");
    dir.join(name)
}

fn written_and_reread(doc: &Document, name: &str) -> Document {
    let path = out(name);
    save_dwg(doc, path.to_str().unwrap()).expect("save failed");
    load_dwg(path.to_str().unwrap()).expect("reload failed")
}

fn near(a: Point, b: Point) -> bool {
    a.distance(b) < 1e-9
}

#[test]
fn one_line() {
    let mut doc = Document::new();
    let (p0, p1) = (Point::new(0.0, 0.0), Point::new(1000.0, 500.0));
    doc.add_line(p0, p1, "0", None);
    let back = written_and_reread(&doc, "1-line.dwg");
    assert_eq!(back.entities.len(), 1);
    match &back.entities[0].shape {
        Shape::Line(l) => assert!(near(l.p0, p0) && near(l.p1, p1), "{l:?}"),
        other => panic!("expected a line, got {other:?}"),
    }
}

#[test]
fn mixed_entities_on_a_layer() {
    let mut doc = Document::new();
    doc.ensure_layer("TEST");
    doc.add_line(Point::new(0.0, 0.0), Point::new(1000.0, 0.0), "TEST", None);
    doc.add_circle(Point::new(500.0, 250.0), 100.0, "TEST", None);
    doc.add_arc(
        Point::new(200.0, 200.0),
        50.0,
        0.0,
        std::f64::consts::FRAC_PI_2,
        "TEST",
        None,
    );
    let back = written_and_reread(&doc, "2-mixed.dwg");
    assert_eq!(back.entities.len(), 3);
    assert!(back.entities.iter().all(|e| e.layer == "TEST"));
    let has = |f: &dyn Fn(&Shape) -> bool| back.entities.iter().any(|e| f(&e.shape));
    assert!(has(&|s| matches!(s, Shape::Line(_))));
    assert!(has(
        &|s| matches!(s, Shape::Circle(c) if (c.radius - 100.0).abs() < 1e-9)
    ));
    assert!(has(
        &|s| matches!(s, Shape::Arc { radius, .. } if (radius - 50.0).abs() < 1e-9)
    ));
}

#[test]
fn a_block_and_its_insert() {
    let mut doc = Document::new();
    doc.ensure_layer("E_TEST");
    let shapes = [
        Shape::Circle(Circle::new(Point::ORIGIN, 35.0)),
        Shape::Line(Line::new(Point::new(-24.5, -24.5), Point::new(24.5, 24.5))),
    ];
    doc.define_block(BlockDef {
        attrs: Default::default(),
        shape_attrs: Vec::new(),
        name: "TEST_SYMBOL".into(),
        shapes: shapes.map(|s| (s, "E_TEST".into(), None)).into(),
        insert_point: Point::ORIGIN,
        default_layer: "E_TEST".into(),
    });
    doc.place_block("TEST_SYMBOL", Point::new(500.0, 250.0), 0.0, None);
    doc.add_line(Point::new(0.0, 0.0), Point::new(1000.0, 0.0), "0", None);

    let back = written_and_reread(&doc, "3-block.dwg");
    assert_eq!(back.blocks["TEST_SYMBOL"].shapes.len(), 2);
    assert_eq!(back.entities.len(), 2);
    let insert = back.entities.iter().find_map(|e| match &e.shape {
        Shape::BlockInsert {
            block_name,
            position,
            ..
        } => Some((block_name.as_str(), *position)),
        _ => None,
    });
    let (name, position) = insert.expect("the insert survives");
    assert_eq!(name, "TEST_SYMBOL");
    assert!(near(position, Point::new(500.0, 250.0)));
}

/// A real drawing through acadrust alone, without this crate's model:
/// tells a fault of the writer from a fault of ours. Runs when
/// `CODECAD_TEST_DWG` names a file.
#[test]
fn real_drawing_through_acadrust() {
    let Some(orig) = std::env::var_os("CODECAD_TEST_DWG").map(PathBuf::from) else {
        eprintln!("SKIPPED: CODECAD_TEST_DWG is not set");
        return;
    };
    let read = |p: &std::path::Path| {
        let mut reader = acadrust::DwgReader::from_file(p).expect("open failed");
        reader.read().expect("read failed")
    };
    let cad = read(&orig);
    let path = out("4-roundtrip.dwg");
    acadrust::DwgWriter::write_to_file(path.to_str().unwrap(), &cad).expect("write failed");
    assert_eq!(read(&path).entity_count(), cad.entity_count());
}
