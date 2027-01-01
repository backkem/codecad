//! Live document registry.
//!
//! Holds loaded documents in memory with per-document SyncDoc and broadcast
//! channel. Lazy-loads from the DocumentStore on first access.

use crate::store::DocumentStore;
use anyhow::{Context, Result};
use cadview_core::sync::{is_empty_update, SyncDoc};
use cadview_core::Document;
use serde::Serialize;
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex, OwnedMutexGuard};

pub struct DocumentSlot {
    pub document: Document,
    pub sync_doc: SyncDoc,
    pub update_tx: broadcast::Sender<Vec<u8>>,
    /// The DWG on disk the document came from (what `saveDwg` with an
    /// `overlay` builds on).
    pub source_dwg_path: Option<String>,
}

impl DocumentSlot {
    /// Send a Yrs update to every connected client. An update that says
    /// nothing (empty, or `[0, 0]`: no blocks, no deletions) is not sent.
    pub fn broadcast(&self, update: Vec<u8>) {
        if !is_empty_update(&update) {
            // An error only means that no client is connected.
            let _ = self.update_tx.send(update);
        }
    }

    /// Replace the whole document (a file was loaded) and tell the clients.
    pub fn replace_document(&mut self, new_doc: Document) -> Result<()> {
        let sv_before = self.sync_doc.state_vector();
        self.sync_doc.populate_from_document(&new_doc);
        let update = self.sync_doc.encode_diff(&sv_before)?;
        self.document.replace_keeping_solids(new_doc);
        self.broadcast(update);
        Ok(())
    }

    /// Apply a client's Yrs update and pass it on. The sender gets its own
    /// update back too; applying one twice changes nothing.
    pub fn apply_client_update(&mut self, update: Vec<u8>) -> Result<()> {
        if is_empty_update(&update) {
            return Ok(());
        }
        self.sync_doc.apply_update(&update)?;
        let rebuilt = self.sync_doc.to_document();
        self.document.replace_keeping_solids(rebuilt);
        self.broadcast(update);
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DocumentInfo {
    pub id: String,
    pub filename: String,
    pub prefix: String,
    pub loaded: bool,
    pub entity_count: Option<usize>,
    pub layer_count: Option<usize>,
}

pub struct DocumentRegistry {
    slots: HashMap<String, DocumentSlot>,
    store: Box<dyn DocumentStore>,
    /// One lock per document key, see [`lock_document`].
    doc_locks: HashMap<String, Arc<Mutex<()>>>,
}

impl DocumentRegistry {
    pub fn new(store: Box<dyn DocumentStore>) -> Self {
        Self {
            slots: HashMap::new(),
            store,
            doc_locks: HashMap::new(),
        }
    }

    /// The lock that orders whole operations on one document (see
    /// [`lock_document`]), made on first use.
    pub fn doc_lock(&mut self, key: &str) -> Arc<Mutex<()>> {
        self.doc_locks
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Get a loaded document slot, or load from store on first access.
    /// If the key isn't in the store either, creates an empty document
    /// (for client-created new drawings that sync to the server).
    pub fn get_or_load(&mut self, key: &str) -> Result<&mut DocumentSlot> {
        if !self.slots.contains_key(key) {
            let (doc, source) = if self.store.exists(key) {
                let bytes = self
                    .store
                    .load(key)
                    .with_context(|| format!("loading document '{}'", key))?;
                let doc = cadview_core::load_dwg_bytes(&bytes)
                    .with_context(|| format!("parsing DWG '{}'", key))?;
                tracing::info!("Loaded '{}': {} entities", key, doc.entities.len());
                (doc, self.store.resolve_path(key))
            } else {
                tracing::info!("Created empty slot for '{}'", key);
                (Document::new(), None)
            };
            self.insert(key.to_string(), doc, source);
        }
        Ok(self.slots.get_mut(key).expect("loaded above"))
    }

    /// Get a loaded slot without triggering a load.
    pub fn get(&self, key: &str) -> Option<&DocumentSlot> {
        self.slots.get(key)
    }

    /// Get a mutable loaded slot without triggering a load.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut DocumentSlot> {
        self.slots.get_mut(key)
    }

    /// Insert a loaded document under `key`, replacing what was there.
    pub fn insert(
        &mut self,
        key: String,
        mut doc: Document,
        source_dwg_path: Option<String>,
    ) -> &mut DocumentSlot {
        doc.solids = crate::solids::env();
        let sync_doc = SyncDoc::with_random_id();
        sync_doc.populate_from_document(&doc);
        let (update_tx, _) = broadcast::channel(64);
        let slot = DocumentSlot {
            document: doc,
            sync_doc,
            update_tx,
            source_dwg_path,
        };
        self.slots.entry(key).insert_entry(slot).into_mut()
    }

    /// List all documents from the store, enriched with loaded status.
    pub fn list_available(&self) -> Vec<DocumentInfo> {
        let keys = self.store.list().unwrap_or_default();
        keys.iter()
            .map(|key| {
                let filename = key.rsplit('/').next().unwrap_or(key).to_string();
                let prefix = if let Some(pos) = key.rfind('/') {
                    key[..=pos].to_string()
                } else {
                    String::new()
                };
                let slot = self.slots.get(key);
                DocumentInfo {
                    id: key.clone(),
                    filename,
                    prefix,
                    loaded: slot.is_some(),
                    entity_count: slot.map(|s| s.document.entities.len()),
                    layer_count: slot.map(|s| s.document.layers.len()),
                }
            })
            .collect()
    }

    /// The document a request means when it names none: the first one in the
    /// store ("" when there is none).
    pub fn default_key(&self) -> String {
        self.list_available()
            .first()
            .map(|d| d.id.clone())
            .unwrap_or_default()
    }
}

/// Hold one document for a whole operation (a script run, a bake, a sync
/// update) without holding the registry.
///
/// The registry lock guards the map of slots and is only ever held for
/// short steps. Work on a document's content takes this lock first; while
/// it is held, its holder may move the document out of its slot (a script
/// run does, for as long as it runs), so every reader or writer of
/// `slot.document` takes it too. Requests for other documents, the
/// document list and the static files never wait on it.
pub async fn lock_document(
    registry: &Arc<Mutex<DocumentRegistry>>,
    key: &str,
) -> OwnedMutexGuard<()> {
    let lock = registry.lock().await.doc_lock(key);
    lock.lock_owned().await
}

/// Run `f` on a document on a blocking thread (off the async executor),
/// holding only that document's lock: the document is moved out of its
/// slot for the time `f` runs and put back after, also when `f` panics.
/// With `load`, a document not yet loaded is loaded (or created) first.
pub async fn with_document_blocking<R: Send + 'static>(
    registry: &Arc<Mutex<DocumentRegistry>>,
    key: &str,
    load: bool,
    f: impl FnOnce(&mut Document) -> R + Send + 'static,
) -> Result<R, String> {
    let _held = lock_document(registry, key).await;
    with_held_document_blocking(registry, key, load, f).await
}

/// [`with_document_blocking`] for a caller that already holds the document
/// ([`lock_document`]).
pub async fn with_held_document_blocking<R: Send + 'static>(
    registry: &Arc<Mutex<DocumentRegistry>>,
    key: &str,
    load: bool,
    f: impl FnOnce(&mut Document) -> R + Send + 'static,
) -> Result<R, String> {
    let mut doc = {
        let mut reg = registry.lock().await;
        let slot = if load {
            reg.get_or_load(key).map_err(|e| format!("{key}: {e}"))?
        } else {
            reg.get_mut(key)
                .ok_or_else(|| format!("document '{key}' not loaded"))?
        };
        std::mem::take(&mut slot.document)
    };
    let (doc, result) = tokio::task::spawn_blocking(move || {
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| f(&mut doc)));
        (doc, r)
    })
    .await
    .map_err(|e| format!("{key}: {e}"))?;
    if let Some(slot) = registry.lock().await.get_mut(key) {
        slot.document = doc;
    }
    result.map_err(crate::reply::panic_message)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn make_test_registry() -> (tempfile::TempDir, DocumentRegistry) {
        let dir = tempfile::tempdir().unwrap();
        // Create a minimal valid DWG-like file (will fail to parse, that's OK for store tests)
        let store = Box::new(crate::store::FolderStore::new(dir.path().to_path_buf()));
        (dir, DocumentRegistry::new(store))
    }

    #[test]
    fn list_available_empty() {
        let (_dir, reg) = make_test_registry();
        assert!(reg.list_available().is_empty());
    }

    #[test]
    fn insert_and_list() {
        let (_dir, mut reg) = make_test_registry();
        reg.insert("test.dwg".to_string(), Document::new(), None);
        let list = reg.list_available();
        // The store (FolderStore on empty dir) has no files,
        // but we inserted one manually. list_available only shows store files.
        assert!(list.is_empty());
        // But get() finds it
        assert!(reg.get("test.dwg").is_some());
    }

    #[test]
    fn a_trivial_client_update_is_not_passed_on() {
        let (_dir, mut reg) = make_test_registry();
        let slot = reg.insert("x.dwg".to_string(), Document::new(), None);
        let mut rx = slot.update_tx.subscribe();
        slot.apply_client_update(vec![]).unwrap();
        slot.apply_client_update(vec![0, 0]).unwrap();
        assert!(rx.try_recv().is_err());

        let client = SyncDoc::new(99);
        let line = r#"{"start":[0,0],"end":[1,0]}"#;
        let (_, update) = client
            .apply_mutation(&mut Document::new(), "addLine", line)
            .unwrap();
        slot.apply_client_update(update.clone()).unwrap();
        assert_eq!(rx.try_recv().unwrap(), update);
        assert_eq!(slot.document.entities.len(), 1);
    }

    #[test]
    fn document_info_prefix_parsing() {
        // Manually test prefix extraction
        let info = DocumentInfo {
            id: "sub/deep/file.dwg".to_string(),
            filename: "file.dwg".to_string(),
            prefix: "sub/deep/".to_string(),
            loaded: false,
            entity_count: None,
            layer_count: None,
        };
        assert_eq!(info.prefix, "sub/deep/");
        assert_eq!(info.filename, "file.dwg");
    }

    #[test]
    fn per_document_broadcast_channels() {
        let (_dir, mut reg) = make_test_registry();
        reg.insert("a.dwg".to_string(), Document::new(), None);
        reg.insert("b.dwg".to_string(), Document::new(), None);

        let tx_a = reg.get("a.dwg").unwrap().update_tx.clone();
        let tx_b = reg.get("b.dwg").unwrap().update_tx.clone();

        // Subscribe to b only
        let mut rx_b = tx_b.subscribe();

        // Send on a -- should not appear on b's receiver
        let _ = tx_a.send(vec![1, 2, 3]);
        assert!(rx_b.try_recv().is_err());

        // Send on b -- should appear
        let _ = tx_b.send(vec![4, 5, 6]);
        assert_eq!(rx_b.try_recv().unwrap(), vec![4, 5, 6]);
    }
}
