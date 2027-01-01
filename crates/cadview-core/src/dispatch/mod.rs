//! `cad_call`: one function between scripts and the [`Document`], a method
//! name plus JSON arguments in, JSON out.
//!
//! Every method is a row in a table of its topic's module: its name, its
//! arguments and a one-line description for `methods`, and the function
//! that runs it. [`cad_call`] finds a method only through these tables, so
//! a method that runs is a method that is listed.
//!
//! To add one: write the handler in the module of its topic and add its
//! row there. A new module also goes into `TABLES`.

mod annotate;
mod args;
mod attrs;
mod blocks;
mod edit;
mod entities;
mod fills;
mod geometry;
mod history;
mod layers;
mod query;
#[cfg(test)]
mod tests;

use crate::document::Document;
use std::collections::HashMap;
use std::sync::LazyLock;

pub(crate) use args::{parse_args, parse_entity_id};

/// One `cad_call` method.
pub(crate) struct Method {
    pub name: &'static str,
    /// The arguments object, as documentation: `{start, end, layer?}`.
    pub args: &'static str,
    pub desc: &'static str,
    /// Takes the arguments as JSON text, returns the result as JSON text.
    pub run: fn(&mut Document, &str) -> Result<String, String>,
}

/// Every method there is, in the order `methods` lists them.
static TABLES: &[&[Method]] = &[
    query::METHODS,
    entities::METHODS,
    layers::METHODS,
    annotate::METHODS,
    fills::METHODS,
    blocks::METHODS,
    edit::METHODS,
    geometry::METHODS,
    history::METHODS,
    METHODS,
    attrs::METHODS,
    crate::setquery::METHODS,
    crate::dispatch_3d::METHODS,
    crate::setquery3d::METHODS,
];

const METHODS: &[Method] = &[Method {
    name: "methods",
    args: "{}",
    desc: "List all available cad_call methods",
    run: methods,
}];

static BY_NAME: LazyLock<HashMap<&'static str, &'static Method>> = LazyLock::new(|| {
    let all = TABLES.iter().copied().flatten();
    all.map(|m| (m.name, m)).collect()
});

/// The ABI entry point. Routes method + JSON args to Document operations.
/// Returns JSON result string. All coordinates in the drawing's native
/// unit (mm for DWG files, arbitrary for new documents).
pub fn cad_call(doc: &mut Document, method: &str, args: &str) -> Result<String, String> {
    match BY_NAME.get(method) {
        Some(m) => (m.run)(doc, args),
        None => Err(format!("unknown method: {method}")),
    }
}

fn methods(_doc: &mut Document, _args: &str) -> Result<String, String> {
    let list: Vec<serde_json::Value> = TABLES
        .iter()
        .copied()
        .flatten()
        .map(|m| serde_json::json!({ "name": m.name, "args": m.args, "desc": m.desc }))
        .collect();
    serde_json::to_string(&list).map_err(|e| e.to_string())
}
