//! The basic `cad_call` methods, through the JSON interface.

use crate::*;
use kurbo::Point;

#[test]
fn cad_call_copy() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[5,0]}"#).unwrap();
    let result = cad_call(&mut doc, "copy", r#"{"target":"e_1","dx":10,"dy":0}"#).unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(doc.entities.len(), 2);
}

#[test]
fn cad_call_rotate() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[1,0],"end":[2,0]}"#).unwrap();
    let result = cad_call(
        &mut doc,
        "rotate",
        r#"{"target":"e_1","center":[0,0],"angle":90}"#,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["rotated"].as_array().unwrap().len(), 1);
}

#[test]
fn cad_call_mirror() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[1,2],"end":[3,4]}"#).unwrap();
    let result = cad_call(
        &mut doc,
        "mirror",
        r#"{"target":"e_1","p1":[0,0],"p2":[1,0]}"#,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["mirrored"].as_array().unwrap().len(), 1);
}

#[test]
fn cad_call_describe() {
    let mut doc = Document::new();
    doc.add_line(Point::new(0.0, 0.0), Point::new(5.0, 0.0), "S_WALL", None);
    doc.add_circle(Point::new(3.0, 3.0), 1.0, "E_LITE", None);

    let result = cad_call(&mut doc, "describe", "{}").unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["entities"], 2);
}

#[test]
fn cad_call_add_and_query() {
    let mut doc = Document::new();

    let result = cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[5,3]}"#).unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["type"], "line");
    assert!(v["id"].as_str().unwrap().starts_with("e_"));

    let id = v["id"].as_str().unwrap();
    let result = cad_call(&mut doc, "entity", &format!(r#"{{"id":"{id}"}}"#)).unwrap();
    let v2: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v2["id"], id);
}

#[test]
fn cad_call_remove_with_array() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[1,0]}"#).unwrap();
    cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[0,1]}"#).unwrap();
    assert_eq!(doc.entities.len(), 2);

    cad_call(&mut doc, "remove", r#"{"target":["e_1","e_2"]}"#).unwrap();
    assert_eq!(doc.entities.len(), 0);
}

#[test]
fn cad_call_move() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[5,0]}"#).unwrap();
    cad_call(&mut doc, "move", r#"{"target":"e_1","dx":10,"dy":20}"#).unwrap();

    let ent = doc.entity(EntityId(1)).unwrap();
    if let Shape::Line(l) = &ent.shape {
        assert!((l.p0.x - 10.0).abs() < 1e-10);
        assert!((l.p0.y - 20.0).abs() < 1e-10);
    }
}

#[test]
fn trim_via_cad_call() {
    let mut doc = Document::new();
    cad_call(&mut doc, "addLine", r#"{"start":[0,0],"end":[100,0]}"#).unwrap();
    let result = cad_call(
        &mut doc,
        "trim",
        r#"{"id":"e_1","cut":[70,0],"keep":"start"}"#,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(v["type"], "line");
    let end = v["end"].as_array().unwrap();
    assert!((end[0].as_f64().unwrap() - 70.0).abs() < 1e-6);
}

// ── layer filter tests ───────────────────────────────────────

#[test]
fn entities_layer_filter() {
    let mut doc = Document::new();
    cad_call(
        &mut doc,
        "addLayer",
        r#"{"name":"walls","color":[255,255,255]}"#,
    )
    .unwrap();
    cad_call(
        &mut doc,
        "addLayer",
        r#"{"name":"doors","color":[0,255,0]}"#,
    )
    .unwrap();
    cad_call(
        &mut doc,
        "addLine",
        r#"{"start":[0,0],"end":[10,0],"layer":"walls"}"#,
    )
    .unwrap();
    cad_call(
        &mut doc,
        "addLine",
        r#"{"start":[0,0],"end":[0,10],"layer":"walls"}"#,
    )
    .unwrap();
    cad_call(
        &mut doc,
        "addCircle",
        r#"{"center":[5,5],"radius":1,"layer":"doors"}"#,
    )
    .unwrap();

    let all = cad_call(&mut doc, "entities", "{}").unwrap();
    let all: Vec<serde_json::Value> = serde_json::from_str(&all).unwrap();
    assert_eq!(all.len(), 3);

    let walls = cad_call(&mut doc, "entities", r#"{"layer":"walls"}"#).unwrap();
    let walls: Vec<serde_json::Value> = serde_json::from_str(&walls).unwrap();
    assert_eq!(walls.len(), 2);
    assert!(walls.iter().all(|e| e["layer"] == "walls"));

    let doors = cad_call(&mut doc, "entities", r#"{"layer":"doors"}"#).unwrap();
    let doors: Vec<serde_json::Value> = serde_json::from_str(&doors).unwrap();
    assert_eq!(doors.len(), 1);
    assert_eq!(doors[0]["type"], "circle");
}

// ── mtext/text summary field tests ───────────────────────────

#[test]
fn text_entity_has_top_level_fields() {
    let mut doc = Document::new();
    doc.entities.push(DrawEntity {
        attrs: Default::default(),
        id: EntityId(1),
        layer: "0".to_string(),
        color: None,
        shape: Shape::Text {
            text: "Hello".into(),
            position: Point::new(10.0, 20.0),
            height: 5.0,
            rotation: 0.0,
        },
        linetype: None,
        lineweight: None,
        transparency: 0,
    });
    let result = cad_call(&mut doc, "entities", "{}").unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    assert_eq!(ents[0]["text"], "Hello");
    assert_eq!(ents[0]["height"], 5.0);
    let start = ents[0]["start"].as_array().unwrap();
    assert_eq!(start[0].as_f64().unwrap(), 10.0);
    assert_eq!(start[1].as_f64().unwrap(), 20.0);
}

#[test]
fn mtext_entity_has_top_level_fields() {
    let mut doc = Document::new();
    doc.entities.push(DrawEntity {
        attrs: Default::default(),
        id: EntityId(1),
        layer: "0".to_string(),
        color: None,
        shape: Shape::MText {
            text: "\\Arich\\P".into(),
            plain_text: "Hello World".into(),
            position: Point::new(30.0, 40.0),
            height: 7.5,
            rotation: 0.5,
        },
        linetype: None,
        lineweight: None,
        transparency: 0,
    });
    let result = cad_call(&mut doc, "entities", "{}").unwrap();
    let ents: Vec<serde_json::Value> = serde_json::from_str(&result).unwrap();
    assert_eq!(ents[0]["text"], "Hello World");
    assert_eq!(ents[0]["height"], 7.5);
    assert!((ents[0]["rotation"].as_f64().unwrap() - 0.5_f64.to_degrees()).abs() < 1e-6);
}
