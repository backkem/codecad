//! Starting over, and undo.

use super::args::{ok, parse_args, R};
use super::Method;
use crate::document::Document;
use serde::Deserialize;
use serde_json::json;

pub(super) const METHODS: &[Method] = &[
    Method {
        name: "clear",
        args: "{all?}",
        desc: "Remove all entities and layers; all=true also clears blocks and resets linetypes",
        run: clear,
    },
    Method {
        name: "checkpoint",
        args: "{}",
        desc: "Save undo snapshot",
        run: checkpoint,
    },
    Method {
        name: "undo",
        args: "{}",
        desc: "Undo last checkpoint",
        run: undo,
    },
    Method {
        name: "redo",
        args: "{}",
        desc: "Redo last undo",
        run: redo,
    },
];

fn clear(doc: &mut Document, args: &str) -> R {
    #[derive(Deserialize, Default)]
    struct A {
        #[serde(default)]
        all: bool,
    }
    let a: A = if args.trim().is_empty() {
        A::default()
    } else {
        parse_args(args).unwrap_or_default()
    };
    doc.checkpoint();
    doc.entities.clear();
    doc.layers.clear();
    doc.parts.clear();
    doc.part_defs.clear();
    if a.all {
        doc.blocks.clear();
        doc.linetypes = crate::document::standard_linetypes();
    }
    ok(json!({ "ok": true, "all": a.all }))
}

fn checkpoint(doc: &mut Document, _args: &str) -> R {
    doc.checkpoint();
    Ok(json!({ "undoDepth": doc.undo_depth() }).to_string())
}

fn undo(doc: &mut Document, _args: &str) -> R {
    let ok = doc.undo();
    Ok(json!({ "ok": ok, "entities": doc.entities.len() }).to_string())
}

fn redo(doc: &mut Document, _args: &str) -> R {
    let ok = doc.redo();
    Ok(json!({ "ok": ok, "entities": doc.entities.len() }).to_string())
}
