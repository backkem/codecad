use super::*;
use kurbo::BezPath;

fn line(doc: &mut Document, y: f64, layer: &str) {
    // Through `cad_call`, which also creates the layer.
    let args = json!({ "start": [0, y], "end": [10, y], "layer": layer });
    cadview_core::cad_call(doc, "addLine", &args.to_string()).unwrap();
}

/// A DWG in `dir` with one line on WALLS and one on E_OLD, and the document
/// opened from it.
fn opened(dir: &Path) -> (String, Document) {
    let path = dir.join("plan.dwg").to_string_lossy().to_string();
    let mut doc = Document::new();
    line(&mut doc, 0.0, "WALLS");
    line(&mut doc, 1.0, "E_OLD");
    cadview_core::save_dwg(&doc, &path).unwrap();
    let doc = cadview_core::load_dwg(&path).unwrap();
    (path, doc)
}

fn save_to(
    doc: &Document,
    source: Option<&str>,
    path: &Path,
    overlay: Value,
) -> Result<Value, String> {
    let args = json!({ "path": path.to_string_lossy(), "overlay": overlay });
    save(doc, "saveDwg", &args, source, |p| PathBuf::from(p))
}

/// Entities per layer in a saved DWG, sorted.
fn layers_in(path: &Path) -> Vec<String> {
    let doc = cadview_core::load_dwg(&path.to_string_lossy()).unwrap();
    let mut layers: Vec<String> = doc.entities.iter().map(|e| e.layer.clone()).collect();
    layers.sort();
    layers
}

#[test]
fn save_dwg_writes_the_whole_document_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let (source, mut doc) = opened(dir.path());
    doc.entities.retain(|e| e.layer != "WALLS");
    line(&mut doc, 2.0, "FURNITURE");
    line(&mut doc, 3.0, "E_NEW");

    let out = dir.path().join("out.dwg");
    let v = save_to(&doc, Some(&source), &out, Value::Null).unwrap();
    assert_eq!(v["entities"], 3, "{v}");
    assert!(v.get("overlay").is_none(), "{v}");
    assert_eq!(layers_in(&out), ["E_NEW", "E_OLD", "FURNITURE"]);
}

#[test]
fn an_overlay_keeps_the_source_and_adds_the_named_layers() {
    let dir = tempfile::tempdir().unwrap();
    let (source, mut doc) = opened(dir.path());
    doc.entities.retain(|e| e.layer != "WALLS");
    line(&mut doc, 2.0, "FURNITURE");
    line(&mut doc, 3.0, "E_NEW");
    line(&mut doc, 4.0, "W_NEW");

    // The line on E_OLD is in the source already, so it is not added again.
    let out = dir.path().join("out.dwg");
    let v = save_to(&doc, Some(&source), &out, json!(["E_", "W_"])).unwrap();
    assert_eq!(v["entities"], 2, "{v}");
    assert_eq!(v["overlay"], json!(["E_", "W_"]));
    assert_eq!(v["source"], source.as_str());
    assert_eq!(layers_in(&out), ["E_NEW", "E_OLD", "WALLS", "W_NEW"]);
}

#[test]
fn an_overlay_brings_the_blocks_it_inserts() {
    let dir = tempfile::tempdir().unwrap();
    let (source, mut doc) = opened(dir.path());
    for (method, args) in [
        (
            "defineBlock",
            r#"{"name":"LAMP","shapes":[{"type":"line","start":[0,0],"end":[1,0]}]}"#,
        ),
        ("place", r#"{"block":"LAMP","at":[5,5],"layer":"E_NEW"}"#),
    ] {
        cadview_core::cad_call(&mut doc, method, args).unwrap();
    }
    let out = dir.path().join("out.dwg");
    save_to(&doc, Some(&source), &out, json!(["E_NEW"])).unwrap();
    let back = cadview_core::load_dwg(&out.to_string_lossy()).unwrap();
    assert!(back.blocks.contains_key("LAMP"));
}

#[test]
fn a_wrong_overlay_is_an_error_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (source, doc) = opened(dir.path());
    let out = dir.path().join("out.dwg");
    for bad in [
        json!("E_"),
        json!([]),
        json!([""]),
        json!(["E_", 5]),
        json!({ "layer": "E_" }),
        json!(true),
    ] {
        let e = save_to(&doc, Some(&source), &out, bad.clone()).unwrap_err();
        assert!(e.contains("overlay must be a list"), "{bad}: {e}");
    }
    let e = save_to(&doc, None, &out, json!(["E_"])).unwrap_err();
    assert!(e.contains("opened from a DWG"), "{e}");
    assert!(!out.exists());

    let e = save_to(&doc, Some(&source), Path::new(&source), json!(["E_"])).unwrap_err();
    assert!(e.contains("cannot write over"), "{e}");
    let dxf = dir.path().join("out.dxf");
    let e = save_to(&doc, Some(&source), &dxf, json!(["E_"])).unwrap_err();
    assert!(e.contains(".dwg files only"), "{e}");
}

#[test]
fn save_dwg_counts_what_it_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = Document::new();
    line(&mut doc, 0.0, "0");
    line(&mut doc, 1.0, "0");
    // A curve without a segment has no DWG form.
    doc.entities[1].shape = Shape::CurvePath {
        path: BezPath::new(),
        closed: false,
    };
    let out = dir.path().join("out.dwg");
    let v = save_to(&doc, None, &out, Value::Null).unwrap();
    assert_eq!(v["entities"], 1, "{v}");
    assert_eq!(layers_in(&out).len(), 1);
}

#[test]
fn every_reply_has_its_fields() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = Document::new();
    line(&mut doc, 0.0, "0");
    let at = |name: &str| {
        let path = dir.path().join(name);
        move |_: &str| path.clone()
    };
    for (method, name, fields) in [
        ("save", "a.json", &["ok", "path", "entities"][..]),
        (
            "saveDwg",
            "a.dwg",
            &["ok", "path", "entities", "attrs", "parts"],
        ),
        (
            "saveJson",
            "b.json",
            &["ok", "path", "entities", "bytes", "parts"],
        ),
        ("savePdf", "a.pdf", &["ok", "path", "bytes"]),
    ] {
        let v = save(&doc, method, &json!({}), None, at(name)).unwrap();
        for f in fields {
            assert!(v.get(f).is_some(), "{method}: {f} in {v}");
        }
        assert!(dir.path().join(name).exists(), "{method}");
    }
    let args = json!({ "path": "given" });
    let json = load(&mut doc, "loadJson", &args, |p| Ok(at("b.json")(p))).unwrap();
    assert_eq!(json.reply, json!({ "ok": true, "entities": 1, "parts": 0 }));
    assert!(json.source_dwg.is_none());
    let dwg = load(&mut doc, "loadDwg", &args, |p| Ok(at("a.dwg")(p))).unwrap();
    assert_eq!(dwg.reply, json!({ "ok": true, "entities": 1 }));
    assert!(dwg.source_dwg.unwrap().ends_with("a.dwg"));
}

#[test]
fn a_load_without_a_path_or_file_is_an_error_and_keeps_the_document() {
    let mut doc = Document::new();
    line(&mut doc, 0.0, "0");
    for method in ["loadDwg", "loadJson"] {
        for args in [json!({}), json!({ "path": "" })] {
            let e = load(&mut doc, method, &args, |p| Ok(p.into()))
                .err()
                .unwrap();
            assert_eq!(e, format!("{method}: path required"));
        }
        let args = json!({ "path": "no/such/file" });
        let e = load(&mut doc, method, &args, |p| Ok(p.into()))
            .err()
            .unwrap();
        assert!(e.starts_with(&format!("{method}: ")), "{e}");
    }
    assert_eq!(doc.entities.len(), 1);
}
