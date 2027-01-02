//! A document's file operations: save, saveDwg, saveJson, savePdf, loadDwg,
//! loadJson, render and bake3d.
//!
//! One implementation for both callers, a script (`script.rs`) and the
//! browser's RPC (`rpc.rs`). They differ only in how a path is resolved, so
//! they pass that in, and do their own locking and broadcasting.

use cadview_core::attrs::AttrValue;
use cadview_core::{Document, DrawEntity, EntityId, EntityJson, Shape};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Any other call on a document: the core's `cad_call`, plus the methods
/// that import a trade's own symbol files, which the core does not know.
pub fn document_call(doc: &mut Document, method: &str, args: &str) -> Result<String, String> {
    cadview_elmt::call(doc, method, args)
        .unwrap_or_else(|| cadview_core::cad_call(doc, method, args))
}

/// Write `doc` to the file `args.path` names, in the format of `method`.
/// `source_dwg` is the DWG the document was opened from, if any.
pub fn save(
    doc: &Document,
    method: &str,
    args: &Value,
    source_dwg: Option<&str>,
    resolve: impl FnOnce(&str) -> PathBuf,
) -> Result<Value, String> {
    let to = |default: &str| resolve(args["path"].as_str().unwrap_or(default));
    match method {
        "save" => save_entities(doc, &to("cadview-output.json")),
        "saveDwg" => save_dwg(doc, args, source_dwg, &to("output.dwg")),
        "saveJson" => save_json(doc, &to("document.json")),
        "savePdf" => save_pdf(doc, args, &to("output.pdf")),
        _ => Err(format!("{method}: not a save method")),
    }
}

/// What a load gives back.
pub struct Loaded {
    pub reply: Value,
    /// The DWG the document now comes from; `None` when that did not
    /// change (`loadJson`: a JSON file holds edits of a drawing, it is not
    /// one to lay them over).
    pub source_dwg: Option<String>,
}

/// Replace `doc` with the file `args.path` names, in the format of `method`.
pub fn load(
    doc: &mut Document,
    method: &str,
    args: &Value,
    resolve: impl FnOnce(&str) -> Result<PathBuf, String>,
) -> Result<Loaded, String> {
    let given = args["path"].as_str().unwrap_or("");
    if given.is_empty() {
        return Err(format!("{method}: path required"));
    }
    let path = resolve(given)?;
    match method {
        "loadDwg" => {
            let new_doc = cadview_core::load_dwg(&path.to_string_lossy())
                .map_err(|e| format!("loadDwg: {e:#}"))?;
            let count = new_doc.entities.len();
            doc.replace_keeping_solids(new_doc);
            tracing::info!("Loaded DWG {}: {count} entities", path.display());
            Ok(Loaded {
                reply: json!({ "ok": true, "entities": count }),
                source_dwg: path
                    .canonicalize()
                    .ok()
                    .map(|p| p.to_string_lossy().to_string()),
            })
        }
        "loadJson" => {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("loadJson: read '{given}': {e}"))?;
            let new_doc = cadview_core::document_from_json(&text)?;
            let (count, parts) = (new_doc.entities.len(), new_doc.parts.len());
            doc.replace_keeping_solids(new_doc);
            Ok(Loaded {
                reply: json!({ "ok": true, "entities": count, "parts": parts }),
                source_dwg: None,
            })
        }
        _ => Err(format!("{method}: not a load method")),
    }
}

/// `cad.render`: the options in `args` (JSON) to a PNG under `base`.
pub fn render(doc: &mut Document, args: &str, base: &Path) -> Result<Value, String> {
    let args = crate::render::with_impostors(doc, args)?;
    crate::render::render_to_file(doc, &args, base)
}

/// `cad.bake3d`: the options in `args` (JSON) to a baked scene under `base`.
pub fn bake(doc: &mut Document, args: &str, base: &Path) -> Result<Value, String> {
    let args = crate::render::with_impostors(doc, args)?;
    crate::bake::bake_to_file(doc, &args, base)
}

/// `cad.renderVideo`: start the job that films `doc` into files under
/// `base`.
#[cfg(feature = "gpu")]
pub fn render_video(doc: &mut Document, args: &str, base: &Path) -> Result<Value, String> {
    crate::video::start(doc, args, base, crate::jobs::jobs())
}

#[cfg(not(feature = "gpu"))]
pub fn render_video(_doc: &mut Document, _args: &str, _base: &Path) -> Result<Value, String> {
    Err("renderVideo: this server was built without the gpu feature; films need it".into())
}

/// `path` as given when absolute, else under `base`.
pub fn under(base: &Path, path: &str) -> PathBuf {
    // `join` keeps an absolute `path` as it is.
    base.join(path)
}

/// The options of `method` (`render` or `bake3d`) as JSON, and the output
/// path they name.
pub fn output_args(method: &str, args: &str, default: &str) -> Result<(Value, String), String> {
    let args: Value = if args.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(args).map_err(|e| format!("{method}: {e}"))?
    };
    let out = match args.get("out") {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(other) => return Err(format!("{method}: out must be a path, got {other}")),
    };
    Ok((args, out))
}

/// Write what `method` made to `out` under `base`, creating its folder.
/// Returns the path written.
pub fn write_output(method: &str, out: &str, base: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let path = under(base, out);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("{method}: create {}: {e}", parent.display()))?;
        }
    }
    std::fs::write(&path, bytes).map_err(|e| format!("{method}: write {out}: {e}"))?;
    Ok(path)
}

// ── Formats ─────────────────────────────────────────────────────────

fn write(method: &str, path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{method}: write {}: {e}", path.display()))?;
    tracing::info!("{method}: {} bytes to {}", bytes.len(), path.display());
    Ok(())
}

/// The `entities()` view as JSON (one way).
fn save_entities(doc: &Document, path: &Path) -> Result<Value, String> {
    let entities: Vec<EntityJson> = doc.entities.iter().map(|e| e.to_json(doc)).collect();
    let text = serde_json::to_string_pretty(&entities).map_err(|e| format!("save: {e}"))?;
    write("save", path, text.as_bytes())?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "entities": entities.len(),
    }))
}

/// The lossless document file (attributes, blocks, ids, styles).
fn save_json(doc: &Document, path: &Path) -> Result<Value, String> {
    let text = cadview_core::document_to_json(doc)?;
    write("saveJson", path, text.as_bytes())?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "entities": doc.entities.len(),
        "bytes": text.len(),
        "parts": doc.parts.len(),
    }))
}

fn save_pdf(doc: &Document, args: &Value, path: &Path) -> Result<Value, String> {
    let opts = cadview_core::pdf::PdfOptions::from_args(args)?;
    let bytes = cadview_core::export_pdf_bytes(doc, &opts);
    write("savePdf", path, &bytes)?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "bytes": bytes.len(),
    }))
}

/// The whole document as a DWG, or with `overlay` (layer name prefixes) the
/// DWG it was opened from plus what is on those layers.
fn save_dwg(
    doc: &Document,
    args: &Value,
    source_dwg: Option<&str>,
    path: &Path,
) -> Result<Value, String> {
    let to = path.to_string_lossy();
    let prefixes = overlay_prefixes(args)?;
    let (entities, attrs) = match &prefixes {
        None => {
            cadview_core::save_dwg(doc, &to).map_err(|e| format!("saveDwg: {e:#}"))?;
            (dwg_entity_count(doc), cadview_core::dwg_attr_losses(doc))
        }
        Some(prefixes) => {
            let source = source_dwg
                .ok_or("saveDwg: overlay needs a document that was opened from a DWG file")?;
            check_overlay_target(path, source)?;
            let added = overlay_additions(doc, source, prefixes)?;
            let prefixes: Vec<&str> = prefixes.iter().map(String::as_str).collect();
            cadview_core::save_dwg_overlay(&added, source, &to, &prefixes)
                .map_err(|e| format!("saveDwg: {e:#}"))?;
            (
                dwg_entity_count(&added),
                cadview_core::dwg_attr_losses(&added),
            )
        }
    };
    tracing::info!("saveDwg: {entities} entities to {to} (overlay: {prefixes:?})");
    let mut reply = json!({
        "ok": true,
        "path": to,
        "entities": entities,
        // Which attributes the DWG keeps and which it cannot hold.
        "attrs": attrs,
        // DWG holds 2D only; parts are left out (saveJson keeps them).
        "parts": cadview_core::dispatch_3d::dwg_part_losses(doc),
    });
    if let Some(prefixes) = prefixes {
        reply["overlay"] = json!(prefixes);
        reply["source"] = json!(source_dwg);
    }
    Ok(reply)
}

// ── DWG overlay ─────────────────────────────────────────────────────

/// The `overlay` option: absent, or the layer name prefixes to add.
fn overlay_prefixes(args: &Value) -> Result<Option<Vec<String>>, String> {
    let given = match args.get("overlay") {
        None | Some(Value::Null) => return Ok(None),
        Some(v) => v,
    };
    // An empty prefix would match every layer and add the drawing twice.
    given
        .as_array()
        .filter(|list| !list.is_empty())
        .and_then(|list| {
            list.iter()
                .map(|p| p.as_str().filter(|p| !p.is_empty()).map(String::from))
                .collect::<Option<Vec<String>>>()
        })
        .map(Some)
        .ok_or_else(|| {
            format!(
                "saveDwg: overlay must be a list of layer name prefixes like [\"E_\"], got {given}"
            )
        })
}

/// An overlay is a new DWG next to its source. Written over the source, the
/// next overlay would find its own additions there and add them again.
fn check_overlay_target(path: &Path, source: &str) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dwg"))
    {
        return Err("saveDwg: overlay writes .dwg files only".into());
    }
    let same = match (path.canonicalize(), Path::new(source).canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if same {
        return Err(format!(
            "saveDwg: overlay cannot write over the DWG the document was opened from ({source})"
        ));
    }
    Ok(())
}

/// What an overlay adds to `source`: the entities of `doc` on layers with
/// one of `prefixes`, without those `source` already holds unchanged, and
/// the blocks they insert.
fn overlay_additions(
    doc: &Document,
    source: &str,
    prefixes: &[String],
) -> Result<Document, String> {
    let on_overlay = |e: &&DrawEntity| prefixes.iter().any(|p| e.layer.starts_with(p.as_str()));
    // Compared by content: an id says nothing about the file.
    let content = |e: &DrawEntity| {
        let mut e = e.clone();
        e.id = EntityId(0);
        cadview_core::document::entity_to_bytes(&e)
    };

    let base = cadview_core::load_dwg(source).map_err(|e| format!("saveDwg: {e:#}"))?;
    let mut in_source: HashMap<Vec<u8>, usize> = HashMap::new();
    for e in base.entities.iter().filter(on_overlay) {
        *in_source.entry(content(e)).or_default() += 1;
    }

    let mut added = Document::new();
    added.layers = doc.layers.clone();
    added.entities = doc
        .entities
        .iter()
        .filter(on_overlay)
        .filter(|e| match in_source.get_mut(&content(e)) {
            Some(left) if *left > 0 => {
                *left -= 1;
                false
            }
            _ => true,
        })
        .cloned()
        .collect();
    let inserted: HashSet<&str> = added
        .entities
        .iter()
        .filter_map(|e| match &e.shape {
            Shape::BlockInsert { block_name, .. } => Some(block_name.as_str()),
            _ => None,
        })
        .collect();
    added.blocks = doc
        .blocks
        .iter()
        .filter(|(name, _)| inserted.contains(name.as_str()))
        .map(|(name, block)| (name.clone(), block.clone()))
        .collect();
    Ok(added)
}

/// How many entities of `doc` a DWG save writes: a few shapes (an empty
/// curve) have no DWG form and are left out. Core reports those only among
/// the entities that carry attributes, so ask with every one carrying one.
fn dwg_entity_count(doc: &Document) -> u64 {
    let mut tagged = Document::new();
    tagged.entities = doc
        .entities
        .iter()
        .cloned()
        .map(|mut e| {
            e.attrs.insert("count".into(), AttrValue::Bool(true));
            e
        })
        .collect();
    cadview_core::dwg_attr_losses(&tagged)["kept"]
        .as_u64()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
