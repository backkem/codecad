//! wasm-bindgen exports: session management, Yrs sync, cad_call, renderer
//! lifecycle and binary export. Thin wrappers over the session registry.

use crate::egui_render::start_egui_renderer;
use crate::session::{DocumentSession, RendererKey, SESSIONS};
use crate::{repaint, reply, viewport};
use cadview_core::sync::is_empty_update;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use wasm_bindgen::prelude::*;

static NEXT_RENDERER_KEY: AtomicU64 = AtomicU64::new(0);

// ── Session management exports ────────────────────────────────────────

/// Open an empty session. `shared`: it syncs with a server, so other peers
/// may edit the same document, and the ids it gives out carry this page's
/// tag (see `cadview_core::ids`).
#[wasm_bindgen]
pub fn session_create(session_id: &str, shared: bool) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    if reg.sessions.contains_key(session_id) {
        return reply::error(format!("session '{session_id}' already exists"));
    }
    let mut session = if shared {
        DocumentSession::shared()
    } else {
        DocumentSession::new()
    };
    let client_id = session.sync.client_id();
    // The page's solid environment (the kernel module, once loaded).
    if let Some(env) = crate::kernel::page_env() {
        session.doc.solids = env;
    }
    reg.sessions.insert(session_id.to_string(), session);
    // Auto-set js_target if this is the first session
    if reg.js_target.is_none() {
        reg.js_target = Some(session_id.to_string());
    }
    json!({ "ok": true, "session": session_id, "client_id": client_id }).to_string()
}

#[wasm_bindgen]
pub fn session_destroy(session_id: &str) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    if reg.sessions.remove(session_id).is_none() {
        return reply::no_session(session_id);
    }
    // Clear js_target if it pointed at the destroyed session
    if reg.js_target.as_deref() == Some(session_id) {
        reg.js_target = None;
    }
    // Remove any renderers pointing at this session
    reg.renderers.retain(|key, sid| {
        let keep = sid != session_id;
        if !keep {
            repaint::unregister(key);
        }
        keep
    });
    json!({ "ok": true }).to_string()
}

#[wasm_bindgen]
pub fn session_use(session_id: &str) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    if !reg.sessions.contains_key(session_id) {
        return reply::no_session(session_id);
    }
    reg.js_target = Some(session_id.to_string());
    json!({ "ok": true, "session": session_id }).to_string()
}

/// The id of the session `cad_call` targets, as a JSON string, or `null`.
#[wasm_bindgen]
pub fn session_current() -> String {
    json!(SESSIONS.lock().unwrap().js_target).to_string()
}

#[wasm_bindgen]
pub fn session_list() -> String {
    let reg = SESSIONS.lock().unwrap();
    let items: Vec<serde_json::Value> = reg
        .sessions
        .iter()
        .map(|(id, s)| {
            json!({
                "id": id,
                "entity_count": s.doc.entities.len(),
                "part_count": s.doc.parts.len(),
                "baked": s.bake.is_some(),
                "js_target": reg.js_target.as_ref() == Some(id),
                "visible": reg.renderers.values().any(|sid| sid == id),
            })
        })
        .collect();
    json!(items).to_string()
}

/// Load DWG bytes into a session (replaces current document content).
/// Used for drag-and-drop file loading in the browser.
#[wasm_bindgen]
pub fn session_load_dwg(session_id: &str, data: &[u8]) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    let Some(session) = reg.sessions.get_mut(session_id) else {
        return reply::no_session(session_id);
    };
    if let Err(e) = session.load_dwg(data) {
        return reply::error(e);
    }
    let entities = session.doc.entities.len();
    repaint::wake_session(&reg, session_id);
    json!({ "ok": true, "entities": entities, "_session": session_id }).to_string()
}

// ── Yrs sync exports (per-session) ───────────────────────────────────

#[wasm_bindgen]
pub fn yrs_state_vector(session_id: &str) -> Vec<u8> {
    let reg = SESSIONS.lock().unwrap();
    reg.sessions
        .get(session_id)
        .map(|s| s.sync.state_vector())
        .unwrap_or_default()
}

#[wasm_bindgen]
pub fn yrs_apply_update(session_id: &str, update: &[u8]) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    let Some(session) = reg.sessions.get_mut(session_id) else {
        return reply::no_session(session_id);
    };
    let changed = match session.receive(update) {
        Ok(changed) => changed,
        Err(e) => return reply::error(e),
    };
    let entities = session.doc.entities.len();
    if changed {
        repaint::wake_session(&reg, session_id);
    }
    json!({ "ok": true, "entities": entities, "_session": session_id }).to_string()
}

/// What a peer with this state vector is missing. Empty when nothing is.
#[wasm_bindgen]
pub fn yrs_encode_update(session_id: &str, remote_sv: &[u8]) -> Vec<u8> {
    let reg = SESSIONS.lock().unwrap();
    reg.sessions
        .get(session_id)
        .and_then(|s| s.sync.encode_diff(remote_sv).ok())
        .filter(|update| !is_empty_update(update))
        .unwrap_or_default()
}

/// The session's edits since the last call, as one update to send. Empty
/// when there are none.
#[wasm_bindgen]
pub fn yrs_pending_update(session_id: &str) -> Vec<u8> {
    let mut reg = SESSIONS.lock().unwrap();
    reg.sessions
        .get_mut(session_id)
        .map(|s| s.take_unsent())
        .unwrap_or_default()
}

// ── cad_call (targets js_target session) ──────────────────────────────

#[wasm_bindgen]
pub fn cad_call(method: &str, args_json: &str) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    let Some(target) = reg.js_target.clone() else {
        return reply::error("no session selected (call session_use first)");
    };
    let Some(session) = reg.sessions.get_mut(&target) else {
        return reply::error(format!("session '{target}' was destroyed"));
    };

    let (result, redraw) = match viewport::run(session, method, args_json) {
        Some(shown) => (shown.map(|v| v.to_string()), method != "getView"),
        None => match session.call(method, args_json) {
            Ok((result, changed)) => (Ok(result), changed),
            Err(e) => (Err(e), false),
        },
    };
    if redraw {
        repaint::wake_session(&reg, &target);
    }
    reply::with_session(result.unwrap_or_else(reply::error), &target)
}

// ── Renderer lifecycle ────────────────────────────────────────────────

/// Register a new renderer of a session under a fresh key, or `None` when
/// there is no such session.
fn register_renderer(prefix: &str, session_id: &str) -> Option<RendererKey> {
    let mut reg = SESSIONS.lock().unwrap();
    if !reg.sessions.contains_key(session_id) {
        return None;
    }
    let n = NEXT_RENDERER_KEY.fetch_add(1, Ordering::Relaxed);
    let key = format!("{prefix}_{n}");
    reg.renderers.insert(key.clone(), session_id.to_string());
    Some(key)
}

/// Draw a session on `canvas`. `renderer_type`: "vello" (when this build
/// has it), anything else is the egui fallback.
#[wasm_bindgen]
pub fn start_renderer(
    canvas: web_sys::HtmlCanvasElement,
    session_id: &str,
    renderer_type: &str,
) -> String {
    let Some(key) = register_renderer("rv", session_id) else {
        return reply::no_session(session_id);
    };
    let renderer = if cfg!(feature = "vello-renderer") && renderer_type == "vello" {
        #[cfg(feature = "vello-renderer")]
        crate::vello_render::start(canvas, session_id, &key);
        "vello"
    } else {
        start_egui_renderer(canvas, session_id, &key);
        "egui"
    };
    json!({ "ok": true, "key": key, "session": session_id, "renderer": renderer }).to_string()
}

#[wasm_bindgen]
pub fn stop_renderer(renderer_key: &str) -> String {
    let stopped = SESSIONS.lock().unwrap().renderers.remove(renderer_key);
    if stopped.is_none() {
        return reply::error(format!("no renderer for key '{renderer_key}'"));
    }
    repaint::unregister(renderer_key);
    // A 3D view frees its GPU resources now.
    #[cfg(feature = "vello-renderer")]
    crate::view3d::release(renderer_key);
    // The CadViewApp/Vello will see it's no longer in the renderers map
    // and stop requesting repaints. The caller should remove the canvas element.
    json!({ "ok": true }).to_string()
}

// ── 3D view ──────────────────────────────────────────────────────────

/// Start a 3D view of a session's parts on `canvas` (WebGPU only; the egui
/// fallback has no 3D). `options_json`: `cad.render` options (view,
/// projection, colorBy, materials, environment, ...) plus `quality`
/// ("working" | "presentation") and `spp`. Stop it with `stop_renderer`.
#[cfg(feature = "vello-renderer")]
#[wasm_bindgen]
pub fn start_view3d(
    canvas: web_sys::HtmlCanvasElement,
    session_id: &str,
    options_json: &str,
) -> String {
    let options: serde_json::Value = match serde_json::from_str(options_json) {
        Ok(v) => v,
        Err(e) => return reply::error(format!("options: {e}")),
    };
    let Some(key) = register_renderer("r3", session_id) else {
        return reply::no_session(session_id);
    };
    crate::view3d::start(canvas, session_id, &key, options);
    json!({ "ok": true, "key": key, "session": session_id }).to_string()
}

/// Change a 3D view: `{quality, view, projection, fit, orbit: [dyaw,
/// dpitch], spp, traceScale, options, film, play, seek, loop}`.
#[cfg(feature = "vello-renderer")]
#[wasm_bindgen]
pub fn view3d_command(key: &str, command_json: &str) -> String {
    let c: serde_json::Value = match serde_json::from_str(command_json) {
        Ok(v) => v,
        Err(e) => return reply::error(format!("command: {e}")),
    };
    match crate::view3d::command(key, &c) {
        Ok(()) => json!({ "ok": true }).to_string(),
        Err(e) => reply::error(e),
    }
}

/// Frame counters, samples, timings and the camera of a 3D view.
#[cfg(feature = "vello-renderer")]
#[wasm_bindgen]
pub fn view3d_stats(key: &str) -> String {
    match crate::view3d::stats(key) {
        Ok(v) => v.to_string(),
        Err(e) => reply::error(e),
    }
}

/// Where a 3D view's film stands: `{playback: {duration, fps, frames, frame,
/// time, playing, loop} | null}`.
#[cfg(feature = "vello-renderer")]
#[wasm_bindgen]
pub fn view3d_playback(key: &str) -> String {
    match crate::view3d::playback(key) {
        Ok(v) => json!({ "playback": v }).to_string(),
        Err(e) => reply::error(e),
    }
}

/// Load a prebaked 3D scene (`cad.bake3d`'s file) into a session. With
/// `adopt`, the session's parts become the bake's (a viewer); without, the
/// bake only supplies geometry for the parts the session has (the app).
#[wasm_bindgen]
pub fn session_load_bake(session_id: &str, data: &[u8], adopt: bool) -> String {
    let mut reg = SESSIONS.lock().unwrap();
    let Some(session) = reg.sessions.get_mut(session_id) else {
        return reply::no_session(session_id);
    };
    let result = match session.load_bake(data, adopt) {
        Ok((solids, triangles)) => json!({
            "ok": true,
            "parts": session.doc.parts.len(),
            "solids": solids,
            "triangles": triangles,
            "_session": session_id,
        })
        .to_string(),
        Err(e) => return reply::error(e),
    };
    repaint::wake_session(&reg, session_id);
    result
}

/// GPU devices this page has created (the one-device-per-page check).
#[cfg(feature = "vello-renderer")]
#[wasm_bindgen]
pub fn gpu_devices_created() -> u32 {
    cadview_render::context::devices_created()
}

// ── Binary export (DWG / PDF bytes for browser download) ────────────

#[wasm_bindgen]
pub fn export_dwg_bytes(session_id: &str) -> Result<Vec<u8>, JsValue> {
    let reg = SESSIONS.lock().unwrap();
    let session = reg
        .sessions
        .get(session_id)
        .ok_or_else(|| JsValue::from_str(&format!("session '{}' not found", session_id)))?;
    cadview_core::export_dwg_bytes(&session.doc)
        .map_err(|e| JsValue::from_str(&format!("DWG export failed: {e}")))
}

#[wasm_bindgen]
pub fn export_pdf_bytes(session_id: &str, opts_json: &str) -> Result<Vec<u8>, JsValue> {
    let args: serde_json::Value =
        serde_json::from_str(opts_json).map_err(|e| JsValue::from_str(&format!("savePdf: {e}")))?;
    let opts =
        cadview_core::pdf::PdfOptions::from_args(&args).map_err(|e| JsValue::from_str(&e))?;
    let reg = SESSIONS.lock().unwrap();
    let session = match reg.sessions.get(session_id) {
        Some(s) => s,
        None => return Ok(Vec::new()),
    };
    Ok(cadview_core::export_pdf_bytes(&session.doc, &opts))
}
