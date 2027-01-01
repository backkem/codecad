//! Keeping file access inside a folder.

use std::path::{Component, Path, PathBuf};

/// The existing file or folder that `rel` names under `root`, as an
/// absolute path, or an error when it lies outside `root`.
///
/// Both sides are resolved on disk before they are compared, so `..`, an
/// absolute path and a symlink that leads out of `root` are all refused,
/// while a `..` that stays inside is fine. (Comparing unresolved paths
/// checks nothing: `root/../x` starts with `root`.)
pub fn resolve_inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let resolve = |p: &Path| {
        p.canonicalize()
            .map_err(|e| format!("resolve '{rel}': {e}"))
    };
    let path = resolve(&root.join(rel))?;
    if !path.starts_with(resolve(root)?) {
        return Err(format!("path escapes project root: {rel}"));
    }
    Ok(path)
}

/// [`resolve_inside`] for a key from a request (a URL path, a document id).
/// A key is a plain relative path, so anything but names (`..`, `.`, a
/// leading `/`, a Windows drive or share) is refused before the disk is
/// touched, and callers cannot probe for files outside `root`.
pub fn resolve_key(root: &Path, key: &str) -> Result<PathBuf, String> {
    let mut parts = Path::new(key).components().peekable();
    if parts.peek().is_none() || !parts.all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("not a path inside the folder: '{key}'"));
    }
    resolve_inside(root, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A folder `root` with `sub/in.txt`, next to `outside.txt`.
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/in.txt"), "in").unwrap();
        fs::write(dir.path().join("outside.txt"), "out").unwrap();
        (dir, root)
    }

    #[test]
    fn a_key_names_a_file_inside() {
        let (_dir, root) = folder();
        let path = resolve_key(&root, "sub/in.txt").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "in");
    }

    #[test]
    fn a_key_never_leaves_the_folder() {
        let (dir, root) = folder();
        let absolute = dir.path().join("outside.txt");
        let inside = root.join("sub/in.txt");
        for key in [
            "../outside.txt",
            "sub/../../outside.txt",
            "sub/../sub/in.txt",
            absolute.to_str().unwrap(),
            inside.to_str().unwrap(),
            "",
            ".",
            "..",
        ] {
            assert!(resolve_key(&root, key).is_err(), "{key:?}");
        }
        #[cfg(windows)]
        for key in [r"..\outside.txt", r"C:outside.txt", r"\\host\share\x"] {
            assert!(resolve_key(&root, key).is_err(), "{key:?}");
        }
    }

    #[test]
    fn a_script_path_may_go_up_but_not_out() {
        let (dir, root) = folder();
        assert!(resolve_inside(&root, "sub/../sub/in.txt").is_ok());
        assert!(resolve_inside(&root, root.join("sub/in.txt").to_str().unwrap()).is_ok());
        let absolute = dir.path().join("outside.txt");
        for path in ["../outside.txt", absolute.to_str().unwrap()] {
            let e = resolve_inside(&root, path).unwrap_err();
            assert!(e.starts_with("path escapes project root"), "{e}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_does_not_lead_out() {
        let (dir, root) = folder();
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("link.txt")).unwrap();
        assert!(resolve_key(&root, "link.txt").is_err());
        // The folder itself may be reached through one.
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(resolve_key(&alias, "sub/in.txt").is_ok());
    }
}
