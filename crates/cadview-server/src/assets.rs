//! Asset providers: embedded (compiled-in) or disk-based file serving.
//!
//! The feature `embedded-dist` bakes dist/ (frontend + WASM) into the
//! binary. Without it the server loads assets from disk at runtime. CLI
//! `--dist <path>` overrides to disk either way.

use std::borrow::Cow;
use std::path::PathBuf;

// ── Trait ───────────────────────────────────────────────────────────

/// Resolves asset files by relative path.
pub trait AssetProvider: Send + Sync {
    fn get(&self, path: &str) -> Option<Cow<'static, [u8]>>;
}

// ── Disk provider ──────────────────────────────────────────────────

/// Loads assets from a directory on disk.
pub struct DiskAssets {
    root: PathBuf,
}

impl DiskAssets {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

impl AssetProvider for DiskAssets {
    fn get(&self, path: &str) -> Option<Cow<'static, [u8]>> {
        let file = crate::paths::resolve_key(&self.root, path).ok()?;
        std::fs::read(file).ok().map(Cow::Owned)
    }
}

// ── Embedded dist ──────────────────────────────────────────────────

#[cfg(feature = "embedded-dist")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../dist"]
#[exclude = "*.d.ts"]
#[exclude = "screenshot*"]
#[exclude = "debug-*"]
struct EmbeddedDist;

#[cfg(feature = "embedded-dist")]
impl AssetProvider for EmbeddedDist {
    fn get(&self, path: &str) -> Option<Cow<'static, [u8]>> {
        <Self as rust_embed::RustEmbed>::get(path).map(|f| f.data)
    }
}

// ── Constructors ───────────────────────────────────────────────────

/// Default dist provider: embedded if compiled with `embedded-dist`,
/// otherwise searches for dist/ on disk.
pub fn default_dist() -> anyhow::Result<Box<dyn AssetProvider>> {
    #[cfg(feature = "embedded-dist")]
    {
        tracing::info!("Serving dist from embedded assets");
        Ok(Box::new(EmbeddedDist))
    }
    #[cfg(not(feature = "embedded-dist"))]
    {
        let dir = find_dist_dir()?;
        tracing::info!("Serving dist from disk: {}", dir.display());
        Ok(Box::new(DiskAssets::new(dir)))
    }
}

/// Locate the dist/ directory on disk (legacy / non-embedded mode).
#[cfg(not(feature = "embedded-dist"))]
fn find_dist_dir() -> anyhow::Result<PathBuf> {
    let candidates = [PathBuf::from("dist"), PathBuf::from("../../dist")];
    for p in &candidates {
        if p.join("index.html").exists() {
            return Ok(std::fs::canonicalize(p)?);
        }
    }
    anyhow::bail!(
        "Cannot find dist/index.html. Build the frontend first (just build), \
         or pass --dist <path>, or compile with --features embedded-dist."
    )
}

// ── Helpers ─────────────────────────────────────────────────────────

/// Content-Type for a file path based on extension.
pub fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_assets_stay_in_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("assets/app.js"), "app").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "secret").unwrap();

        let assets = DiskAssets::new(root);
        assert_eq!(assets.get("assets/app.js").unwrap().as_ref(), b"app");
        assert!(assets.get("../outside.txt").is_none());
        assert!(assets.get("assets/../../outside.txt").is_none());
        let absolute = dir.path().join("outside.txt");
        assert!(assets.get(absolute.to_str().unwrap()).is_none());
    }
}
