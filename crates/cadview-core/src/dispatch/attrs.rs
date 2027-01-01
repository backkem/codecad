//! Free-form attributes on entities and block definitions.

use super::args::{entity_id_val, ok, parse_args, parse_target, R};
use super::Method;
use crate::document::Document;
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "setAttrs",
        args: "{target, attrs, replace?}",
        desc: "Merge attributes into entities (null removes a key); all or nothing",
        run: set_attrs,
    },
    Method {
        name: "removeAttrs",
        args: "{target, keys}",
        desc: "Remove attribute keys from entities",
        run: remove_attrs,
    },
    Method {
        name: "attrs",
        args: "{id}",
        desc: "One entity's attributes",
        run: get_attrs,
    },
    Method {
        name: "setBlockAttrs",
        args: "{name, attrs, replace?, shape?}",
        desc: "Attributes of a block definition, or of one of its shapes",
        run: set_block_attrs,
    },
    Method {
        name: "blockAttrs",
        args: "{name}",
        desc: "A block definition's attributes and its shapes' attributes",
        run: block_attrs,
    },
];

/// Apply one update to every target, all or nothing.
fn update_attrs(
    doc: &mut Document,
    target: &Value,
    updates: &crate::attrs::Updates,
    replace: bool,
) -> R {
    let ids = parse_target(doc, target)?;
    let mut next = Vec::with_capacity(ids.len());
    for id in &ids {
        let e = doc
            .entity(*id)
            .ok_or_else(|| format!("entity e_{} not found", id.0))?;
        let mut a = e.attrs.clone();
        crate::attrs::apply(&mut a, updates, replace).map_err(|m| format!("e_{}: {m}", id.0))?;
        next.push(a);
    }
    let mut updated = Vec::with_capacity(ids.len());
    for (id, a) in ids.iter().zip(next) {
        if let Some(e) = doc.entity_mut(*id) {
            e.attrs = a;
            updated.push(format!("e_{}", id.0));
        }
    }
    ok(json!({ "updated": updated }))
}

fn set_attrs(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        target: Value,
        attrs: Value,
        #[serde(default)]
        replace: bool,
    }
    let a: A = parse_args(args)?;
    let updates = crate::attrs::parse_updates(&a.attrs)?;
    update_attrs(doc, &a.target, &updates, a.replace)
}

fn remove_attrs(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        target: Value,
        keys: Vec<String>,
    }
    let a: A = parse_args(args)?;
    let updates: crate::attrs::Updates = a.keys.into_iter().map(|k| (k, None)).collect();
    update_attrs(doc, &a.target, &updates, false)
}

fn get_attrs(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        id: Value,
    }
    let a: A = parse_args(args)?;
    let id = entity_id_val(&a.id)?;
    let e = doc
        .entity(id)
        .ok_or_else(|| format!("entity e_{} not found", id.0))?;
    ok(crate::attrs::to_json(&e.attrs))
}

fn set_block_attrs(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        name: String,
        attrs: Value,
        #[serde(default)]
        replace: bool,
        /// Index of one shape of the definition; absent: the definition.
        #[serde(default)]
        shape: Option<usize>,
    }
    let a: A = parse_args(args)?;
    let updates = crate::attrs::parse_updates(&a.attrs)?;
    let def = doc
        .blocks
        .get_mut(&a.name)
        .ok_or_else(|| format!("block '{}' not defined", a.name))?;
    let target = match a.shape {
        None => &mut def.attrs,
        Some(i) => {
            if i >= def.shapes.len() {
                return Err(format!(
                    "block '{}' has {} shapes (no shape {i})",
                    a.name,
                    def.shapes.len()
                ));
            }
            if def.shape_attrs.len() <= i {
                def.shape_attrs.resize(i + 1, crate::attrs::Attrs::new());
            }
            &mut def.shape_attrs[i]
        }
    };
    crate::attrs::apply(target, &updates, a.replace)?;
    let out = crate::attrs::to_json(target);
    ok(out)
}

fn block_attrs(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize)]
    struct A {
        name: String,
    }
    let a: A = parse_args(args)?;
    let def = doc
        .blocks
        .get(&a.name)
        .ok_or_else(|| format!("block '{}' not defined", a.name))?;
    let shapes: Vec<Value> = (0..def.shapes.len())
        .map(|i| crate::attrs::to_json(def.shape_attrs(i)))
        .collect();
    ok(json!({ "attrs": crate::attrs::to_json(&def.attrs), "shapes": shapes }))
}
