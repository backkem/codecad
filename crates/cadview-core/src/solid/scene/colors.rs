//! The `colorBy` render option: each part's colour.

use std::collections::HashMap;

use serde_json::Value;

use crate::attrs::AttrValue;
use crate::document::Document;
use crate::scene3d::palette_color;
use crate::solid::Part;
use crate::types::EntityId;

use super::values::hex_color;

/// What gives a part its colour.
pub(super) enum ColorBy {
    Part,
    Def,
    Attr(String),
}

impl ColorBy {
    pub(super) fn from_options(o: &Value) -> Result<ColorBy, String> {
        match o.get("colorBy") {
            None | Some(Value::Null) => Ok(ColorBy::Part),
            Some(Value::String(s)) if s == "part" => Ok(ColorBy::Part),
            Some(Value::String(s)) if s == "def" => Ok(ColorBy::Def),
            Some(v) => match v.get("attr").and_then(Value::as_str) {
                Some(key) => Ok(ColorBy::Attr(key.to_string())),
                None => Err("colorBy is \"part\", \"def\" or {attr: \"key\"}".into()),
            },
        }
    }

    /// The colour of every part of the document.
    ///
    /// A part's colour follows its place among all of the document's parts,
    /// not among the selected ones, so a view of some parts shows each in
    /// the colour it has in a view of all of them. Groups (by definition or
    /// attribute value) are numbered in the same document order.
    pub(super) fn colors(&self, doc: &Document) -> HashMap<EntityId, [u8; 3]> {
        let mut groups: Vec<String> = Vec::new();
        doc.parts
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, self.color_of(p, i, &mut groups)))
            .collect()
    }

    /// The colour of part `p`, the document's `i`-th. `groups`: the group
    /// keys met so far.
    fn color_of(&self, p: &Part, i: usize, groups: &mut Vec<String>) -> [u8; 3] {
        let key = match self {
            ColorBy::Part => return palette_color(i),
            ColorBy::Def => p.def.0.to_string(),
            ColorBy::Attr(k) => match p.attrs.get(k) {
                None => return [200, 200, 200],
                Some(v) => {
                    if let AttrValue::Str(s) = v {
                        if let Some(c) = hex_color(s) {
                            return c;
                        }
                    }
                    format!("{v:?}")
                }
            },
        };
        let n = groups.iter().position(|g| *g == key).unwrap_or_else(|| {
            groups.push(key);
            groups.len() - 1
        });
        palette_color(n)
    }
}
