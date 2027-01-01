//! Yrs CRDT sync for cadview documents.
//!
//! Single implementation used by both browser (WASM) and server (native).
//! Both are equal-weight peers: same code path for mutations, diffing,
//! and update encoding. The server adds forwarding and persistence on top.
//!
//! Entities and layers are stored as bincode blobs in Yrs YMaps.
//! Lossless roundtrip, no intermediate format.
//!
//! Solid parts use two maps of their own, in the same pattern: `partdefs`
//! (one `PartDef` blob per `d_<n>`) and `parts` (one `Part` blob per
//! `p_<n>`). The feature tree is the only synced geometry; evaluated solids
//! and meshes are derived on each peer and never synced.
//!
//! Two things keep peers apart. Yrs tells their edits apart by client id,
//! which must be unique per peer and per lifetime: use
//! [`SyncDoc::with_random_id`]. The ids of new entities and parts carry a
//! tag per peer, so two peers that add something at the same time do not
//! write the same map key (see [`crate::ids`]).

use crate::solid::part::part_to_bytes;
use crate::solid::part::{def_from_bytes, def_key, def_to_bytes, part_from_bytes, part_key};
use crate::{ids, Document, EntityId};
use std::collections::HashMap;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Any, Doc, Map, Out, ReadTxn, Transact};

/// Key and bincode blob of each entry of a map, sorted by key.
pub type Blobs = Vec<(String, Vec<u8>)>;

/// Shared Yrs-backed document state. Each peer (browser or server) owns one.
///
/// Root maps are created at construction per yrs docs: "define all root
/// shared types during document creation" to avoid transaction deadlocks.
pub struct SyncDoc {
    pub doc: Doc,
    entities: yrs::MapRef,
    layers: yrs::MapRef,
    blocks: yrs::MapRef,
    linetypes: yrs::MapRef,
    partdefs: yrs::MapRef,
    parts: yrs::MapRef,
    meta: yrs::MapRef,
    /// When Some, we're inside a batch. Stores the state captured at
    /// begin_batch. Diffs are deferred until end_batch.
    batch_state: std::cell::RefCell<Option<State>>,
}

/// What a diff compares: content hashes per key (entities, blocks, part
/// definitions, parts, layers, linetypes).
#[derive(PartialEq)]
struct State {
    entities: HashMap<u64, u64>,
    layers: HashMap<String, u64>,
    blocks: HashMap<String, u64>,
    linetypes: HashMap<String, u64>,
    defs: HashMap<u64, u64>,
    parts: HashMap<u64, u64>,
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Whether an update says nothing: no edits and no deletions.
pub fn is_empty_update(update: &[u8]) -> bool {
    update.is_empty() || update == [0, 0]
}

/// Whether a document holds more than a new one does (the standard
/// linetypes, which every document starts with).
fn has_content(doc: &Document) -> bool {
    let standard = crate::document::standard_linetypes();
    let own_linetypes = doc.linetypes.len() != standard.len()
        || doc.linetypes.iter().any(|(name, lt)| {
            standard
                .get(name)
                .is_none_or(|s| crate::linetype_to_bytes(s) != crate::linetype_to_bytes(lt))
        });
    !doc.entities.is_empty()
        || !doc.layers.is_empty()
        || !doc.blocks.is_empty()
        || !doc.part_defs.is_empty()
        || !doc.parts.is_empty()
        || own_linetypes
}

impl State {
    fn of(doc: &Document) -> Self {
        State {
            entities: doc
                .entities
                .iter()
                .map(|e| (e.id.0, hash_bytes(&crate::entity_to_bytes(e))))
                .collect(),
            layers: doc
                .layers
                .iter()
                .map(|l| (l.name.clone(), hash_bytes(&crate::layer_to_bytes(l))))
                .collect(),
            blocks: doc
                .blocks
                .iter()
                .map(|(name, b)| (name.clone(), hash_bytes(&crate::block_to_bytes(b))))
                .collect(),
            linetypes: doc
                .linetypes
                .iter()
                .map(|(name, lt)| (name.clone(), hash_bytes(&crate::linetype_to_bytes(lt))))
                .collect(),
            defs: doc
                .part_defs
                .values()
                .map(|d| (d.id.0, hash_bytes(&def_to_bytes(d))))
                .collect(),
            parts: doc
                .parts
                .iter()
                .map(|p| (p.id.0, hash_bytes(&part_to_bytes(p))))
                .collect(),
        }
    }
}

impl SyncDoc {
    /// A sync document with a fixed Yrs client id. Yrs numbers each peer's
    /// edits under its client id, so two peers with the same id (also one
    /// peer before and after a restart) silently never converge. Tests want
    /// fixed ids; anything that talks to other peers wants
    /// [`SyncDoc::with_random_id`].
    pub fn new(client_id: u64) -> Self {
        Self::over(Doc::with_client_id(client_id))
    }

    /// A sync document with a random 53-bit Yrs client id, unique per peer
    /// and per lifetime.
    pub fn with_random_id() -> Self {
        Self::over(Doc::new())
    }

    /// The Yrs client id.
    pub fn client_id(&self) -> u64 {
        self.doc.client_id().get()
    }

    fn over(doc: Doc) -> Self {
        let entities = doc.get_or_insert_map("entities");
        let layers = doc.get_or_insert_map("layers");
        let blocks = doc.get_or_insert_map("blocks");
        let linetypes = doc.get_or_insert_map("linetypes");
        let partdefs = doc.get_or_insert_map("partdefs");
        let parts = doc.get_or_insert_map("parts");
        let meta = doc.get_or_insert_map("meta");
        Self {
            doc,
            entities,
            layers,
            blocks,
            linetypes,
            partdefs,
            parts,
            meta,
            batch_state: std::cell::RefCell::new(None),
        }
    }

    // ── Bulk operations ────────────────────────────────────────────────

    /// Replace what the Yrs Doc holds by a Document (e.g. after loading a
    /// DWG). Nothing happens when both are empty: clearing maps that are
    /// already empty would make a degenerate Yrs update.
    pub fn populate_from_document(&self, doc: &Document) {
        if !has_content(doc) && self.is_empty() {
            return;
        }

        let mut txn = self.doc.transact_mut();

        self.entities.clear(&mut txn);
        self.layers.clear(&mut txn);
        self.blocks.clear(&mut txn);
        self.linetypes.clear(&mut txn);
        self.partdefs.clear(&mut txn);
        self.parts.clear(&mut txn);

        for ent in &doc.entities {
            let key = format!("e_{}", ent.id.0);
            let bytes = crate::entity_to_bytes(ent);
            self.entities.insert(&mut txn, key.as_str(), bytes);
        }

        for layer in &doc.layers {
            let bytes = crate::layer_to_bytes(layer);
            self.layers.insert(&mut txn, layer.name.as_str(), bytes);
        }

        for (name, block) in &doc.blocks {
            let bytes = crate::block_to_bytes(block);
            self.blocks.insert(&mut txn, name.as_str(), bytes);
        }

        for (name, lt) in &doc.linetypes {
            let bytes = crate::linetype_to_bytes(lt);
            self.linetypes.insert(&mut txn, name.as_str(), bytes);
        }

        for def in doc.part_defs.values() {
            self.partdefs
                .insert(&mut txn, def_key(def.id).as_str(), def_to_bytes(def));
        }

        for part in &doc.parts {
            self.parts
                .insert(&mut txn, part_key(part.id).as_str(), part_to_bytes(part));
        }

        self.meta
            .insert(&mut txn, "next_id", (doc.max_used_counter() + 1) as f64);
    }

    /// Whether no map holds anything.
    fn is_empty(&self) -> bool {
        let txn = self.doc.transact();
        [
            &self.entities,
            &self.layers,
            &self.blocks,
            &self.linetypes,
            &self.partdefs,
            &self.parts,
        ]
        .iter()
        .all(|m| m.len(&txn) == 0)
    }

    /// Rebuild a Document from the current Yrs state.
    pub fn to_document(&self) -> Document {
        let txn = self.doc.transact();
        let mut doc = Document::new();

        for (_key, value) in self.layers.iter(&txn) {
            if let Out::Any(Any::Buffer(buf)) = value {
                if let Some(layer) = crate::layer_from_bytes(&buf) {
                    doc.layers.push(layer);
                }
            }
        }

        for (_key, value) in self.entities.iter(&txn) {
            if let Out::Any(Any::Buffer(buf)) = value {
                if let Some(ent) = crate::entity_from_bytes(&buf) {
                    doc.entities.push(ent);
                }
            }
        }

        for (key, value) in self.blocks.iter(&txn) {
            if let Out::Any(Any::Buffer(buf)) = value {
                if let Some(block) = crate::block_from_bytes(&buf) {
                    doc.blocks.insert(key.to_string(), block);
                }
            }
        }

        for (key, value) in self.linetypes.iter(&txn) {
            if let Out::Any(Any::Buffer(buf)) = value {
                if let Some(lt) = crate::linetype_from_bytes(&buf) {
                    doc.linetypes.insert(key.to_string(), lt);
                }
            }
        }

        for (_key, value) in self.partdefs.iter(&txn) {
            if let Out::Any(Any::Buffer(buf)) = value {
                if let Some(def) = def_from_bytes(&buf) {
                    doc.part_defs.insert(def.id, def);
                }
            }
        }

        for (_key, value) in self.parts.iter(&txn) {
            if let Out::Any(Any::Buffer(buf)) = value {
                if let Some(part) = part_from_bytes(&buf) {
                    doc.parts.push(part);
                }
            }
        }

        if let Some(Out::Any(Any::Number(n))) = self.meta.get(&txn, "next_id") {
            doc.set_next_id(n as u64);
        }
        // The stored value is the last writer's, who may not have seen every
        // id: number on from the largest counter in use.
        let used = doc.max_used_counter();
        if ids::counter(doc.next_id()) <= used {
            doc.set_next_id(used + 1);
        }

        doc.sort_in_draw_order();
        doc
    }

    // ── Mutation with automatic Yrs diff ───────────────────────────────

    /// Run a cad_call mutation on the Document, then diff the result into
    /// the Yrs Doc. Returns (cad_call result, incremental Yrs update bytes).
    ///
    /// The update bytes are what you send to peers. Empty if no changes.
    pub fn apply_mutation(
        &self,
        local_doc: &mut Document,
        method: &str,
        args: &str,
    ) -> Result<(String, Vec<u8>), String> {
        self.mutate(local_doc, |doc| crate::cad_call(doc, method, args))
    }

    /// The same for any change a shell makes to the Document.
    pub fn mutate<R>(
        &self,
        local_doc: &mut Document,
        change: impl FnOnce(&mut Document) -> Result<R, String>,
    ) -> Result<(R, Vec<u8>), String> {
        // Inside a batch: skip the diff (end_batch diffs once)
        if self.batch_state.borrow().is_some() {
            return Ok((change(local_doc)?, Vec::new()));
        }

        let before = State::of(local_doc);
        let result = change(local_doc)?;
        let after = State::of(local_doc);

        let update = if before != after {
            self.diff_into_yrs(local_doc, &before, &after)
        } else {
            Vec::new()
        };

        Ok((result, update))
    }

    /// Start a batch. Mutations via apply_mutation will skip per-call diffs.
    /// Call end_batch to produce one combined Yrs update.
    pub fn begin_batch(&self, local_doc: &Document) {
        *self.batch_state.borrow_mut() = Some(State::of(local_doc));
    }

    /// End a batch and produce a single Yrs update covering all mutations
    /// since begin_batch. Returns empty vec if nothing changed.
    pub fn end_batch(&self, local_doc: &Document) -> Vec<u8> {
        let state = self.batch_state.borrow_mut().take();
        let Some(before) = state else {
            return Vec::new();
        };
        let after = State::of(local_doc);
        if before != after {
            self.diff_into_yrs(local_doc, &before, &after)
        } else {
            Vec::new()
        }
    }

    /// Diff Document changes into the Yrs Doc and return the incremental
    /// update bytes. Generic over any before/after state.
    fn diff_into_yrs(&self, doc: &Document, before: &State, after: &State) -> Vec<u8> {
        let sv_before = {
            let txn = self.doc.transact();
            txn.state_vector()
        };

        let mut txn = self.doc.transact_mut();

        // Removed entities
        for id in before.entities.keys() {
            if !after.entities.contains_key(id) {
                self.entities.remove(&mut txn, &format!("e_{}", id));
            }
        }

        // Added or changed entities
        for (id, hash) in &after.entities {
            if before.entities.get(id) != Some(hash) {
                if let Some(ent) = doc.entity(EntityId(*id)) {
                    let key = format!("e_{}", id);
                    let bytes = crate::entity_to_bytes(ent);
                    self.entities.insert(&mut txn, key.as_str(), bytes);
                }
            }
        }

        // Update next_id, a counter (see `ids`): past every one in use
        // (entities, parts, definitions)
        let max_used = doc.max_used_counter();
        if max_used > 0 {
            self.meta.insert(&mut txn, "next_id", (max_used + 1) as f64);
        }

        // Removed layers
        for name in before.layers.keys() {
            if !after.layers.contains_key(name) {
                self.layers.remove(&mut txn, name.as_str());
            }
        }

        // Added or changed layers. Only those: writing an unchanged layer
        // would undo another peer's concurrent change to it. One the Yrs
        // doc does not hold yet (made by a call that then failed, which is
        // not diffed) goes along.
        for layer in &doc.layers {
            let name = layer.name.as_str();
            if before.layers.get(name) != after.layers.get(name)
                || self.layers.get(&txn, name).is_none()
            {
                self.layers
                    .insert(&mut txn, name, crate::layer_to_bytes(layer));
            }
        }

        // Removed blocks
        for name in before.blocks.keys() {
            if !after.blocks.contains_key(name) {
                self.blocks.remove(&mut txn, name.as_str());
            }
        }

        // Added or changed blocks (a redefinition or new attributes change
        // the hash)
        for (name, hash) in &after.blocks {
            if before.blocks.get(name) != Some(hash) {
                if let Some(block) = doc.blocks.get(name) {
                    let bytes = crate::block_to_bytes(block);
                    self.blocks.insert(&mut txn, name.as_str(), bytes);
                }
            }
        }

        // Removed linetypes
        for name in before.linetypes.keys() {
            if !after.linetypes.contains_key(name) {
                self.linetypes.remove(&mut txn, name.as_str());
            }
        }

        // Added or changed linetypes
        for (name, hash) in &after.linetypes {
            if before.linetypes.get(name) != Some(hash) {
                if let Some(lt) = doc.linetypes.get(name) {
                    let bytes = crate::linetype_to_bytes(lt);
                    self.linetypes.insert(&mut txn, name.as_str(), bytes);
                }
            }
        }

        // Part definitions: removed, then added or changed (by content)
        for id in before.defs.keys() {
            if !after.defs.contains_key(id) {
                self.partdefs
                    .remove(&mut txn, &def_key(crate::solid::DefId(*id)));
            }
        }
        for (id, hash) in &after.defs {
            if before.defs.get(id) != Some(hash) {
                if let Some(def) = doc.part_defs.get(&crate::solid::DefId(*id)) {
                    self.partdefs
                        .insert(&mut txn, def_key(def.id).as_str(), def_to_bytes(def));
                }
            }
        }

        // Parts: removed, then added or changed (placement, attributes)
        for id in before.parts.keys() {
            if !after.parts.contains_key(id) {
                self.parts.remove(&mut txn, &part_key(EntityId(*id)));
            }
        }
        for (id, hash) in &after.parts {
            if before.parts.get(id) != Some(hash) {
                if let Some(part) = doc.part(EntityId(*id)) {
                    self.parts
                        .insert(&mut txn, part_key(part.id).as_str(), part_to_bytes(part));
                }
            }
        }

        drop(txn);

        // Encode incremental update
        let txn = self.doc.transact();
        txn.encode_state_as_update_v1(&sv_before)
    }

    // ── Wire protocol helpers ──────────────────────────────────────────
    // These are the building blocks for the sync handshake. Both peers
    // call the same functions.

    /// Encode our state vector (for sync handshake step 1).
    pub fn state_vector(&self) -> Vec<u8> {
        let txn = self.doc.transact();
        txn.state_vector().encode_v1()
    }

    /// Encode full state as an update (for recovery / initial sync).
    pub fn encode_state(&self) -> Vec<u8> {
        let txn = self.doc.transact();
        txn.encode_state_as_update_v1(&yrs::StateVector::default())
    }

    /// Encode the diff between our state and a remote state vector.
    pub fn encode_diff(&self, remote_sv: &[u8]) -> anyhow::Result<Vec<u8>> {
        let sv = yrs::StateVector::decode_v1(remote_sv)?;
        let txn = self.doc.transact();
        Ok(txn.encode_state_as_update_v1(&sv))
    }

    /// Apply an incoming Yrs update from a peer.
    /// Trivial updates (empty or [0,0]) are no-ops.
    pub fn apply_update(&self, update: &[u8]) -> anyhow::Result<()> {
        if is_empty_update(update) {
            return Ok(());
        }
        let mut txn = self.doc.transact_mut();
        txn.apply_update(yrs::Update::decode_v1(update)?)?;
        Ok(())
    }

    /// The raw blobs of the two part maps, sorted by key: what a test
    /// compares to check that two peers converged.
    pub fn part_blobs(&self) -> (Blobs, Blobs) {
        let txn = self.doc.transact();
        let read = |m: &yrs::MapRef| {
            let mut v: Vec<(String, Vec<u8>)> = m
                .iter(&txn)
                .filter_map(|(k, value)| match value {
                    Out::Any(Any::Buffer(buf)) => Some((k.to_string(), buf.to_vec())),
                    _ => None,
                })
                .collect();
            v.sort();
            v
        };
        (read(&self.partdefs), read(&self.parts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;
    use kurbo::Point;

    #[test]
    fn populate_and_rebuild_roundtrip() {
        let mut doc = Document::new();
        doc.add_layer("WALLS", Color::rgb(255, 0, 0));
        doc.add_line(
            Point::new(0.0, 0.0),
            Point::new(100.0, 0.0),
            "WALLS",
            Some(Color::rgb(255, 0, 0)),
        );
        doc.add_circle(
            Point::new(50.0, 50.0),
            25.0,
            "ELEC",
            Some(Color::rgb(0, 255, 0)),
        );
        doc.add_polyline(
            vec![
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 10.0),
            ],
            true,
            "WALLS",
            Some(Color::rgb(255, 0, 0)),
        );

        let sync = SyncDoc::new(1);
        sync.populate_from_document(&doc);
        let rebuilt = sync.to_document();

        assert_eq!(rebuilt.entities.len(), 3);
        assert!(!rebuilt.layers.is_empty());

        for orig in &doc.entities {
            let rebuilt = rebuilt
                .entities
                .iter()
                .find(|e| e.id == orig.id)
                .unwrap_or_else(|| panic!("entity {} missing after roundtrip", orig.id.0));
            assert_eq!(
                crate::entity_to_bytes(orig),
                crate::entity_to_bytes(rebuilt),
                "entity {} bytes differ after roundtrip",
                orig.id.0
            );
        }
    }

    #[test]
    fn apply_mutation_returns_update() {
        let sync = SyncDoc::new(1);
        let mut doc = Document::new();

        let (result, update) = sync
            .apply_mutation(&mut doc, "addLine", r#"{"start":[0,0],"end":[50,0]}"#)
            .unwrap();

        assert!(result.contains("e_1"));
        assert!(!update.is_empty());
        assert_eq!(doc.entities.len(), 1);

        let txn = sync.doc.transact();
        assert_eq!(sync.entities.len(&txn), 1);
    }

    #[test]
    fn mutation_remove_syncs() {
        let sync = SyncDoc::new(1);
        let mut doc = Document::new();

        sync.apply_mutation(&mut doc, "addLine", r#"{"start":[0,0],"end":[50,0]}"#)
            .unwrap();
        sync.apply_mutation(&mut doc, "addLine", r#"{"start":[0,0],"end":[0,50]}"#)
            .unwrap();
        sync.apply_mutation(&mut doc, "remove", r#"{"target":"e_1"}"#)
            .unwrap();

        assert_eq!(doc.entities.len(), 1);
        let txn = sync.doc.transact();
        assert_eq!(sync.entities.len(&txn), 1);
        assert!(sync.entities.get(&txn, "e_1").is_none());
        assert!(sync.entities.get(&txn, "e_2").is_some());
    }

    #[test]
    fn two_peers_sync() {
        let server = SyncDoc::new(1);
        let mut server_doc = Document::new();
        server
            .apply_mutation(
                &mut server_doc,
                "addLine",
                r#"{"start":[0,0],"end":[100,0]}"#,
            )
            .unwrap();

        // Client starts empty, syncs from server
        let client = SyncDoc::new(2);
        let client_sv = client.state_vector();
        let update = server.encode_diff(&client_sv).unwrap();
        client.apply_update(&update).unwrap();

        let client_doc = client.to_document();
        assert_eq!(client_doc.entities.len(), 1);

        // Client adds an entity, syncs back to server
        let mut client_doc2 = client.to_document();
        let (_, update2) = client
            .apply_mutation(
                &mut client_doc2,
                "addCircle",
                r#"{"center":[50,50],"radius":10}"#,
            )
            .unwrap();
        assert!(!update2.is_empty());

        server.apply_update(&update2).unwrap();
        let txn = server.doc.transact();
        assert_eq!(server.entities.len(&txn), 2);
    }

    #[test]
    fn empty_doc_handshake() {
        // Simulate empty browser connecting to empty server
        let server = SyncDoc::new(1);
        server.populate_from_document(&Document::new());

        let client = SyncDoc::new(2);

        // Step 1: client sends SV
        let client_sv = client.state_vector();

        // Step 2: server sends diff
        let update = server.encode_diff(&client_sv).unwrap();
        // Server's encode_diff against client's raw [0] byte
        let raw_client_sv = vec![0u8];
        let diff_against_raw = server.encode_diff(&raw_client_sv).unwrap();
        println!(
            "Diff against raw [0]: {} bytes = {:?}",
            diff_against_raw.len(),
            diff_against_raw
        );
        assert!(
            diff_against_raw.len() <= 2,
            "diff against [0] should be trivial, got {} bytes",
            diff_against_raw.len()
        );

        println!("Server diff: {} bytes = {:?}", update.len(), update);
        client.apply_update(&update).unwrap();

        // Step 3: server sends its SV
        let server_sv = server.state_vector();

        // Step 4: client sends its diff
        let client_update = client.encode_diff(&server_sv).unwrap();
        if !client_update.is_empty() {
            server.apply_update(&client_update).unwrap();
        }

        // Both sides should be in sync (empty)
        assert_eq!(client.to_document().entities.len(), 0);
        assert_eq!(server.to_document().entities.len(), 0);
    }

    #[test]
    fn bincode_roundtrip_all_shapes() {
        let mut doc = Document::new();
        doc.add_line(
            Point::new(1.0, 2.0),
            Point::new(3.0, 4.0),
            "L",
            Some(Color::rgb(100, 200, 50)),
        );
        doc.add_circle(Point::new(5.0, 6.0), 7.0, "C", Some(Color::rgb(10, 20, 30)));
        doc.add_arc(
            Point::new(0.0, 0.0),
            50.0,
            0.0,
            1.5,
            "A",
            Some(Color::rgb(255, 0, 0)),
        );
        doc.add_polyline(
            vec![
                Point::new(0.0, 0.0),
                Point::new(1.0, 0.0),
                Point::new(1.0, 1.0),
            ],
            true,
            "P",
            Some(Color::rgb(0, 255, 0)),
        );

        for ent in &doc.entities {
            let bytes = crate::entity_to_bytes(ent);
            let rebuilt = crate::entity_from_bytes(&bytes)
                .unwrap_or_else(|| panic!("failed to roundtrip entity {}", ent.id.0));
            assert_eq!(rebuilt.id, ent.id);
            assert_eq!(rebuilt.layer, ent.layer);
            assert_eq!(rebuilt.color, ent.color);
            assert_eq!(crate::entity_to_bytes(&rebuilt), bytes);
        }
    }

    #[test]
    fn batch_produces_single_update() {
        let sync = SyncDoc::new(1);
        let mut doc = Document::new();

        // Without batch: each mutation produces an update
        let (_, u1) = sync
            .apply_mutation(&mut doc, "addLine", r#"{"start":[0,0],"end":[10,0]}"#)
            .unwrap();
        assert!(!u1.is_empty(), "non-batch mutation should produce update");

        // With batch: mutations produce no updates until end_batch
        sync.begin_batch(&doc);
        let (_, u2) = sync
            .apply_mutation(&mut doc, "addLine", r#"{"start":[0,10],"end":[10,10]}"#)
            .unwrap();
        assert!(u2.is_empty(), "batched mutation should defer update");
        let (_, u3) = sync
            .apply_mutation(&mut doc, "addCircle", r#"{"center":[5,5],"radius":2}"#)
            .unwrap();
        assert!(u3.is_empty(), "batched mutation should defer update");

        let batch_update = sync.end_batch(&doc);
        assert!(
            !batch_update.is_empty(),
            "end_batch should produce combined update"
        );

        // Apply the batch update to a second peer and verify
        let peer = SyncDoc::new(2);
        // First sync everything before batch
        let sv = peer.state_vector();
        let full = sync.encode_diff(&sv).unwrap();
        peer.apply_update(&full).unwrap();

        let peer_doc = peer.to_document();
        assert_eq!(peer_doc.entities.len(), 3);
    }

    #[test]
    fn clear_removes_layers_from_yrs() {
        let sync = SyncDoc::new(1);
        let mut doc = Document::new();

        // Add entities on two layers
        sync.apply_mutation(
            &mut doc,
            "addLine",
            r#"{"start":[0,0],"end":[10,0],"layer":"WALLS"}"#,
        )
        .unwrap();
        sync.apply_mutation(
            &mut doc,
            "addCircle",
            r#"{"center":[5,5],"radius":2,"layer":"ELEC"}"#,
        )
        .unwrap();

        {
            let txn = sync.doc.transact();
            assert!(sync.layers.get(&txn, "WALLS").is_some());
            assert!(sync.layers.get(&txn, "ELEC").is_some());
        }

        // Clear should remove all entities AND layers from Yrs
        sync.apply_mutation(&mut doc, "clear", "{}").unwrap();
        assert_eq!(doc.entities.len(), 0);
        assert_eq!(doc.layers.len(), 0);

        let txn = sync.doc.transact();
        assert_eq!(sync.entities.len(&txn), 0);
        assert_eq!(
            sync.layers.len(&txn),
            0,
            "stale layers leaked in Yrs after clear"
        );
    }
}
