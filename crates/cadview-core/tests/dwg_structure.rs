//! The skeleton of a DWG this crate writes from nothing: the tables and
//! header references other CAD programs insist on are there, and reading
//! and rewriting the file with acadrust alone changes none of it.

use acadrust::entities::EntityType;
use acadrust::CadDocument;
use cadview_core::{export_dwg_bytes, BlockDef, Document, Shape};
use kurbo::{Line, Point};
use std::collections::{BTreeMap, BTreeSet};

fn drawing() -> Document {
    let mut doc = Document::new();
    doc.add_layer("OUTLINE", cadview_core::Color::rgb(255, 0, 0));
    doc.add_line(Point::ORIGIN, Point::new(100.0, 0.0), "OUTLINE", None);
    doc.add_circle(Point::new(50.0, 50.0), 20.0, "OUTLINE", None);
    doc.define_block(BlockDef {
        attrs: Default::default(),
        shape_attrs: Vec::new(),
        name: "MARK".into(),
        shapes: vec![(
            Shape::Line(Line::new(Point::ORIGIN, Point::new(5.0, 5.0))),
            String::new(),
            None,
        )],
        insert_point: Point::ORIGIN,
        default_layer: "OUTLINE".into(),
    });
    doc.place_block("MARK", Point::new(10.0, 10.0), 0.0, None);
    doc
}

fn read(bytes: &[u8]) -> CadDocument {
    let mut reader = acadrust::DwgReader::from_stream(std::io::Cursor::new(bytes));
    reader.read().expect("read")
}

/// Names per table, and how many entities each block holds.
fn skeleton(cad: &CadDocument) -> BTreeMap<String, BTreeSet<String>> {
    fn names<'a>(it: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
        it.map(|n| n.to_uppercase()).collect()
    }
    let blocks = cad.block_records.iter();
    BTreeMap::from([
        ("layers".into(), names(cad.layers.iter().map(|t| &t.name))),
        (
            "linetypes".into(),
            names(cad.line_types.iter().map(|t| &t.name)),
        ),
        (
            "text styles".into(),
            names(cad.text_styles.iter().map(|t| &t.name)),
        ),
        (
            "dimension styles".into(),
            names(cad.dim_styles.iter().map(|t| &t.name)),
        ),
        (
            "applications".into(),
            names(cad.app_ids.iter().map(|t| &t.name)),
        ),
        (
            "blocks".into(),
            blocks
                .map(|b| format!("{} ({})", b.name.to_uppercase(), b.entity_handles.len()))
                .collect(),
        ),
    ])
}

fn entity_counts(cad: &CadDocument) -> [usize; 3] {
    let count = |f: fn(&EntityType) -> bool| cad.entities().filter(|e| f(e)).count();
    [
        count(|e| matches!(e, EntityType::Line(_))),
        count(|e| matches!(e, EntityType::Circle(_))),
        count(|e| matches!(e, EntityType::Insert(_))),
    ]
}

#[test]
fn a_dwg_from_nothing_has_the_required_tables_and_references() {
    let cad = read(&export_dwg_bytes(&drawing()).expect("export"));
    for (table, needed) in [
        ("layers", &["0", "OUTLINE"][..]),
        ("linetypes", &["BYLAYER", "BYBLOCK", "CONTINUOUS"]),
        ("text styles", &["STANDARD"]),
        ("dimension styles", &["STANDARD"]),
        ("applications", &["ACAD"]),
    ] {
        let have = &skeleton(&cad)[table];
        for n in needed {
            assert!(have.contains(*n), "{table}: {n} missing from {have:?}");
        }
    }
    assert!(cad.block_records.iter().any(|b| b.is_model_space()));
    assert!(cad.block_records.iter().any(|b| b.name == "MARK"));

    let h = &cad.header;
    for (what, handle) in [
        ("block table", h.block_control_handle),
        ("layer table", h.layer_control_handle),
        ("style table", h.style_control_handle),
        ("linetype table", h.linetype_control_handle),
        ("dimstyle table", h.dimstyle_control_handle),
        ("named objects", h.named_objects_dict_handle),
        ("current layer", h.current_layer_handle),
        ("ByLayer linetype", h.bylayer_linetype_handle),
        ("ByBlock linetype", h.byblock_linetype_handle),
        ("Continuous linetype", h.continuous_linetype_handle),
    ] {
        assert!(!handle.is_null(), "the header's {what} handle is null");
    }
}

#[test]
fn rewriting_it_with_acadrust_changes_no_structure() {
    let ours = read(&export_dwg_bytes(&drawing()).expect("export"));
    let again = read(&acadrust::DwgWriter::write_to_vec(&ours).expect("rewrite"));
    assert_eq!(skeleton(&ours), skeleton(&again));
    assert_eq!(entity_counts(&ours), entity_counts(&again));
    // Two lines: one drawn, one in the block.
    assert_eq!(entity_counts(&ours), [2, 1, 1]);
}
