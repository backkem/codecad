//! Block definitions and their placement.

use super::args::{
    default_layer, ent_json, ok, parse_args, parse_vertices, point_val, pt, verts_to_shape,
    ColorArg, R,
};
use super::Method;
use crate::annotate::{self, HAlign, VAlign};
use crate::document::{BlockDef, Document};
use crate::dwg::load_dwg;
use crate::types::{Color, Shape};
use kurbo::{Circle, Line, Point};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "defineBlock",
        args: "{name, shapes, insert_point?, default_layer?, attrs?}",
        desc: "Define block from shapes: line|circle|arc|polyline|text",
        run: define_block,
    },
    Method {
        name: "place",
        args: "{block, at, rotation?, scale? (n | [sx,sy]), xScale?, yScale?, layer?, attrs?}",
        desc: "Place block instance",
        run: place,
    },
    Method {
        name: "clone",
        args: "{source, name, replaceText?}",
        desc: "Clone block def with text substitution",
        run: clone_block,
    },
    Method {
        name: "loadDwgAsBlock",
        args: "{path, name, insertPoint?, defaultLayer?}",
        desc: "Define a block from every entity of a DWG file (reads the file system)",
        run: load_dwg_as_block,
    },
];

fn define_block(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct ShapeDef {
        #[serde(rename = "type")]
        shape_type: String,
        #[serde(default)]
        start: Option<[f64; 2]>,
        #[serde(default)]
        end: Option<[f64; 2]>,
        #[serde(default)]
        center: Option<[f64; 2]>,
        #[serde(default)]
        radius: Option<f64>,
        #[serde(default)]
        from: Option<f64>,
        #[serde(default)]
        to: Option<f64>,
        #[serde(default)]
        points: Option<Vec<Vec<f64>>>,
        #[serde(default)]
        closed: Option<bool>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default, alias = "position")]
        at: Option<[f64; 2]>,
        #[serde(default)]
        height: Option<f64>,
        #[serde(default)]
        rotation: Option<f64>,
        #[serde(default)]
        align: Option<String>,
        #[serde(default)]
        valign: Option<String>,
        #[serde(default)]
        layer: Option<String>,
        #[serde(default, deserialize_with = "crate::attrs::deserialize")]
        attrs: crate::attrs::Attrs,
        #[serde(default)]
        color: Option<ColorArg>,
    }
    #[derive(Deserialize)]
    struct A {
        name: String,
        shapes: Vec<ShapeDef>,
        #[serde(default, alias = "insertPoint")]
        insert_point: Option<[f64; 2]>,
        #[serde(default = "default_layer", alias = "defaultLayer")]
        default_layer: String,
        #[serde(default, deserialize_with = "crate::attrs::deserialize")]
        attrs: crate::attrs::Attrs,
    }
    let a: A = parse_args(args)?;
    let mut shapes = Vec::new();
    let mut shape_attrs = Vec::new();
    for (i, sd) in a.shapes.iter().enumerate() {
        let color = sd.color.clone().map(ColorArg::resolve);
        let layer = sd.layer.clone().unwrap_or_default();
        let shape = match sd.shape_type.as_str() {
            "line" => {
                let s = sd.start.ok_or("line needs start")?;
                let e = sd.end.ok_or("line needs end")?;
                Shape::Line(Line::new(pt(s), pt(e)))
            }
            "circle" => {
                let c = sd.center.ok_or("circle needs center")?;
                let r = sd.radius.ok_or("circle needs radius")?;
                Shape::Circle(Circle::new(pt(c), r))
            }
            "arc" => {
                let c = sd.center.ok_or("arc needs center")?;
                let r = sd.radius.ok_or("arc needs radius")?;
                Shape::Arc {
                    center: pt(c),
                    radius: r,
                    start_angle: sd.from.unwrap_or(0.0).to_radians(),
                    end_angle: sd.to.unwrap_or(360.0).to_radians(),
                }
            }
            "polyline" => {
                let pts = sd.points.as_ref().ok_or("polyline needs points")?;
                verts_to_shape(parse_vertices(pts, &None)?, sd.closed.unwrap_or(false))
            }
            "text" => {
                let t = sd.text.clone().ok_or("text shape needs text")?;
                let at = sd.at.ok_or("text shape needs at")?;
                let h = sd.height.unwrap_or(2.5);
                let rot = sd.rotation.unwrap_or(0.0).to_radians();
                let pos = annotate::aligned_text_position(
                    &t,
                    pt(at),
                    h,
                    rot,
                    HAlign::parse(sd.align.as_deref())?,
                    VAlign::parse(sd.valign.as_deref())?,
                );
                Shape::Text {
                    text: t,
                    position: pos,
                    height: h,
                    rotation: rot,
                }
            }
            other => return Err(format!("unknown block shape type (shape {i}): {other}")),
        };
        shapes.push((shape, layer, color));
        shape_attrs.push(sd.attrs.clone());
    }
    let ip = a.insert_point.unwrap_or([0.0, 0.0]);
    doc.define_block(BlockDef {
        attrs: a.attrs,
        shape_attrs,
        name: a.name.clone(),
        shapes,
        insert_point: pt(ip),
        default_layer: a.default_layer,
    });
    ok(json!({ "defined": a.name }))
}

fn place(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        block: String,
        at: [f64; 2],
        #[serde(default)]
        rotation: f64,
        #[serde(default)]
        layer: Option<String>,
        /// number or [sx, sy]
        #[serde(default)]
        scale: Option<Value>,
        #[serde(default, rename = "xScale")]
        x_scale: Option<f64>,
        #[serde(default, rename = "yScale")]
        y_scale: Option<f64>,
        #[serde(default, deserialize_with = "crate::attrs::deserialize")]
        attrs: crate::attrs::Attrs,
    }
    let a: A = parse_args(args)?;
    let (mut sx, mut sy) = match &a.scale {
        None | Some(Value::Null) => (1.0, 1.0),
        Some(Value::Number(n)) => {
            let s = n.as_f64().unwrap_or(1.0);
            (s, s)
        }
        Some(v @ Value::Array(_)) => {
            let p = point_val(v)?;
            (p.x, p.y)
        }
        _ => return Err("scale must be a number or [sx, sy]".into()),
    };
    if let Some(x) = a.x_scale {
        sx = x;
    }
    if let Some(y) = a.y_scale {
        sy = y;
    }
    let ids = doc.place_block_scaled(&a.block, pt(a.at), a.rotation, sx, sy, a.layer.as_deref());
    if ids.is_empty() {
        return Err(format!("block '{}' not defined", a.block));
    }
    if let Some(e) = doc.entity_mut(ids[0]) {
        e.attrs = a.attrs;
    }
    ok(ent_json(doc, ids[0]))
}

/// Clone a block definition under a new name, with optional text
/// replacements. Useful for variants of one symbol (SOCKET_3 -> SOCKET_4).
fn clone_block(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        source: String,
        name: String,
        #[serde(default, rename = "replaceText")]
        replace_text: Option<HashMap<String, String>>,
    }
    let a: Args = parse_args(args)?;
    let source_def = doc
        .blocks
        .get(&a.source)
        .ok_or_else(|| format!("block '{}' not defined", a.source))?
        .clone();
    let mut new_def = BlockDef {
        attrs: source_def.attrs.clone(),
        shape_attrs: source_def.shape_attrs.clone(),
        name: a.name.clone(),
        shapes: source_def.shapes.clone(),
        insert_point: source_def.insert_point,
        default_layer: source_def.default_layer.clone(),
    };
    // Apply text replacements across all Text and MText shapes
    if let Some(replacements) = &a.replace_text {
        for (shape, _, _) in &mut new_def.shapes {
            match shape {
                Shape::Text { text, .. } => {
                    for (from, to) in replacements {
                        if text.contains(from.as_str()) {
                            *text = text.replace(from.as_str(), to.as_str());
                        }
                    }
                }
                Shape::MText {
                    text, plain_text, ..
                } => {
                    for (from, to) in replacements {
                        if text.contains(from.as_str()) {
                            *text = text.replace(from.as_str(), to.as_str());
                        }
                        if plain_text.contains(from.as_str()) {
                            *plain_text = plain_text.replace(from.as_str(), to.as_str());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let shape_count = new_def.shapes.len();
    doc.define_block(new_def);
    Ok(json!({
        "name": a.name,
        "clonedFrom": a.source,
        "shapeCount": shape_count,
    })
    .to_string())
}

/// Load a DWG file and register all its entities as one block definition.
/// Reads the file system, so it works only where there is one.
fn load_dwg_as_block(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        name: String,
        #[serde(default, rename = "insertPoint")]
        insert_point: Option<[f64; 2]>,
        #[serde(default = "default_layer", rename = "defaultLayer")]
        default_layer: String,
    }
    let a: Args = parse_args(args)?;
    let tmp_doc = load_dwg(&a.path).map_err(|e| format!("loadDwgAsBlock: {e}"))?;
    let shapes: Vec<(Shape, String, Option<Color>)> = tmp_doc
        .entities
        .into_iter()
        .map(|e| (e.shape, e.layer, e.color))
        .collect();
    let count = shapes.len();
    let ip = a.insert_point.unwrap_or([0.0, 0.0]);
    doc.define_block(BlockDef {
        attrs: Default::default(),
        shape_attrs: Vec::new(),
        name: a.name.clone(),
        shapes,
        insert_point: Point::new(ip[0], ip[1]),
        default_layer: a.default_layer,
    });
    Ok(json!({ "name": a.name, "shapeCount": count }).to_string())
}
