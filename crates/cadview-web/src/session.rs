//! Session registry: per-document state (document, sync, camera, render
//! caches, hidden layers) and the global registry the exports operate on.

use crate::egui_render::RenderCache;
use cadview_core::render::{Camera, CameraCmd};
use cadview_core::sync::SyncDoc;
use cadview_core::Document;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub(crate) type SessionId = String;
pub(crate) type RendererKey = String;
// CanvasId removed: renderers now receive HtmlCanvasElement directly.

/// Per-document session. Bundles all state for one open drawing.
#[allow(dead_code)]
pub(crate) struct DocumentSession {
    pub(crate) doc: Document,
    pub(crate) sync: SyncDoc,
    pub(crate) sync_sv_before: Option<Vec<u8>>,
    pub(crate) hidden_layers: Vec<String>,
    pub(crate) camera_cmd: Option<CameraCmd>,
    pub(crate) camera: Camera,
    pub(crate) screen_size: (f32, f32),
    pub(crate) initialized: bool,
    pub(crate) last_entity_count: usize,
    pub(crate) cache: RenderCache,
    /// Bumped whenever `doc` may have changed in place (a mutation, a sync
    /// update, a newly loaded file). Renderers compare it with the value
    /// they last saw and drop their cached paths when it moved.
    pub(crate) doc_rev: u64,
    /// Set by client-side commands (setLayerVisible, etc.) to signal
    /// renderers that a repaint is needed even without entity changes.
    pub(crate) render_dirty: bool,
    /// A prebaked 3D scene: the geometry the 3D view shows while the page
    /// has no kernel (see `cadview_core::solid::baked`).
    pub(crate) bake: Option<SessionBake>,
    /// The 3D view's colour look, kept here so it outlives the view: a view
    /// that is started again (2D and back, another tab and back) shows the
    /// same look.
    pub(crate) colours: View3dColours,
}

/// The render options that make the 3D view's colour look.
#[allow(dead_code)]
pub(crate) const COLOUR_KEYS: [&str; 3] = ["materials", "environment", "ground"];

/// The colour look of a session's 3D view: the last `materials`,
/// `environment` and `ground` options sent to it, and whether they show
/// (colour) or not (plain grey).
#[derive(Default)]
#[allow(dead_code)]
pub(crate) struct View3dColours {
    /// The last value sent for each of [`COLOUR_KEYS`] (null clears one).
    options: serde_json::Map<String, serde_json::Value>,
    /// `None`: never chosen, the options apply as sent (and a bake's own
    /// as baked). `Some(false)`: plain grey, over a bake's own too.
    on: Option<bool>,
    /// Bumped on every change, so views rebuild their scene.
    pub(crate) rev: u64,
}

#[allow(dead_code)]
impl View3dColours {
    /// Move the colour keys out of `options` (a view's start options or a
    /// command's) into this memory. Sending a colour option shows colour.
    pub(crate) fn take_from(&mut self, options: &mut serde_json::Value) {
        let Some(o) = options.as_object_mut() else {
            return;
        };
        let mut changed = false;
        for k in COLOUR_KEYS {
            match o.remove(k) {
                None => {}
                Some(serde_json::Value::Null) => {
                    changed |= self.options.remove(k).is_some();
                }
                Some(v) => {
                    self.options.insert(k.to_string(), v);
                    self.on = Some(true);
                    changed = true;
                }
            }
        }
        if changed {
            self.rev += 1;
        }
    }

    /// Choose colour (true) or plain grey (false).
    pub(crate) fn set_on(&mut self, on: bool) {
        if self.on != Some(on) {
            self.on = Some(on);
            self.rev += 1;
        }
    }

    /// Lay the look over the options a scene is built from (a bake's
    /// options merged with the view's).
    pub(crate) fn apply(&self, opts: &mut serde_json::Value) {
        let Some(o) = opts.as_object_mut() else {
            return;
        };
        if self.on == Some(false) {
            for k in COLOUR_KEYS {
                o.insert(k.to_string(), serde_json::Value::Null);
            }
        } else {
            for (k, v) in &self.options {
                o.insert(k.clone(), v.clone());
            }
        }
    }

    /// (colour shows, there is colour to show) over a bake's `base`
    /// options.
    pub(crate) fn state(&self, base: &serde_json::Value) -> (bool, bool) {
        let in_base = COLOUR_KEYS.iter().any(|k| {
            !matches!(
                base.get(*k),
                None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false))
            )
        });
        let available = !self.options.is_empty() || in_base;
        (available && self.on != Some(false), available)
    }
}

/// A loaded bake and the solid environment over it (its own cache). Read
/// by the wasm exports and the 3D view only.
#[allow(dead_code)]
pub(crate) struct SessionBake {
    pub(crate) baked: cadview_core::solid::baked::Baked,
    pub(crate) env: cadview_core::solid::SolidEnv,
    /// Bumped on every load, so views rebuild their scene.
    pub(crate) rev: u64,
}

impl DocumentSession {
    pub(crate) fn new(client_id: u64) -> Self {
        Self {
            doc: Document::new(),
            sync: SyncDoc::new(client_id),
            sync_sv_before: None,
            hidden_layers: Vec::new(),
            camera_cmd: None,
            camera: Camera::new(),
            screen_size: (1280.0, 800.0),
            initialized: false,
            last_entity_count: 0,
            render_dirty: false,
            doc_rev: 0,
            cache: RenderCache::new(),
            bake: None,
            colours: View3dColours::default(),
        }
    }

    /// Load a prebaked 3D scene. With `adopt`, the document takes the
    /// bake's parts and definitions (a viewer showing a file); without, the
    /// bake only supplies geometry for the parts the document already has
    /// (the app, whose parts arrive by sync).
    #[allow(dead_code)]
    pub(crate) fn load_bake(
        &mut self,
        bytes: &[u8],
        adopt: bool,
    ) -> Result<(usize, usize), String> {
        let mut baked = cadview_core::solid::baked::Baked::from_bytes(bytes)?;
        let (solids, triangles) = baked.solids();
        if adopt {
            self.doc.part_defs = baked.defs.clone();
            self.doc.parts = baked.parts.clone();
            self.doc_rev += 1;
        }
        let (env, rev) = match &self.bake {
            Some(old) => {
                // New geometry for the same document (the app after a
                // re-run): keep the look the view showed, and the meshes
                // (and what the GPU prepared for them) of unchanged solids.
                if !adopt {
                    baked.keep_look_of(&old.baked);
                }
                (baked.env_reusing(&old.baked, &old.env), old.rev + 1)
            }
            None => (baked.env(), 1),
        };
        self.bake = Some(SessionBake { env, baked, rev });
        self.render_dirty = true;
        Ok((solids, triangles))
    }
}

/// Callback to schedule a render frame for a specific canvas.
/// SAFETY: WASM is single-threaded, so Send is always safe.
#[allow(dead_code)]
pub(crate) struct RepaintFn(pub(crate) Box<dyn Fn() + 'static>);
unsafe impl Send for RepaintFn {}
#[allow(dead_code)]
impl RepaintFn {
    pub(crate) fn call(&self) {
        (self.0)();
    }
}

/// Global session registry. Single static, replaces all per-document statics.
pub(crate) struct SessionRegistry {
    pub(crate) sessions: HashMap<SessionId, DocumentSession>,
    /// Which session `cad_call` targets (set by `session_use`).
    pub(crate) js_target: Option<SessionId>,
    /// Map of renderer_key -> session_id for active renderers.
    pub(crate) renderers: HashMap<RendererKey, SessionId>,
    /// Repaint callbacks per renderer_key. Renderers register on start.
    #[allow(dead_code)]
    pub(crate) repaint_fns: HashMap<RendererKey, RepaintFn>,
    /// Monotonic counter for Yrs client IDs (each session needs a unique one).
    pub(crate) next_client_id: u64,
}

impl SessionRegistry {
    pub(crate) fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            js_target: None,
            renderers: HashMap::new(),
            repaint_fns: HashMap::new(),
            next_client_id: 100, // start at 100 to avoid conflict with server (1)
        }
    }
}

pub(crate) static SESSIONS: LazyLock<Mutex<SessionRegistry>> =
    LazyLock::new(|| Mutex::new(SessionRegistry::new()));

// ── Tests (native target) ─────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh registry for each test (don't touch the global static).
    fn fresh_registry() -> SessionRegistry {
        SessionRegistry::new()
    }

    // Helper: create a session in a registry, returns the client_id assigned.
    fn create_session(reg: &mut SessionRegistry, id: &str) -> u64 {
        let client_id = reg.next_client_id;
        reg.next_client_id += 1;
        reg.sessions
            .insert(id.to_string(), DocumentSession::new(client_id));
        if reg.js_target.is_none() {
            reg.js_target = Some(id.to_string());
        }
        client_id
    }

    #[test]
    fn create_and_list_sessions() {
        let mut reg = fresh_registry();
        assert!(reg.sessions.is_empty());

        create_session(&mut reg, "doc-a");
        create_session(&mut reg, "doc-b");

        assert_eq!(reg.sessions.len(), 2);
        assert!(reg.sessions.contains_key("doc-a"));
        assert!(reg.sessions.contains_key("doc-b"));
    }

    #[test]
    fn first_session_becomes_js_target() {
        let mut reg = fresh_registry();
        assert!(reg.js_target.is_none());

        create_session(&mut reg, "first");
        assert_eq!(reg.js_target.as_deref(), Some("first"));

        // Second session doesn't change the target
        create_session(&mut reg, "second");
        assert_eq!(reg.js_target.as_deref(), Some("first"));
    }

    #[test]
    fn destroy_clears_js_target() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "x");
        assert_eq!(reg.js_target.as_deref(), Some("x"));

        reg.sessions.remove("x");
        // Simulate session_destroy: clear js_target if it was the destroyed one
        if reg.js_target.as_deref() == Some("x") {
            reg.js_target = None;
        }
        assert!(reg.js_target.is_none());
    }

    #[test]
    fn destroy_cleans_up_renderers() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        reg.renderers.insert("canvas1".to_string(), "a".to_string());
        reg.renderers.insert("canvas2".to_string(), "a".to_string());

        reg.sessions.remove("a");
        reg.renderers.retain(|_, sid| sid != "a");

        assert!(reg.renderers.is_empty());
    }

    #[test]
    fn session_use_switches_target() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        create_session(&mut reg, "b");
        assert_eq!(reg.js_target.as_deref(), Some("a"));

        reg.js_target = Some("b".to_string());
        assert_eq!(reg.js_target.as_deref(), Some("b"));
    }

    #[test]
    fn unique_client_ids() {
        let mut reg = fresh_registry();
        let id1 = create_session(&mut reg, "s1");
        let id2 = create_session(&mut reg, "s2");
        let id3 = create_session(&mut reg, "s3");
        assert_ne!(id1, id2);
        assert_ne!(id2, id3);
    }

    #[test]
    fn sessions_are_isolated() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        create_session(&mut reg, "b");

        // Add entity to session "a"
        let sa = reg.sessions.get_mut("a").unwrap();
        cadview_core::cad_call(&mut sa.doc, "addLine", r#"{"start":[0,0],"end":[10,0]}"#).unwrap();
        assert_eq!(sa.doc.entities.len(), 1);

        // Session "b" should still be empty
        let sb = reg.sessions.get("b").unwrap();
        assert_eq!(sb.doc.entities.len(), 0);
    }

    #[test]
    fn cad_call_targets_js_target() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        create_session(&mut reg, "b");

        // js_target is "a" (first created)
        let target = reg.js_target.as_ref().unwrap().clone();
        assert_eq!(target, "a");

        let s = reg.sessions.get_mut(&target).unwrap();
        cadview_core::cad_call(&mut s.doc, "addCircle", r#"{"center":[5,5],"radius":3}"#).unwrap();

        assert_eq!(reg.sessions["a"].doc.entities.len(), 1);
        assert_eq!(reg.sessions["b"].doc.entities.len(), 0);

        // Switch target to "b" and add there
        reg.js_target = Some("b".to_string());
        let target = reg.js_target.as_ref().unwrap().clone();
        let s = reg.sessions.get_mut(&target).unwrap();
        cadview_core::cad_call(&mut s.doc, "addLine", r#"{"start":[0,0],"end":[1,1]}"#).unwrap();

        assert_eq!(reg.sessions["a"].doc.entities.len(), 1);
        assert_eq!(reg.sessions["b"].doc.entities.len(), 1);
    }

    #[test]
    fn renderer_registration() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "doc1");
        create_session(&mut reg, "doc2");

        reg.renderers
            .insert("canvas-left".to_string(), "doc1".to_string());
        reg.renderers
            .insert("canvas-right".to_string(), "doc2".to_string());

        assert_eq!(reg.renderers.len(), 2);
        assert_eq!(reg.renderers["canvas-left"], "doc1");
        assert_eq!(reg.renderers["canvas-right"], "doc2");

        // Stop one renderer
        reg.renderers.remove("canvas-left");
        assert_eq!(reg.renderers.len(), 1);
    }

    #[test]
    fn sync_doc_per_session() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        create_session(&mut reg, "b");

        // Mutate session "a" via sync
        let sa = reg.sessions.get_mut("a").unwrap();
        let (_, update) = sa
            .sync
            .apply_mutation(&mut sa.doc, "addLine", r#"{"start":[0,0],"end":[50,0]}"#)
            .unwrap();
        assert!(!update.is_empty());
        assert_eq!(sa.doc.entities.len(), 1);

        // Session "b"'s sync should be independent
        let sb = reg.sessions.get("b").unwrap();
        let sv = sb.sync.state_vector();
        assert!(!sv.is_empty());
        assert_eq!(sb.doc.entities.len(), 0);
    }

    #[test]
    fn camera_per_session() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        create_session(&mut reg, "b");

        reg.sessions.get_mut("a").unwrap().camera =
            Camera::fit((0.0, 0.0, 100.0, 100.0), 800.0, 600.0);
        reg.sessions.get_mut("b").unwrap().camera =
            Camera::fit((0.0, 0.0, 1000.0, 1000.0), 800.0, 600.0);

        let zoom_a = reg.sessions["a"].camera.zoom;
        let zoom_b = reg.sessions["b"].camera.zoom;
        // Zoom should differ: "a" is 10x smaller world extent -> 10x more zoom
        assert!(
            zoom_a > zoom_b * 5.0,
            "zoom_a={zoom_a} should be much larger than zoom_b={zoom_b}"
        );
    }

    #[test]
    fn hidden_layers_per_session() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        create_session(&mut reg, "b");

        reg.sessions
            .get_mut("a")
            .unwrap()
            .hidden_layers
            .push("WALLS".to_string());

        assert_eq!(reg.sessions["a"].hidden_layers, vec!["WALLS"]);
        assert!(reg.sessions["b"].hidden_layers.is_empty());
    }

    #[test]
    fn a_damaged_bake_is_refused_and_changes_nothing() {
        let mut reg = fresh_registry();
        create_session(&mut reg, "a");
        let s = reg.sessions.get_mut("a").unwrap();
        let rev = s.doc_rev;
        let e = s.load_bake(b"not a bake", true).unwrap_err();
        assert!(e.contains("prebaked"), "{e}");
        let mut bad_version = b"CCB3".to_vec();
        bad_version.extend_from_slice(&99u32.to_le_bytes());
        assert!(s.load_bake(&bad_version, true).unwrap_err().contains("99"));
        assert!(s.bake.is_none());
        assert_eq!(s.doc_rev, rev);
    }

    // ── 3D view colour look ──

    use serde_json::{json, Value};

    #[test]
    fn colour_options_are_remembered_and_taken_out() {
        let mut c = View3dColours::default();
        let mut sent = json!({"materials": {"attr": "m"}, "ground": true, "exposure": 1});
        c.take_from(&mut sent);
        // Only the colour keys move; the rest stays with the view.
        assert_eq!(sent, json!({"exposure": 1}));
        assert_eq!(c.state(&json!({})), (true, true));

        // A view started again (fresh options) gets them back.
        let mut opts = json!({"view": "iso"});
        c.apply(&mut opts);
        assert_eq!(
            opts,
            json!({"view": "iso", "materials": {"attr": "m"}, "ground": true})
        );
    }

    #[test]
    fn grey_hides_and_colour_restores() {
        let mut c = View3dColours::default();
        c.take_from(&mut json!({"environment": "studio"}));
        let rev = c.rev;
        c.set_on(false);
        assert!(c.rev > rev);
        assert_eq!(c.state(&json!({})), (false, true));
        // Grey nulls every colour key, over a bake's own too.
        let mut opts = json!({"materials": {"attr": "baked"}});
        c.apply(&mut opts);
        assert_eq!(
            opts,
            json!({"materials": null, "environment": null, "ground": null})
        );

        c.set_on(true);
        let mut opts = json!({});
        c.apply(&mut opts);
        assert_eq!(opts, json!({"environment": "studio"}));
        // The same choice twice changes nothing.
        let rev = c.rev;
        c.set_on(true);
        assert_eq!(c.rev, rev);
    }

    #[test]
    fn sending_colour_shows_it_and_null_forgets_it() {
        let mut c = View3dColours::default();
        c.take_from(&mut json!({"ground": true}));
        c.set_on(false);
        c.take_from(&mut json!({"materials": {"attr": "m"}}));
        assert_eq!(c.state(&Value::Null), (true, true));
        c.take_from(&mut json!({"materials": null, "ground": null}));
        assert_eq!(c.state(&Value::Null), (false, false));
    }

    #[test]
    fn untouched_look_leaves_options_alone() {
        let c = View3dColours::default();
        let mut opts = json!({"materials": {"attr": "baked"}});
        c.apply(&mut opts);
        assert_eq!(opts, json!({"materials": {"attr": "baked"}}));
        // A bake's own colour counts as colour to show; ground false does not.
        assert_eq!(
            c.state(&json!({"materials": {"attr": "baked"}})),
            (true, true)
        );
        assert_eq!(c.state(&json!({"ground": false})), (false, false));
    }
}
