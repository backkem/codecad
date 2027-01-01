//! Reading the drawing: the summary, entities by selector, block children.

use super::args::{parse_args, parse_entity_id, R};
use super::Method;
use crate::document::{Document, EntityJson};
use crate::types::Shape;
use serde::Deserialize;
use std::collections::HashMap;

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "describe",
        args: "{}",
        desc: "Scene summary: bounds, entity counts, layers",
        run: describe,
    },
    Method {
        name: "entities",
        args: "{expand?, layer?, type?, attrs?, has?, ids?, bounds?}",
        desc: "Entities matching a selector (all without one). expand=true adds block children, matched one by one",
        run: entities,
    },
    Method {
        name: "entity",
        args: "{id}",
        desc: "Get one entity by ID",
        run: entity,
    },
    Method {
        name: "children",
        args: "{id}",
        desc: "Expanded child shapes of a block insert",
        run: children,
    },
];

fn describe(doc: &mut Document, _args: &str) -> R {
    let bounds = doc.bounds();
    let (min, max) = bounds.map_or(([0.0, 0.0], [0.0, 0.0]), |(x0, y0, x1, y1)| {
        ([x0, y0], [x1, y1])
    });
    let mut counts: HashMap<&str, usize> = HashMap::new();
    // Attribute keys in use, with how many entities carry each.
    let mut attr_keys: std::collections::BTreeMap<&str, usize> = Default::default();
    for e in &doc.entities {
        *counts
            .entry(crate::select::shape_type(&e.shape))
            .or_default() += 1;
        for k in e.attrs.keys() {
            *attr_keys.entry(k.as_str()).or_default() += 1;
        }
    }
    let mut result = serde_json::json!({
        "bounds": { "min": min, "max": max },
        "entities": doc.entities.len(),
        "layers": doc.layers.iter().map(|l| &l.name).collect::<Vec<_>>(),
        "linetypes": doc.linetypes.len(),
        "counts": counts,
        "attrs": attr_keys,
    });
    // Solid parts: counts, attribute keys, the kernel (if any).
    if let (Some(m), serde_json::Value::Object(p)) = (
        result.as_object_mut(),
        crate::dispatch_3d::describe_parts(doc),
    ) {
        m.extend(p);
    }
    Ok(result.to_string())
}

fn entities(doc: &mut Document, args: &str) -> R {
    // The whole argument object is a selection (see `select.rs`):
    // {expand?, layer?, type?, attrs?, has?, ids?, bounds?}.
    let v: serde_json::Value = if args.trim().is_empty() {
        serde_json::Value::Null
    } else {
        parse_args(args)?
    };
    let sel = crate::select::Selector::parse(&v)?;
    let mut result: Vec<EntityJson> = Vec::new();
    for ent in &doc.entities {
        if sel.expand {
            // Children of block inserts, each matched on its own
            // layer and attributes, whatever the insert's layer.
            for (i, child) in crate::select::insert_children(doc, ent) {
                if sel.matches(
                    child.id,
                    &child.layer,
                    crate::select::shape_type(&child.shape),
                    &child.attrs,
                    || child.shape.bbox(),
                ) {
                    let mut j = child.to_json(doc);
                    j.child = Some(i);
                    result.push(j);
                }
            }
        }
        if sel.matches(
            ent.id,
            &ent.layer,
            crate::select::shape_type(&ent.shape),
            &ent.attrs,
            || crate::select::entity_bbox(doc, ent),
        ) {
            result.push(ent.to_json(doc));
        }
    }
    serde_json::to_string(&result).map_err(|e| e.to_string())
}

fn entity(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        id: String,
    }
    let args: Args = parse_args(args)?;
    let id = parse_entity_id(&args.id)?;
    match doc.entity(id) {
        Some(e) => serde_json::to_string(&e.to_json(doc)).map_err(|e| e.to_string()),
        None => Err(format!("entity {} not found", args.id)),
    }
}

fn children(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct Args {
        id: String,
    }
    let args: Args = parse_args(args)?;
    let id = parse_entity_id(&args.id)?;
    let ent = doc
        .entity(id)
        .ok_or(format!("entity {} not found", args.id))?;
    if let Shape::BlockInsert { block_name, .. } = &ent.shape {
        if !doc.blocks.contains_key(block_name) {
            return Err(format!("block '{}' not defined", block_name));
        }
        let result: Vec<EntityJson> = crate::select::insert_children(doc, ent)
            .into_iter()
            .map(|(i, child)| {
                let mut j = child.to_json(doc);
                j.child = Some(i);
                j
            })
            .collect();
        serde_json::to_string(&result).map_err(|e| e.to_string())
    } else {
        Ok("[]".to_string())
    }
}
