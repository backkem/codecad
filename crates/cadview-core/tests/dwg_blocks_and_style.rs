//! What a DWG keeps of blocks inside blocks, of an entity's lineweight and
//! transparency, and of a dimension's own block; and what an overlay save
//! adds to its base file.
use acadrust::entities as ae;
use acadrust::entities::{BoundaryEdge, BoundaryPath, EntityType, Hatch, PolylineEdge};
use acadrust::tables::{BlockRecord, TableEntry};
use acadrust::types::line_weight::LineWeight;
use acadrust::types::transparency::Transparency;
use acadrust::types::{DxfVersion, Vector2, Vector3};
use acadrust::CadDocument;
use cadview_core::document::expand_for_render;
use cadview_core::dwg::{export_dwg_bytes, load_dwg_bytes, save_dwg, save_dwg_overlay};
use cadview_core::{cad_call, BlockDef, Color, Document, DrawEntity, EntityId, LinetypeDef, Shape};
use kurbo::{Line, Point};

fn write(cad: &CadDocument) -> Vec<u8> {
    acadrust::DwgWriter::write_to_vec(cad).unwrap()
}

fn read(bytes: Vec<u8>) -> CadDocument {
    acadrust::DwgReader::from_stream(std::io::Cursor::new(bytes))
        .read()
        .unwrap()
}

fn vec3(x: f64, y: f64) -> Vector3 {
    Vector3::new(x, y, 0.0)
}

fn add_block(cad: &mut CadDocument, name: &str, shapes: Vec<EntityType>) {
    let mut record = BlockRecord::new(name);
    let handle = cad.allocate_handle();
    record.set_handle(handle);
    record.block_entity_handle = cad.allocate_handle();
    record.block_end_handle = cad.allocate_handle();
    cad.block_records.add(record).unwrap();
    for mut shape in shapes {
        shape.common_mut().owner_handle = handle;
        cad.add_entity(shape).unwrap();
    }
}

fn line(a: (f64, f64), b: (f64, f64)) -> EntityType {
    EntityType::Line(ae::Line::from_points(vec3(a.0, a.1), vec3(b.0, b.1)))
}

fn insert(name: &str, at: (f64, f64), scale: (f64, f64), rotation: f64) -> EntityType {
    let mut ins = ae::Insert::new(name, vec3(at.0, at.1));
    ins.set_x_scale(scale.0);
    ins.set_y_scale(scale.1);
    ins.rotation = rotation;
    EntityType::Insert(ins)
}

fn solid_rect(x0: f64, y0: f64, x1: f64, y1: f64) -> EntityType {
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    let mut path = BoundaryPath::external();
    path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(
        corners.iter().map(|&(x, y)| Vector2::new(x, y)).collect(),
        true,
    )));
    let mut hatch = Hatch::solid();
    hatch.add_path(path);
    EntityType::Hatch(hatch)
}

fn drawn_lines(doc: &Document) -> Vec<Line> {
    expand_for_render(doc)
        .iter()
        .filter_map(|e| match e.shape {
            Shape::Line(l) => Some(l),
            _ => None,
        })
        .collect()
}

fn assert_line(doc: &Document, a: (f64, f64), b: (f64, f64)) {
    let lines = drawn_lines(doc);
    let (a, b) = (Point::from(a), Point::from(b));
    assert!(
        lines
            .iter()
            .any(|l| l.p0.distance(a) < 1e-9 && l.p1.distance(b) < 1e-9),
        "no line {a:?} {b:?} in {lines:?}"
    );
}

/// A block in a block in a block, placed in a mirrored and stretched insert.
/// The middle one draws nothing of its own.
#[test]
fn nested_inserts_are_drawn_where_they_belong() {
    let mut cad = CadDocument::new();
    // OUTER is listed before the blocks it needs.
    add_block(
        &mut cad,
        "OUTER",
        vec![
            line((0.0, 0.0), (1.0, 0.0)),
            insert("MIDDLE", (10.0, 0.0), (1.0, 1.0), 0.0),
            insert("NOTHING", (0.0, 0.0), (1.0, 1.0), 0.0),
        ],
    );
    let quarter = std::f64::consts::FRAC_PI_2;
    add_block(
        &mut cad,
        "MIDDLE",
        vec![insert("INNER", (0.0, 5.0), (1.0, 1.0), quarter)],
    );
    add_block(&mut cad, "INNER", vec![line((0.0, 0.0), (2.0, 1.0))]);
    add_block(&mut cad, "NOTHING", vec![]);
    cad.add_entity(insert("OUTER", (100.0, 0.0), (-2.0, 3.0), 0.0))
        .unwrap();

    let mut doc = load_dwg_bytes(&write(&cad)).unwrap();
    for round in ["loaded", "saved and loaded"] {
        assert_eq!(drawn_lines(&doc).len(), 2, "{round}");
        assert_line(&doc, (100.0, 0.0), (98.0, 0.0));
        // INNER turned by 90° at (10, 5), then x * -2 + 100 and y * 3.
        assert_line(&doc, (80.0, 15.0), (82.0, 21.0));
        // The expanded children and the insert's box know it too.
        let children = cad_call(&mut doc, "entities", r#"{"expand": true}"#).unwrap();
        let children: serde_json::Value = serde_json::from_str(&children).unwrap();
        let kinds: Vec<_> = children
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["child"].is_number())
            .map(|c| (c["type"].as_str().unwrap(), c["child"].as_u64().unwrap()))
            .collect();
        assert_eq!(kinds, [("line", 0), ("line", 1)], "{round}");
        let (x0, _, _, y1) = cadview_core::select::entity_bbox(&doc, &doc.entities[0]);
        assert!((x0 - 80.0).abs() < 1e-9 && (y1 - 21.0).abs() < 1e-9);
        assert!(!doc.blocks.contains_key("NOTHING"));
        doc = load_dwg_bytes(&export_dwg_bytes(&doc).unwrap()).unwrap();
    }
}

/// A block that contains itself is drawn once, not for ever.
#[test]
fn a_block_inside_itself_ends() {
    let mut cad = CadDocument::new();
    for (name, other, y) in [("A", "B", 0.0), ("B", "A", 1.0)] {
        add_block(
            &mut cad,
            name,
            vec![
                line((0.0, y), (1.0, y)),
                insert(other, (0.0, 0.0), (1.0, 1.0), 0.0),
            ],
        );
    }
    cad.add_entity(insert("A", (0.0, 0.0), (1.0, 1.0), 0.0))
        .unwrap();
    let doc = load_dwg_bytes(&write(&cad)).unwrap();
    assert_eq!(drawn_lines(&doc).len(), 2);
}

/// A nested insert hands its colour, or the colour it was handed, down.
#[test]
fn nested_shapes_take_the_nearest_colour_set() {
    let red = Color::rgb(255, 0, 0);
    let green = Color::rgb(0, 255, 0);
    let mut doc = Document::new();
    let block = |name: &str, shapes| BlockDef::new(name.into(), shapes, Point::ZERO, "0".into());
    let nested = Shape::BlockInsert {
        block_name: "INNER".into(),
        position: Point::ZERO,
        rotation: 0.0,
        x_scale: 1.0,
        y_scale: 1.0,
    };
    let stroke = Shape::Line(Line::new((0.0, 0.0), (1.0, 0.0)));
    doc.define_block(block("INNER", vec![(stroke, String::new(), None)]));
    doc.define_block(block(
        "OUTER",
        vec![
            (nested.clone(), String::new(), Some(green)),
            (nested, String::new(), None),
        ],
    ));
    let id = doc.place_block("OUTER", Point::ZERO, 0.0, None)[0];
    doc.entity_mut(id).unwrap().color = Some(red);
    let colours: Vec<_> = expand_for_render(&doc)
        .iter()
        .filter(|e| matches!(e.shape, Shape::Line(_)))
        .map(|e| e.color)
        .collect();
    assert_eq!(colours, [Some(green), Some(red)]);
}

fn styled(lineweight: Option<f64>, transparency: u8) -> Document {
    let mut doc = Document::new();
    doc.add_layer("A", Color::rgb(255, 0, 0));
    let id = doc.add_line(Point::ZERO, Point::new(100.0, 0.0), "A", None);
    let ent = doc.entity_mut(id).unwrap();
    ent.lineweight = lineweight;
    ent.transparency = transparency;
    doc
}

fn style_of(bytes: Vec<u8>) -> (Option<f64>, u8) {
    let doc = load_dwg_bytes(&bytes).unwrap();
    (doc.entities[0].lineweight, doc.entities[0].transparency)
}

#[test]
fn lineweight_and_transparency_survive_a_save() {
    for weight in [
        0.0, 0.05, 0.09, 0.13, 0.15, 0.18, 0.2, 0.25, 0.3, 0.35, 0.4, 0.5, 0.53, 0.6, 0.7, 0.8,
        0.9, 1.0, 1.06, 1.2, 1.4, 1.58, 2.0, 2.11,
    ] {
        let saved = export_dwg_bytes(&styled(Some(weight), 0)).unwrap();
        assert_eq!(style_of(saved), (Some(weight), 0));
    }
    // A DWG holds only those: any other becomes the nearest.
    let saved = export_dwg_bytes(&styled(Some(0.29), 0)).unwrap();
    assert_eq!(style_of(saved), (Some(0.3), 0));

    for transparency in [0, 1, 128, 230, 254] {
        let saved = export_dwg_bytes(&styled(None, transparency)).unwrap();
        assert_eq!(style_of(saved), (None, transparency));
    }
}

/// Transparency goes next to the attributes, not over them.
#[test]
fn a_transparent_entity_keeps_its_attributes() {
    let mut doc = styled(None, 128);
    let attrs = &mut doc.entities[0].attrs;
    attrs.insert(
        "ref".into(),
        cadview_core::attrs::AttrValue::Str("R1".into()),
    );
    let attrs = attrs.clone();
    let saved = load_dwg_bytes(&export_dwg_bytes(&doc).unwrap()).unwrap();
    assert_eq!(saved.entities[0].attrs, attrs);
    assert_eq!(saved.entities[0].transparency, 128);
}

/// Files of R2004 and later have a field for it, which holds the opacity.
#[test]
fn a_dwg_transparency_is_an_opacity() {
    let mut cad = CadDocument::with_version(DxfVersion::AC1018);
    let mut ent = line((0.0, 0.0), (100.0, 0.0));
    ent.common_mut().transparency = Transparency::new(229); // 10 % transparent
    ent.common_mut().line_weight = LineWeight::ByBlock;
    cad.add_entity(ent).unwrap();
    assert_eq!(style_of(write(&cad)), (None, 26));
}

/// The fill behind a dimension's text would hide it; its arrowheads stay.
#[test]
fn a_dimensions_text_background_is_not_drawn() {
    let mut cad = CadDocument::new();
    let text = EntityType::Text(ae::Text {
        value: "1500".into(),
        insertion_point: vec3(40.0, 12.0),
        height: 10.0,
        ..Default::default()
    });
    add_block(
        &mut cad,
        "*D1",
        vec![
            solid_rect(38.0, 10.0, 80.0, 24.0),
            text,
            solid_rect(0.0, -5.0, 20.0, 5.0),
        ],
    );
    let mut dim = ae::DimensionLinear::new(vec3(0.0, 0.0), vec3(1500.0, 0.0));
    dim.base.block_name = "*D1".to_string();
    cad.add_entity(EntityType::Dimension(ae::Dimension::Linear(dim)))
        .unwrap();
    let doc = load_dwg_bytes(&write(&cad)).unwrap();
    assert_eq!(doc.entities.len(), 1);
    let fills: Vec<_> = expand_for_render(&doc)
        .iter()
        .filter(|e| matches!(e.shape, Shape::SolidFill { .. }))
        .map(|e| e.shape.bbox())
        .collect();
    assert_eq!(fills, [(0.0, -5.0, 20.0, 5.0)]);
}

/// An overlay places blocks where `save_dwg` does, with the blocks nested
/// in them, and brings its new layers' linetypes and lineweights.
#[test]
fn an_overlay_adds_blocks_and_layers_as_a_save_does() {
    let dir = std::env::temp_dir().join(format!("codecad-overlay-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let (base, over, plain) = (file("base.dwg"), file("over.dwg"), file("plain.dwg"));
    std::fs::write(&base, write(&CadDocument::new())).unwrap();

    let mut doc = Document::new();
    doc.linetypes.insert(
        "LONG".into(),
        LinetypeDef {
            name: "LONG".into(),
            description: String::new(),
            pattern: vec![30.0, 5.0],
        },
    );
    doc.add_layer_full("NEW", Color::rgb(255, 0, 0), "LONG", 0.5);
    doc.define_block(BlockDef::new(
        "INNER".into(),
        vec![(
            Shape::Line(Line::new((0.0, 0.0), (1.0, 0.0))),
            "NEW".into(),
            None,
        )],
        Point::ZERO,
        "NEW".into(),
    ));
    let inner = Shape::BlockInsert {
        block_name: "INNER".into(),
        position: Point::new(15.0, 20.0),
        rotation: 0.0,
        x_scale: 1.0,
        y_scale: 1.0,
    };
    doc.define_block(BlockDef::new(
        "OUTER".into(),
        vec![(inner, "NEW".into(), None)],
        Point::new(10.0, 20.0),
        "NEW".into(),
    ));
    doc.entities.push(DrawEntity {
        id: EntityId(1),
        layer: "NEW".into(),
        color: None,
        linetype: None,
        lineweight: None,
        transparency: 0,
        shape: Shape::BlockInsert {
            block_name: "OUTER".into(),
            position: Point::new(100.0, 100.0),
            rotation: 0.0,
            x_scale: 1.0,
            y_scale: 1.0,
        },
        attrs: Default::default(),
    });
    assert_line(&doc, (105.0, 100.0), (106.0, 100.0));

    save_dwg(&doc, &plain).unwrap();
    save_dwg_overlay(&doc, &base, &over, &["NEW"]).unwrap();
    for path in [&plain, &over] {
        let bytes = std::fs::read(path).unwrap();
        let saved = load_dwg_bytes(&bytes).unwrap();
        assert_line(&saved, (105.0, 100.0), (106.0, 100.0));
        let layer = saved.layers.iter().find(|l| l.name == "NEW").unwrap();
        assert_eq!((layer.linetype.as_str(), layer.lineweight), ("LONG", 0.5));
        let cad = read(bytes);
        assert_eq!(cad.line_types.get("LONG").unwrap().elements.len(), 2);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
