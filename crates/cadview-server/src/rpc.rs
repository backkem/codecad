//! The browser's RPC calls: one JSON request, one JSON reply.
//!
//! This side decides three things and leaves the rest to `doc_io.rs`,
//! `script.rs` and the core: paths are relative to the working directory,
//! what is locked while a call runs, and that changes reach every client.

use crate::doc_io;
use crate::jobs::jobs;
use crate::registry::{
    lock_document, with_document_blocking, with_held_document_blocking, DocumentRegistry,
    DocumentSlot,
};
use crate::reply;
use crate::script::ScriptSandbox;
use cadview_core::Document;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

type Registry = Arc<Mutex<DocumentRegistry>>;

/// Answer the request `{method, args?, doc_id?}`; `default_key` is the
/// document of a request that names none.
pub async fn handle(
    request: &Value,
    registry: &Registry,
    default_key: &str,
    sandbox: &ScriptSandbox,
) -> String {
    let method = request["method"].as_str().unwrap_or("");
    let key = request["doc_id"].as_str().unwrap_or(default_key);
    let empty = json!({});
    let args = request.get("args").unwrap_or(&empty);

    reply::text(match method {
        "save" | "saveDwg" | "saveJson" | "savePdf" => save(registry, key, method, args).await,
        "loadDwg" | "loadJson" => load(registry, key, method, args).await,
        "render" | "bake3d" | "renderVideo" => draw(registry, key, method, args).await,
        "jobs" | "job" | "cancelJob" => jobs().call(method, args),
        "runScript" | "exec" => run(registry, key, method, args, sandbox).await,
        // `cad.use` in the browser: the same library text as in the sandbox,
        // read where inline scripts read files (the working directory).
        "loadLibrary" => {
            let name = args["name"].as_str().unwrap_or("");
            Ok(crate::script::load_library(&working_dir(), name))
        }
        "beginBatch" => {
            with_slot(registry, key, |slot| {
                slot.sync_doc.begin_batch(&slot.document);
                Ok(json!({ "ok": true }))
            })
            .await
        }
        "endBatch" => {
            with_slot(registry, key, |slot| {
                let update = slot.sync_doc.end_batch(&slot.document);
                slot.broadcast(update);
                Ok(json!({ "ok": true }))
            })
            .await
        }
        _ => match mutate(registry, key, method, args).await {
            // The core's reply is JSON text already.
            Ok(text) => return text,
            Err(e) => Err(e),
        },
    })
}

fn working_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_default()
}

/// Run a short step on a loaded document, holding it.
async fn with_slot<R>(
    registry: &Registry,
    key: &str,
    f: impl FnOnce(&mut DocumentSlot) -> Result<R, String>,
) -> Result<R, String> {
    let _held = lock_document(registry, key).await;
    let mut reg = registry.lock().await;
    f(reg.get_mut(key).ok_or_else(|| not_loaded(key))?)
}

fn not_loaded(key: &str) -> String {
    format!("document '{key}' not loaded")
}

async fn save(registry: &Registry, key: &str, method: &str, args: &Value) -> Result<Value, String> {
    let _held = lock_document(registry, key).await;
    let source = match registry.lock().await.get(key) {
        Some(slot) => slot.source_dwg_path.clone(),
        None => return Err(not_loaded(key)),
    };
    let (method, args) = (method.to_string(), args.clone());
    with_held_document_blocking(registry, key, false, move |doc| {
        doc_io::save(doc, &method, &args, source.as_deref(), |p| p.into())
    })
    .await?
}

async fn load(registry: &Registry, key: &str, method: &str, args: &Value) -> Result<Value, String> {
    let (method, args) = (method.to_string(), args.clone());
    // Read and parse without holding anything, then swap the result in.
    let (new_doc, loaded) = tokio::task::spawn_blocking(move || {
        let mut doc = Document::new();
        doc_io::load(&mut doc, &method, &args, |p| Ok(p.into())).map(|loaded| (doc, loaded))
    })
    .await
    .map_err(|e| match e.try_into_panic() {
        Ok(panic) => reply::panic_message(panic),
        Err(e) => e.to_string(),
    })??;
    with_slot(registry, key, |slot| {
        slot.replace_document(new_doc).map_err(|e| e.to_string())?;
        if loaded.source_dwg.is_some() {
            slot.source_dwg_path = loaded.source_dwg;
        }
        Ok(loaded.reply)
    })
    .await
}

/// `render`, `bake3d` and the start of `renderVideo`: CPU- and GPU-heavy, so
/// on a blocking thread.
async fn draw(registry: &Registry, key: &str, method: &str, args: &Value) -> Result<Value, String> {
    let (args, base) = (args.to_string(), working_dir());
    let draw = match method {
        "bake3d" => doc_io::bake,
        "renderVideo" => doc_io::render_video,
        _ => doc_io::render,
    };
    with_document_blocking(registry, key, false, move |doc| draw(doc, &args, &base)).await?
}

async fn run(
    registry: &Registry,
    key: &str,
    method: &str,
    args: &Value,
    sandbox: &ScriptSandbox,
) -> Result<Value, String> {
    let output = if method == "exec" {
        let path = args["path"].as_str().unwrap_or("");
        crate::script::exec_file(sandbox, registry, key, path, None).await
    } else {
        let program = args["program"].as_str().unwrap_or("");
        crate::script::run_script(sandbox, registry, key, program, &working_dir(), None).await
    };
    Ok(output?.to_reply())
}

/// Any other method is a call on the document itself.
async fn mutate(
    registry: &Registry,
    key: &str,
    method: &str,
    args: &Value,
) -> Result<String, String> {
    with_slot(registry, key, |slot| {
        let (result, update) = slot.sync_doc.mutate(&mut slot.document, |doc| {
            doc_io::document_call(doc, method, &args.to_string())
        })?;
        slot.broadcast(update);
        Ok(result)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::tests::SANDBOX;
    use std::path::Path;

    /// A registry over `dir`, with the empty document "doc" loaded.
    fn registry(dir: &Path) -> Registry {
        let store = crate::store::FolderStore::new(dir.to_path_buf());
        let mut reg = DocumentRegistry::new(Box::new(store));
        reg.insert("doc".to_string(), Document::new(), None);
        Arc::new(Mutex::new(reg))
    }

    async fn call(registry: &Registry, key: &str, method: &str, args: Value) -> Value {
        let request = json!({ "method": method, "args": args, "doc_id": key });
        let text = handle(&request, registry, "", &SANDBOX).await;
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{method}: {e}: {text}"))
    }

    fn line_on(layer: &str, y: f64) -> Value {
        json!({ "start": [0, y], "end": [10, y], "layer": layer })
    }

    /// Write `plan.dwg` in `dir`: one line on WALLS, one on E_OLD.
    fn write_plan(dir: &Path) {
        let mut doc = Document::new();
        for (layer, y) in [("WALLS", 0.0), ("E_OLD", 1.0)] {
            let args = line_on(layer, y).to_string();
            cadview_core::cad_call(&mut doc, "addLine", &args).unwrap();
        }
        cadview_core::save_dwg(&doc, &dir.join("plan.dwg").to_string_lossy()).unwrap();
    }

    fn layers_in(path: &Path) -> Vec<String> {
        let doc = cadview_core::load_dwg(&path.to_string_lossy()).unwrap();
        let mut layers: Vec<String> = doc.entities.iter().map(|e| e.layer.clone()).collect();
        layers.sort();
        layers
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replies_are_json_whatever_is_in_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        call(&registry, "doc", "addLine", line_on("0", 0.0)).await;
        // Legal in a file name on Unix; elsewhere the write fails and the
        // error must be as readable.
        let odd = |name: &str| dir.path().join(format!("a\"b\\{name}"));
        for (method, name) in [
            ("save", "s.json"),
            ("saveDwg", "s.dwg"),
            ("saveJson", "d.json"),
            ("savePdf", "s.pdf"),
        ] {
            let path = odd(name).to_string_lossy().to_string();
            let v = call(&registry, "doc", method, json!({ "path": path })).await;
            if cfg!(unix) {
                assert_eq!(v["path"], path.as_str(), "{method}: {v}");
            } else {
                assert!(v["error"].is_string(), "{method}: {v}");
            }
            // And a path that cannot be written.
            let gone = dir.path().join("no").join("a\"b\\c").join(name);
            let v = call(&registry, "doc", method, json!({ "path": gone })).await;
            assert!(v["error"].is_string(), "{method}: {v}");
        }
        for method in ["loadDwg", "loadJson", "exec"] {
            let v = call(&registry, "doc", method, json!({ "path": odd("none") })).await;
            assert!(v["error"].is_string(), "{method}: {v}");
        }
        for method in ["save", "loadJson", "addLine", "beginBatch", "render"] {
            let args = json!({ "path": odd("d.json"), "start": [0, 0], "end": [1, 0] });
            let v = call(&registry, "no \"such\\doc", method, args).await;
            assert!(v["error"].is_string(), "{method}: {v}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn save_dwg_keeps_every_edit_of_an_opened_drawing() {
        let dir = tempfile::tempdir().unwrap();
        write_plan(dir.path());
        let registry = registry(dir.path());
        registry.lock().await.get_or_load("plan.dwg").unwrap();

        let gone = json!({ "target": { "layer": "WALLS" } });
        let v = call(&registry, "plan.dwg", "remove", gone).await;
        assert!(v.get("error").is_none(), "{v}");
        call(&registry, "plan.dwg", "addLine", line_on("FURNITURE", 2.0)).await;
        call(&registry, "plan.dwg", "addLine", line_on("E_NEW", 3.0)).await;

        let whole = dir.path().join("whole.dwg");
        let v = call(&registry, "plan.dwg", "saveDwg", json!({ "path": whole })).await;
        assert_eq!(v["entities"], 3, "{v}");
        assert_eq!(layers_in(&whole), ["E_NEW", "E_OLD", "FURNITURE"]);

        let over = dir.path().join("over.dwg");
        let args = json!({ "path": over, "overlay": ["E_"] });
        let v = call(&registry, "plan.dwg", "saveDwg", args).await;
        assert_eq!(v["entities"], 1, "{v}");
        assert_eq!(layers_in(&over), ["E_NEW", "E_OLD", "WALLS"]);

        // A new drawing has nothing to lay over.
        let args = json!({ "path": over, "overlay": ["E_"] });
        let v = call(&registry, "doc", "saveDwg", args).await;
        assert!(
            v["error"].as_str().unwrap().contains("opened from a DWG"),
            "{v}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_load_replaces_the_document_and_reaches_the_clients() {
        let dir = tempfile::tempdir().unwrap();
        write_plan(dir.path());
        let registry = registry(dir.path());
        let mut updates = registry
            .lock()
            .await
            .get("doc")
            .unwrap()
            .update_tx
            .subscribe();
        let plan = dir.path().join("plan.dwg");
        let v = call(&registry, "doc", "loadDwg", json!({ "path": plan })).await;
        assert_eq!(v, json!({ "ok": true, "entities": 2 }));
        let client = cadview_core::sync::SyncDoc::new(99);
        client.apply_update(&updates.try_recv().unwrap()).unwrap();
        assert_eq!(client.to_document().entities.len(), 2);

        // The document now comes from that DWG.
        call(&registry, "doc", "addLine", line_on("E_NEW", 3.0)).await;
        let over = dir.path().join("over.dwg");
        let args = json!({ "path": over, "overlay": ["E_"] });
        let v = call(&registry, "doc", "saveDwg", args).await;
        assert_eq!(v["entities"], 1, "{v}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn symbols_load_as_blocks_and_reach_the_clients() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let mut updates = registry
            .lock()
            .await
            .get("doc")
            .unwrap()
            .update_tx
            .subscribe();
        let lamp = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../vendor/qelectrotech-elements/lampe.elmt"
        );
        let args = json!({ "path": lamp, "name": "LAMP" });
        let v = call(&registry, "doc", "loadElmt", args).await;
        assert_eq!(v["name"], "LAMP", "{v}");
        let client = cadview_core::sync::SyncDoc::new(99);
        client.apply_update(&updates.try_recv().unwrap()).unwrap();
        assert!(client.to_document().blocks.contains_key("LAMP"));
    }
}
