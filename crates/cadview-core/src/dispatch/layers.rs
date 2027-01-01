//! Layers, linetypes and the ACI palette.

use super::args::{parse_args, ColorArg, R};
use super::Method;
use crate::document::Document;
use crate::types::{Color, LinetypeDef};
use serde::Deserialize;

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "addLayer",
        args: "{name, color?, linetype?, lineweight?}",
        desc: "Create/update layer",
        run: add_layer,
    },
    Method {
        name: "addLinetype",
        args: "{name, pattern, description?}",
        desc: "Define named linetype. pattern=[dash,gap,...] in drawing units",
        run: add_linetype,
    },
    Method {
        name: "linetypes",
        args: "{}",
        desc: "List all defined linetypes",
        run: linetypes,
    },
    Method {
        name: "aciColors",
        args: "{}",
        desc: "ACI palette: 255 entries of {index, color: [r,g,b]}",
        run: aci_colors,
    },
];

fn add_layer(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        name: String,
        #[serde(default)]
        color: Option<ColorArg>,
        #[serde(default)]
        visible: Option<bool>,
        #[serde(default)]
        linetype: Option<String>,
        #[serde(default)]
        lineweight: Option<f64>,
    }
    let a: Args = parse_args(args)?;
    let color = a.color.map_or(Color::WHITE, ColorArg::resolve);
    doc.add_layer(&a.name, color);
    if let Some(false) = a.visible {
        if let Some(layer) = doc.layers.iter_mut().find(|l| l.name == a.name) {
            layer.visible = false;
        }
    }
    if let Some(lt) = &a.linetype {
        if let Some(layer) = doc.layers.iter_mut().find(|l| l.name == a.name) {
            layer.linetype = lt.clone();
        }
    }
    if let Some(lw) = a.lineweight {
        if let Some(layer) = doc.layers.iter_mut().find(|l| l.name == a.name) {
            layer.lineweight = lw;
        }
    }
    Ok(serde_json::json!({
        "name": a.name,
        "color": [color.r, color.g, color.b],
        "linetype": doc.layers.iter().find(|l| l.name == a.name).map(|l| &l.linetype),
        "lineweight": doc.layers.iter().find(|l| l.name == a.name).map(|l| l.lineweight),
    })
    .to_string())
}

fn add_linetype(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        name: String,
        pattern: Vec<f64>,
        #[serde(default)]
        description: Option<String>,
    }
    let a: Args = parse_args(args)?;
    doc.linetypes.insert(
        a.name.clone(),
        LinetypeDef {
            name: a.name.clone(),
            description: a.description.unwrap_or_default(),
            pattern: a.pattern.clone(),
        },
    );
    Ok(serde_json::json!({"name": a.name, "pattern": a.pattern}).to_string())
}

fn linetypes(doc: &mut Document, _args: &str) -> R {
    let lts: Vec<serde_json::Value> = doc
        .linetypes
        .values()
        .map(|lt| {
            serde_json::json!({
                "name": lt.name,
                "description": lt.description,
                "pattern": lt.pattern,
            })
        })
        .collect();
    serde_json::to_string(&lts).map_err(|e| e.to_string())
}

fn aci_colors(_doc: &mut Document, _args: &str) -> R {
    let colors: Vec<serde_json::Value> = (1u16..=255)
        .map(|i| {
            let (r, g, b) = acadrust::types::ACI_COLORS[i as usize];
            serde_json::json!({"index": i, "color": [r, g, b]})
        })
        .collect();
    serde_json::to_string(&colors).map_err(|e| e.to_string())
}
