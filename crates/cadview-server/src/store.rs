//! Document store abstraction.
//!
//! Flat S3-like key space. Keys are paths (e.g. "sub/floor-plan.dwg").
//! Path prefixes act as virtual folders for UI grouping.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Flat document store. Keys are slash-separated paths.
pub trait DocumentStore: Send + Sync {
    /// List all document keys.
    fn list(&self) -> Result<Vec<String>>;
    /// Load raw file bytes by key.
    fn load(&self, key: &str) -> Result<Vec<u8>>;
    /// Check if a key exists.
    fn exists(&self, key: &str) -> bool;
    /// Resolve a key to an absolute filesystem path (for overlay DWG saves).
    fn resolve_path(&self, key: &str) -> Option<String> {
        let _ = key;
        None
    }
}

// ── SingleFileStore ─────────────────────────────────────────────────

/// Store backed by a single DWG file. One key only.
pub struct SingleFileStore {
    path: PathBuf,
    key: String,
}

impl SingleFileStore {
    pub fn new(path: PathBuf) -> Self {
        let key = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        Self { path, key }
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

impl DocumentStore for SingleFileStore {
    fn list(&self) -> Result<Vec<String>> {
        Ok(vec![self.key.clone()])
    }

    fn load(&self, key: &str) -> Result<Vec<u8>> {
        if key != self.key {
            anyhow::bail!("key '{}' not found (only '{}' available)", key, self.key);
        }
        std::fs::read(&self.path).with_context(|| format!("reading {}", self.path.display()))
    }

    fn exists(&self, key: &str) -> bool {
        key == self.key
    }

    fn resolve_path(&self, key: &str) -> Option<String> {
        if key == self.key {
            self.path
                .canonicalize()
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        } else {
            None
        }
    }
}

// ── FolderStore ─────────────────────────────────────────────────────

/// Store backed by a filesystem directory (recursive).
/// Keys are relative paths with "/" separators.
pub struct FolderStore {
    root: PathBuf,
}

impl FolderStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The drawing `key` names: an existing .dwg file inside the folder.
    fn file(&self, key: &str) -> Result<PathBuf, String> {
        let file = crate::paths::resolve_key(&self.root, key)?;
        if !file.is_file() || !is_dwg(&file) {
            return Err(format!("not a .dwg file: '{key}'"));
        }
        Ok(file)
    }
}

fn is_dwg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dwg"))
}

impl DocumentStore for FolderStore {
    fn list(&self) -> Result<Vec<String>> {
        let mut keys = Vec::new();
        collect_dwg_files(&self.root, &self.root, &mut keys)?;
        keys.sort();
        Ok(keys)
    }

    fn load(&self, key: &str) -> Result<Vec<u8>> {
        let file = self.file(key).map_err(anyhow::Error::msg)?;
        std::fs::read(&file).with_context(|| format!("reading {}", file.display()))
    }

    fn exists(&self, key: &str) -> bool {
        self.file(key).is_ok()
    }

    fn resolve_path(&self, key: &str) -> Option<String> {
        let file = self.file(key).ok()?;
        Some(file.to_string_lossy().to_string())
    }
}

fn collect_dwg_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    let entries = std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let ft = entry.file_type()?;
        let path = entry.path();
        if ft.is_dir() {
            collect_dwg_files(root, &path, out)?;
        } else if ft.is_file() && is_dwg(&path) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn single_file_store() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.dwg");
        fs::write(&file, b"fake dwg").unwrap();

        let store = SingleFileStore::new(file);
        assert_eq!(store.list().unwrap(), vec!["test.dwg"]);
        assert!(store.exists("test.dwg"));
        assert!(!store.exists("other.dwg"));
        assert_eq!(store.load("test.dwg").unwrap(), b"fake dwg");
        assert!(store.load("nope.dwg").is_err());
    }

    #[test]
    fn folder_store_recursive() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.dwg"), b"a").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/b.dwg"), b"b").unwrap();
        fs::write(dir.path().join("readme.txt"), b"ignore me").unwrap();

        let store = FolderStore::new(dir.path().to_path_buf());
        let mut keys = store.list().unwrap();
        keys.sort();
        assert_eq!(keys, vec!["a.dwg", "sub/b.dwg"]);
        assert!(store.exists("a.dwg"));
        assert!(store.exists("sub/b.dwg"));
        assert!(!store.exists("readme.txt"));
        assert_eq!(store.load("sub/b.dwg").unwrap(), b"b");
    }

    #[test]
    fn folder_store_path_traversal_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let store = FolderStore::new(dir.path().to_path_buf());
        assert!(!store.exists("../../etc/passwd"));
    }

    #[test]
    fn folder_store_never_reads_a_drawing_outside() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drawings");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("in.dwg"), b"in").unwrap();
        fs::write(dir.path().join("out.dwg"), b"out").unwrap();
        let absolute = dir.path().join("out.dwg");

        let store = FolderStore::new(root);
        for key in ["../out.dwg", absolute.to_str().unwrap()] {
            assert!(!store.exists(key), "{key}");
            assert!(store.load(key).is_err(), "{key}");
            assert!(store.resolve_path(key).is_none(), "{key}");
        }
        assert!(store.exists("in.dwg"));
        assert!(store.resolve_path("in.dwg").is_some());
    }
}
