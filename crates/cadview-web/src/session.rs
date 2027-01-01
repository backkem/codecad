//! Session registry: per-document state (document, sync, camera, render
//! caches, hidden layers) and the global registry the exports operate on.

#[cfg(all(target_arch = "wasm32", feature = "vello-renderer"))]
use crate::colours::View3dColours;
use crate::egui_render::RenderCache;
#[cfg(any(test, target_arch = "wasm32"))]
use cadview_core::ids;
use cadview_core::render::{Camera, CameraCmd};
#[cfg(any(test, target_arch = "wasm32"))]
use cadview_core::sync::is_empty_update;
#[cfg(any(test, target_arch = "wasm32", feature = "embed-dwg"))]
use cadview_core::sync::SyncDoc;
use cadview_core::Document;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub(crate) type SessionId = String;
pub(crate) type RendererKey = String;

/// Per-document session. Bundles all state for one open drawing.
pub(crate) struct DocumentSession {
    pub(crate) doc: Document,
    #[cfg(any(test, target_arch = "wasm32", feature = "embed-dwg"))]
    pub(crate) sync: SyncDoc,
    /// The sync state before the first edit that was not sent yet; `None`
    /// when there is nothing to send.
    #[cfg(any(test, target_arch = "wasm32"))]
    unsent_since: Option<Vec<u8>>,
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
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) bake: Option<SessionBake>,
    /// The 3D view's colour look, kept here so it outlives the view: a view
    /// that is started again (2D and back, another tab and back) shows the
    /// same look.
    #[cfg(all(target_arch = "wasm32", feature = "vello-renderer"))]
    pub(crate) colours: View3dColours,
}

/// A loaded bake and the solid environment over it (its own cache). Read
/// by the wasm exports and the 3D view only.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) struct SessionBake {
    pub(crate) baked: cadview_core::solid::baked::Baked,
    pub(crate) env: cadview_core::solid::SolidEnv,
    /// Bumped on every load, so views rebuild their scene.
    pub(crate) rev: u64,
}

impl DocumentSession {
    /// A session only this page edits: its ids are plain numbers.
    pub(crate) fn new() -> Self {
        Self {
            doc: Document::new(),
            #[cfg(any(test, target_arch = "wasm32", feature = "embed-dwg"))]
            sync: SyncDoc::with_random_id(),
            #[cfg(any(test, target_arch = "wasm32"))]
            unsent_since: None,
            hidden_layers: Vec::new(),
            camera_cmd: None,
            camera: Camera::new(),
            screen_size: (1280.0, 800.0),
            initialized: false,
            last_entity_count: 0,
            render_dirty: false,
            doc_rev: 0,
            cache: RenderCache::new(),
            #[cfg(any(test, target_arch = "wasm32"))]
            bake: None,
            #[cfg(all(target_arch = "wasm32", feature = "vello-renderer"))]
            colours: View3dColours::default(),
        }
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
impl DocumentSession {
    /// A session that other peers edit too: the ids it gives out carry a
    /// random tag, so they never meet another peer's (see
    /// `cadview_core::ids`).
    pub(crate) fn shared() -> Self {
        let mut s = Self::new();
        let tag = ids::tag_from_client_id(s.sync.client_id());
        s.doc.set_id_tag(tag);
        s
    }

    /// Run a `cad_call` on the document. An edit stays pending until
    /// [`Self::take_unsent`]. Returns the result and whether the document
    /// changed.
    pub(crate) fn call(&mut self, method: &str, args: &str) -> Result<(String, bool), String> {
        let before = self.sync.state_vector();
        let (result, update) = self.sync.apply_mutation(&mut self.doc, method, args)?;
        let changed = !update.is_empty();
        if changed {
            self.unsent_since.get_or_insert(before);
            self.doc_rev += 1;
            self.render_dirty = true;
        }
        Ok((result, changed))
    }

    /// The edits made since the last call, as one update for the other
    /// peers. Empty when there are none.
    pub(crate) fn take_unsent(&mut self) -> Vec<u8> {
        let Some(since) = self.unsent_since.take() else {
            return Vec::new();
        };
        // The server does not confirm an update that says nothing (an empty
        // file loaded into an empty session), so it is not worth sending.
        self.sync
            .encode_diff(&since)
            .ok()
            .filter(|update| !is_empty_update(update))
            .unwrap_or_default()
    }

    /// Apply an update from another peer. Returns whether there was
    /// anything in it; if not, nothing is rebuilt or redrawn.
    pub(crate) fn receive(&mut self, update: &[u8]) -> Result<bool, String> {
        if is_empty_update(update) {
            return Ok(false);
        }
        self.sync.apply_update(update).map_err(|e| e.to_string())?;
        let was_empty = self.doc.entities.is_empty();
        // The page's solid environment (a kernel, when loaded) and id tag
        // are this peer's own: they survive the rebuild.
        self.doc.replace_keeping_solids(self.sync.to_document());
        self.doc_rev += 1;
        self.render_dirty = true;
        if was_empty && !self.doc.entities.is_empty() {
            self.camera_cmd = Some(CameraCmd::FitAll);
        }
        Ok(true)
    }

    /// Replace the document with a DWG file's content; like an edit, it is
    /// pending until [`Self::take_unsent`].
    pub(crate) fn load_dwg(&mut self, data: &[u8]) -> Result<(), String> {
        let doc =
            cadview_core::load_dwg_bytes(data).map_err(|e| format!("DWG parse failed: {e}"))?;
        let before = self.sync.state_vector();
        self.sync.populate_from_document(&doc);
        self.unsent_since.get_or_insert(before);
        self.doc.replace_keeping_solids(doc);
        self.doc_rev += 1;
        self.cache = RenderCache::new();
        self.initialized = false; // trigger auto-fit
        self.camera_cmd = Some(CameraCmd::FitAll);
        self.render_dirty = true;
        Ok(())
    }

    /// Load a prebaked 3D scene. With `adopt`, the document takes the
    /// bake's parts and definitions (a viewer showing a file); without, the
    /// bake only supplies geometry for the parts the document already has
    /// (the app, whose parts arrive by sync).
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

/// Global session registry. Single static, replaces all per-document statics.
pub(crate) struct SessionRegistry {
    pub(crate) sessions: HashMap<SessionId, DocumentSession>,
    /// Which session `cad_call` targets (set by `session_use`).
    pub(crate) js_target: Option<SessionId>,
    /// Map of renderer_key -> session_id for active renderers.
    pub(crate) renderers: HashMap<RendererKey, SessionId>,
}

impl SessionRegistry {
    pub(crate) fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            js_target: None,
            renderers: HashMap::new(),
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
        let session = DocumentSession::new();
        let client_id = session.sync.client_id();
        reg.sessions.insert(id.to_string(), session);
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

    const LINE: &str = r#"{"start":[0,0],"end":[50,0]}"#;

    #[test]
    fn two_pages_that_draw_at_once_end_up_the_same() {
        let (mut a, mut b) = (DocumentSession::shared(), DocumentSession::shared());
        assert_ne!(a.sync.client_id(), b.sync.client_id());
        for s in [&mut a, &mut b] {
            s.call("addLine", LINE).unwrap();
        }
        let (ua, ub) = (a.take_unsent(), b.take_unsent());
        assert!(a.receive(&ub).unwrap());
        assert!(b.receive(&ua).unwrap());
        let ids = |s: &DocumentSession| s.doc.entities.iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(&a).len(), 2);
        assert_eq!(ids(&a), ids(&b));
        // The tag outlives the rebuild.
        assert_ne!(ids::tag(a.doc.next_id()), 0);
    }

    #[test]
    fn only_edits_are_pending_and_only_once() {
        let mut s = DocumentSession::new();
        assert!(s.call("addLine", LINE).unwrap().1);
        assert!(s.call("addCircle", "{}").is_err());
        assert!(!is_empty_update(&s.take_unsent()));
        assert!(s.take_unsent().is_empty());

        // A query leaves nothing to send, also once something was deleted
        // (every encoded update then lists the deletions).
        s.call("remove", r#"{"target":"e_1"}"#).unwrap();
        s.take_unsent();
        let rev = s.doc_rev;
        assert!(!s.call("entities", "{}").unwrap().1);
        assert!(s.take_unsent().is_empty());
        assert_eq!(s.doc_rev, rev);
    }

    #[test]
    fn a_loaded_dwg_reaches_the_other_peers() {
        let mut source = Document::new();
        cadview_core::cad_call(&mut source, "addLine", LINE).unwrap();
        let dwg = cadview_core::export_dwg_bytes(&source).unwrap();

        let (mut a, mut b) = (DocumentSession::shared(), DocumentSession::shared());
        a.call("addCircle", r#"{"center":[5,5],"radius":3}"#)
            .unwrap();
        b.receive(&a.take_unsent()).unwrap();
        a.load_dwg(&dwg).unwrap();
        b.receive(&a.take_unsent()).unwrap();
        assert_eq!(a.doc.entities.len(), 1);
        assert_eq!(b.doc.entities.len(), 1);
        assert!(a.load_dwg(b"not a dwg").is_err());
        assert!(a.take_unsent().is_empty());

        // An empty file empties the document everywhere.
        let empty = cadview_core::export_dwg_bytes(&Document::new()).unwrap();
        a.load_dwg(&empty).unwrap();
        b.receive(&a.take_unsent()).unwrap();
        assert!(b.doc.entities.is_empty());
    }

    #[test]
    fn an_empty_update_rebuilds_nothing() {
        let mut s = DocumentSession::new();
        let rev = s.doc_rev;
        assert!(!s.receive(&[0, 0]).unwrap());
        assert!(!s.receive(&[]).unwrap());
        assert!(s.receive(b"garbage").is_err());
        assert_eq!(s.doc_rev, rev);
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
}
