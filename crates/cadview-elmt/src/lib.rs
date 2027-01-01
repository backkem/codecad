//! QElectroTech symbols (`.elmt` files) as block definitions.
//!
//! The format belongs to one trade and the files come from disk, so this
//! is a crate of its own and not part of cadview-core. A shell with a file
//! system offers it to scripts by asking [`call`] before or after
//! `cadview_core::cad_call`; both speak the same method-plus-JSON.
//!
//! - `loadElmt {path, name?, defaultLayer?, anchor?}` defines one symbol
//!   as a block. `anchor` picks its insert point: the symbol's hotspot
//!   (default), `"terminal"` (its first terminal) or `"center"` (the middle
//!   of its box).
//! - `loadElmtDir {path, defaultLayer?}` defines every symbol in a folder.
//!
//! Paths are used as given: resolving and restricting them is the
//! caller's job.

mod parse;

pub use parse::{load_elmt, load_elmt_dir, parse_elmt, ElmtSymbol, Terminal};

use cadview_core::Document;
use kurbo::Point;
use serde::Deserialize;

/// Answers `loadElmt` and `loadElmtDir`. `None` for any other method.
pub fn call(doc: &mut Document, method: &str, args_json: &str) -> Option<Result<String, String>> {
    match method {
        "loadElmt" => Some(define_symbol(doc, args_json)),
        "loadElmtDir" => Some(define_folder(doc, args_json)),
        _ => None,
    }
}

fn parse_args<T: serde::de::DeserializeOwned>(args: &str) -> Result<T, String> {
    serde_json::from_str(args).map_err(|e| format!("bad args: {e}"))
}

fn default_layer() -> String {
    "0".to_string()
}

fn define_symbol(doc: &mut Document, args: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default = "default_layer", rename = "defaultLayer")]
        default_layer: String,
        #[serde(default)]
        anchor: Option<String>,
    }
    let a: Args = parse_args(args)?;
    let mut sym = load_elmt(&a.path).map_err(|e| format!("loadElmt: {e}"))?;
    if let Some(name) = a.name {
        sym.block.name = name;
    }
    if !a.default_layer.is_empty() {
        sym.block.default_layer = a.default_layer;
    }
    match a.anchor.as_deref() {
        Some("terminal") => {
            if let Some(t) = sym.terminals.first() {
                sym.block.insert_point = t.position;
            }
        }
        Some("center") => {
            if let Some(c) = center(&sym) {
                sym.block.insert_point = c;
            }
        }
        _ => {} // the hotspot, already at the origin
    }
    let block_name = sym.block.name.clone();
    let shape_count = sym.block.shapes.len();
    let insert_pt = sym.block.insert_point;
    doc.define_block(sym.block);
    Ok(serde_json::json!({
        "name": block_name,
        "shapeCount": shape_count,
        "insertPoint": [insert_pt.x, insert_pt.y],
        "terminals": sym.terminals.iter().map(|t| {
            serde_json::json!({
                "x": t.position.x, "y": t.position.y,
                "orientation": t.orientation,
            })
        }).collect::<Vec<_>>(),
        "en": sym.en_standard,
    })
    .to_string())
}

/// The middle of the box around a symbol's shapes; `None` without shapes.
fn center(sym: &ElmtSymbol) -> Option<Point> {
    let mut min = Point::new(f64::INFINITY, f64::INFINITY);
    let mut max = Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (shape, _, _) in &sym.block.shapes {
        let (x0, y0, x1, y1) = shape.bbox();
        min = Point::new(min.x.min(x0), min.y.min(y0));
        max = Point::new(max.x.max(x1), max.y.max(y1));
    }
    min.x
        .is_finite()
        .then(|| Point::new((min.x + max.x) / 2.0, (min.y + max.y) / 2.0))
}

fn define_folder(doc: &mut Document, args: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        #[serde(default = "default_layer", rename = "defaultLayer")]
        default_layer: String,
    }
    let a: Args = parse_args(args)?;
    let symbols = load_elmt_dir(&a.path).map_err(|e| format!("loadElmtDir: {e}"))?;
    let mut loaded = Vec::new();
    for mut sym in symbols {
        if !a.default_layer.is_empty() {
            sym.block.default_layer = a.default_layer.clone();
        }
        loaded.push(serde_json::json!({
            "name": sym.block.name,
            "shapeCount": sym.block.shapes.len(),
        }));
        doc.define_block(sym.block);
    }
    Ok(serde_json::json!({ "loaded": loaded }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const SYMBOLS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../vendor/qelectrotech-elements"
    );

    fn run(doc: &mut Document, method: &str, args: Value) -> Result<Value, String> {
        let out = call(doc, method, &args.to_string()).expect("a method of this crate")?;
        Ok(serde_json::from_str(&out).unwrap())
    }

    #[test]
    fn other_methods_are_not_answered() {
        assert!(call(&mut Document::new(), "describe", "{}").is_none());
    }

    #[test]
    fn load_elmt_defines_a_block_with_the_asked_anchor() {
        let mut doc = Document::new();
        let path = format!("{SYMBOLS}/lampe.elmt");
        let hotspot = run(&mut doc, "loadElmt", json!({ "path": path })).unwrap();
        assert_eq!(hotspot["name"], "Light");
        assert_eq!(hotspot["shapeCount"], 3);
        assert_eq!(hotspot["insertPoint"], json!([0.0, 0.0]));
        assert_eq!(doc.blocks["Light"].default_layer, "0");

        let t = run(
            &mut doc,
            "loadElmt",
            json!({"path": path, "name": "LAMP", "defaultLayer": "E", "anchor": "terminal"}),
        )
        .unwrap();
        let first = &t["terminals"][0];
        assert_eq!(t["insertPoint"], json!([first["x"], first["y"]]));
        assert_eq!(doc.blocks["LAMP"].default_layer, "E");

        // A lamp is a circle with a cross in it: its centre is the circle's.
        let c = run(
            &mut doc,
            "loadElmt",
            json!({"path": path, "name": "MID", "anchor": "center"}),
        )
        .unwrap();
        let circle = doc.blocks["MID"]
            .shapes
            .iter()
            .find_map(|(s, _, _)| match s {
                cadview_core::Shape::Circle(c) => Some(c.center),
                _ => None,
            })
            .unwrap();
        assert!((c["insertPoint"][0].as_f64().unwrap() - circle.x).abs() < 1e-9);
        assert!((c["insertPoint"][1].as_f64().unwrap() - circle.y).abs() < 1e-9);
    }

    #[test]
    fn load_elmt_dir_defines_every_symbol() {
        let mut doc = Document::new();
        let out = run(&mut doc, "loadElmtDir", json!({ "path": SYMBOLS })).unwrap();
        let loaded = out["loaded"].as_array().unwrap();
        let files = std::fs::read_dir(SYMBOLS)
            .unwrap()
            .filter(|e| {
                let path = e.as_ref().unwrap().path();
                path.extension().is_some_and(|x| x == "elmt")
            })
            .count();
        assert_eq!(loaded.len(), files);
        for l in loaded {
            assert!(doc.blocks.contains_key(l["name"].as_str().unwrap()));
        }
    }

    #[test]
    fn errors_name_the_method_or_the_argument() {
        let mut doc = Document::new();
        let e = run(&mut doc, "loadElmt", json!({"path": "no/such.elmt"})).unwrap_err();
        assert!(e.starts_with("loadElmt: read no/such.elmt"), "{e}");
        let e = run(&mut doc, "loadElmtDir", json!({"path": "no/such"})).unwrap_err();
        assert!(e.starts_with("loadElmtDir: read dir no/such"), "{e}");
        let e = run(&mut doc, "loadElmt", json!({})).unwrap_err();
        assert!(e.starts_with("bad args: missing field `path`"), "{e}");
    }
}
