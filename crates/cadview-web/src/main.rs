//! cadview-web: browser shell. Session registry (`session`), wasm-bindgen
//! exports (`exports`), the Vello renderer (`vello_render`), the egui
//! fallback renderer (`egui_render`), the 3D view (`view3d`) and the link to
//! the kernel module (`kernel`). All CAD and drawing decisions live in
//! cadview-core; the Vello scene comes from cadview-render, the 3D frames
//! from cadview-render3d.

// A module the browser build alone uses is compiled for the page and, where
// it has no browser types, for the native tests.
#[cfg(any(test, all(target_arch = "wasm32", feature = "vello-renderer")))]
mod colours;
mod egui_render;
#[cfg(target_arch = "wasm32")]
mod exports;
#[cfg(target_arch = "wasm32")]
mod kernel;
#[cfg(target_arch = "wasm32")]
mod repaint;
#[cfg(any(test, target_arch = "wasm32"))]
mod reply;
mod session;
#[cfg(all(target_arch = "wasm32", feature = "vello-renderer"))]
mod vello_render;
#[cfg(all(target_arch = "wasm32", feature = "vello-renderer"))]
mod view3d;
#[cfg(any(test, target_arch = "wasm32"))]
mod viewport;

#[cfg(not(target_arch = "wasm32"))]
use eframe::egui;

// ── Entry points ──────────────────────────────────────────────────────

#[cfg(feature = "embed-dwg")]
const DWG_BYTES: &[u8] = include_bytes!(concat!(env!("CODECAD_SAMPLE_DWG")));

/// Open the session "default", holding the embedded drawing if the build
/// has one.
#[cfg(any(feature = "embed-dwg", not(target_arch = "wasm32")))]
fn open_default_session() {
    let session = session::DocumentSession::new();
    #[cfg(feature = "embed-dwg")]
    let session = {
        let mut session = session;
        session.doc =
            cadview_core::load_dwg_bytes(DWG_BYTES).expect("failed to parse embedded DWG");
        session.sync.populate_from_document(&session.doc);
        session
    };
    let mut reg = session::SESSIONS.lock().unwrap();
    reg.sessions.insert("default".to_string(), session);
    reg.js_target = Some("default".to_string());
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    use egui_render::CadViewApp;

    open_default_session();
    session::SESSIONS
        .lock()
        .unwrap()
        .renderers
        .insert("native".to_string(), "default".to_string());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_title("cadview"),
        ..Default::default()
    };

    eframe::run_native(
        "cadview",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(CadViewApp {
                session_id: "default".to_string(),
                renderer_key: "native".to_string(),
            }))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    // In WASM mode, don't start a renderer or create sessions automatically.
    // JS will call session_create() and start_renderer() as needed.
    // But if embed-dwg is on, create a default session for convenience.
    #[cfg(feature = "embed-dwg")]
    open_default_session();
}
