//! Block inserts: children, expansion for queries and for drawing.

use crate::*;
use kurbo::{Circle, Line, Point};

#[test]
fn clone_block_with_text_replace() {
    let mut doc = Document::new();
    doc.define_block(BlockDef {
        attrs: Default::default(),
        shape_attrs: Vec::new(),
        name: "SOCKET_3".into(),
        shapes: vec![
            (
                Shape::Circle(Circle::new(Point::new(0.0, 0.0), 10.0)),
                String::new(),
                None,
            ),
            (
                Shape::Text {
                    text: "3".into(),
                    position: Point::new(5.0, 0.0),
                    height: 7.0,
                    rotation: 0.0,
                },
                String::new(),
                None,
            ),
        ],
        insert_point: Point::ZERO,
        default_layer: "E_POWR".into(),
    });

    let result = cad_call(
        &mut doc,
        "clone",
        r#"{"source":"SOCKET_3","name":"SOCKET_5","replaceText":{"3":"5"}}"#,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["name"], "SOCKET_5");
    assert_eq!(v["clonedFrom"], "SOCKET_3");
    assert_eq!(v["shapeCount"], 2);

    let cloned = doc.blocks.get("SOCKET_5").unwrap();
    let text_shape = cloned
        .shapes
        .iter()
        .find(|(s, _, _)| matches!(s, Shape::Text { .. }))
        .unwrap();
    if let Shape::Text { text, .. } = &text_shape.0 {
        assert_eq!(text, "5");
    } else {
        panic!("expected text shape");
    }

    let orig = doc.blocks.get("SOCKET_3").unwrap();
    let orig_text = orig
        .shapes
        .iter()
        .find(|(s, _, _)| matches!(s, Shape::Text { .. }))
        .unwrap();
    if let Shape::Text { text, .. } = &orig_text.0 {
        assert_eq!(text, "3");
    }

    let ids1 = doc.place_block("SOCKET_3", Point::new(0.0, 0.0), 0.0, None);
    let ids2 = doc.place_block("SOCKET_5", Point::new(100.0, 0.0), 0.0, None);
    assert!(!ids1.is_empty());
    assert!(!ids2.is_empty());
}

// ── block expansion tests ────────────────────────────────────

fn make_block_doc() -> Document {
    let mut doc = Document::new();
    doc.define_block(BlockDef {
        attrs: Default::default(),
        shape_attrs: Vec::new(),
        name: "BOX".into(),
        shapes: vec![
            (
                Shape::Line(Line::new(Point::new(0.0, 0.0), Point::new(10.0, 0.0))),
                String::new(),
                None,
            ),
            (
                Shape::Circle(Circle::new(Point::new(5.0, 5.0), 2.0)),
                "inner".to_string(),
                Some(Color::rgb(255, 0, 0)),
            ),
        ],
        insert_point: Point::ZERO,
        default_layer: "0".into(),
    });
    doc
}

#[test]
fn entities_expand_basic() {
    let mut doc = make_block_doc();
    cad_call(&mut doc, "place", r#"{"block":"BOX","at":[100,200]}"#).unwrap();
    let result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    // Should have 2 expanded sub-entities + 1 block_insert = 3
    assert_eq!(ents.len(), 3);
    let types: Vec<&str> = ents.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert!(types.contains(&"line"));
    assert!(types.contains(&"circle"));
    assert!(types.contains(&"block_insert"));
}

#[test]
fn entities_expand_transforms_position() {
    let mut doc = make_block_doc();
    cad_call(&mut doc, "place", r#"{"block":"BOX","at":[100,200]}"#).unwrap();
    let result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    // The expanded line should be translated to [100,200]->[110,200]
    let line = ents.iter().find(|e| e["type"] == "line").unwrap();
    let start = line["start"].as_array().unwrap();
    assert!((start[0].as_f64().unwrap() - 100.0).abs() < 1e-6);
    assert!((start[1].as_f64().unwrap() - 200.0).abs() < 1e-6);
    let end = line["end"].as_array().unwrap();
    assert!((end[0].as_f64().unwrap() - 110.0).abs() < 1e-6);
}

#[test]
fn entities_expand_with_rotation() {
    let mut doc = make_block_doc();
    // Place at origin with 90-degree rotation
    cad_call(
        &mut doc,
        "place",
        r#"{"block":"BOX","at":[0,0],"rotation":90}"#,
    )
    .unwrap();
    let result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    let line = ents.iter().find(|e| e["type"] == "line").unwrap();
    // Original line (0,0)->(10,0) rotated 90° CCW => (0,0)->(0,10)
    let end = line["end"].as_array().unwrap();
    assert!(
        end[0].as_f64().unwrap().abs() < 1e-6,
        "rotated end x should be ~0"
    );
    assert!(
        (end[1].as_f64().unwrap() - 10.0).abs() < 1e-6,
        "rotated end y should be ~10"
    );
}

#[test]
fn entities_expand_with_scale() {
    let mut doc = make_block_doc();
    cad_call(&mut doc, "place", r#"{"block":"BOX","at":[0,0],"scale":2}"#).unwrap();
    let result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    let line = ents.iter().find(|e| e["type"] == "line").unwrap();
    let end = line["end"].as_array().unwrap();
    assert!(
        (end[0].as_f64().unwrap() - 20.0).abs() < 1e-6,
        "scaled end x should be 20"
    );
}

#[test]
fn entities_expand_layer_inheritance() {
    let mut doc = make_block_doc();
    cad_call(&mut doc, "place", r#"{"block":"BOX","at":[0,0]}"#).unwrap();
    let result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    // Shape with empty layer inherits from the block_insert's layer
    let line = ents.iter().find(|e| e["type"] == "line").unwrap();
    assert_eq!(line["layer"], "0");
    // Shape with explicit layer keeps it
    let circle = ents.iter().find(|e| e["type"] == "circle").unwrap();
    assert_eq!(circle["layer"], "inner");
}

#[test]
fn entities_expand_color_inheritance() {
    let mut doc = make_block_doc();
    // Place with a non-white layer color
    cad_call(
        &mut doc,
        "addLayer",
        r#"{"name":"colored","color":[0,128,255]}"#,
    )
    .unwrap();
    cad_call(
        &mut doc,
        "place",
        r#"{"block":"BOX","at":[0,0],"layer":"colored"}"#,
    )
    .unwrap();
    let result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    // The line shape has Color::WHITE, so it should inherit the insert's color
    let line = ents.iter().find(|e| e["type"] == "line").unwrap();
    let c = line["color"].as_array().unwrap();
    assert_eq!(c[0].as_u64().unwrap(), 0);
    assert_eq!(c[1].as_u64().unwrap(), 128);
    assert_eq!(c[2].as_u64().unwrap(), 255);
    // The circle has explicit red, should keep it
    let circle = ents.iter().find(|e| e["type"] == "circle").unwrap();
    let c = circle["color"].as_array().unwrap();
    assert_eq!(c[0].as_u64().unwrap(), 255);
    assert_eq!(c[1].as_u64().unwrap(), 0);
}

// ── children method tests ────────────────────────────────────

#[test]
fn children_of_block_insert() {
    let mut doc = make_block_doc();
    let result = cad_call(&mut doc, "place", r#"{"block":"BOX","at":[50,60]}"#).unwrap();
    let placed: serde_json::Value = serde_json::from_str(&result).unwrap();
    let id = placed["id"].as_str().unwrap();

    let result = cad_call(&mut doc, "children", &format!(r#"{{"id":"{}"}}"#, id)).unwrap();
    let children: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    assert_eq!(children.len(), 2);
    let types: Vec<&str> = children
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"line"));
    assert!(types.contains(&"circle"));
}

#[test]
fn children_of_non_block_returns_empty() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[10,0]}"#).unwrap();
    let result = cad_call(&mut doc, "children", r#"{"id":"e_1"}"#).unwrap();
    let children: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    assert!(children.is_empty());
}

#[test]
fn children_transforms_match_expand() {
    let mut doc = make_block_doc();
    let result = cad_call(
        &mut doc,
        "place",
        r#"{"block":"BOX","at":[10,20],"rotation":45}"#,
    )
    .unwrap();
    let placed: serde_json::Value = serde_json::from_str(&result).unwrap();
    let id = placed["id"].as_str().unwrap();

    let children_result = cad_call(&mut doc, "children", &format!(r#"{{"id":"{}"}}"#, id)).unwrap();
    let children: Vec<serde_json::Value> = serde_json::from_str(&children_result).unwrap();

    let expand_result = cad_call(&mut doc, "entities", r#"{"expand":true}"#).unwrap();
    let expanded: Vec<serde_json::Value> = serde_json::from_str(&expand_result).unwrap();
    let expanded_line = expanded.iter().find(|e| e["type"] == "line").unwrap();
    let children_line = children.iter().find(|e| e["type"] == "line").unwrap();

    // Same transform applied, so positions should match
    assert_eq!(expanded_line["start"], children_line["start"]);
    assert_eq!(expanded_line["end"], children_line["end"]);
}

#[test]
fn entities_layer_filter_with_expand() {
    let mut doc = make_block_doc();
    cad_call(
        &mut doc,
        "addLine",
        r#"{"start":[0,0],"end":[1,0],"layer":"inner"}"#,
    )
    .unwrap();
    cad_call(&mut doc, "place", r#"{"block":"BOX","at":[0,0]}"#).unwrap();

    // Filter to "inner" layer with expand: should get the standalone line
    // + the expanded circle (which has layer "inner" in the block def)
    let result = cad_call(&mut doc, "entities", r#"{"layer":"inner","expand":true}"#).unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    assert!(ents.iter().all(|e| e["layer"] == "inner"));
    assert_eq!(ents.len(), 2); // standalone line + expanded circle
}

// ── expand_for_render tests ──────────────────────────────────

#[test]
fn expand_for_render_blocks() {
    let mut doc = make_block_doc();
    doc.place_block("BOX", Point::new(10.0, 20.0), 0.0, None);
    let expanded = expand_for_render(&doc);
    // Should have expanded sub-entities from the block (line + circle)
    assert!(expanded.iter().any(|e| matches!(&e.shape, Shape::Line(_))));
    assert!(expanded
        .iter()
        .any(|e| matches!(&e.shape, Shape::Circle(_))));
    // No BlockInsert in expanded output
    assert!(!expanded
        .iter()
        .any(|e| matches!(&e.shape, Shape::BlockInsert { .. })));
}

#[test]
fn expand_for_render_text() {
    let mut doc = Document::new();
    doc.entities.push(DrawEntity {
        attrs: Default::default(),
        id: EntityId(1),
        layer: "0".into(),
        color: None,
        shape: Shape::Text {
            text: "Hi".into(),
            position: Point::new(0.0, 0.0),
            height: 10.0,
            rotation: 0.0,
        },
        linetype: None,
        lineweight: None,
        transparency: 0,
    });
    let expanded = expand_for_render(&doc);
    // Text should become CurvePath entities (glyph outlines)
    assert!(!expanded.is_empty());
    assert!(expanded
        .iter()
        .all(|e| matches!(&e.shape, Shape::CurvePath { .. })));
    // No raw Text in output
    assert!(!expanded
        .iter()
        .any(|e| matches!(&e.shape, Shape::Text { .. })));
}

#[test]
fn expand_for_render_text_in_blocks() {
    let mut doc = Document::new();
    doc.define_block(BlockDef {
        attrs: Default::default(),
        shape_attrs: Vec::new(),
        name: "LABEL".into(),
        shapes: vec![(
            Shape::Text {
                text: "A".into(),
                position: Point::new(0.0, 0.0),
                height: 5.0,
                rotation: 0.0,
            },
            String::new(),
            None,
        )],
        insert_point: Point::ZERO,
        default_layer: "0".into(),
    });
    doc.place_block("LABEL", Point::new(0.0, 0.0), 0.0, None);
    let expanded = expand_for_render(&doc);
    // Block-internal Text should be expanded to CurvePaths (second pass)
    assert!(!expanded.is_empty());
    assert!(expanded
        .iter()
        .all(|e| matches!(&e.shape, Shape::CurvePath { .. })));
    assert!(!expanded
        .iter()
        .any(|e| matches!(&e.shape, Shape::Text { .. })));
}
