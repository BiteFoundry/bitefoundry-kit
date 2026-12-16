//! Native-path `--root` containment and link inspection for app file arguments.
//!
//! Paths stay native [`Path`]/[`PathBuf`] values: a Windows canonical root keeps its `\\?\`
//! form, so results compare with other `fs::canonicalize` output. Each app keeps its own write
//! policy (target type, parent creation, write locks, error wording) on top of these checks.
//!
//! ```
//! use std::path::Path;
//! use bitefoundry_runtime::path_scope::{PathScope, ScopeError};
//!
//! let dir = tempfile::tempdir().expect("tempdir");
//! let scope = PathScope::new(dir.path(), true).expect("scope");
//! let out = scope.resolve(Path::new("new/report.docx"), true).expect("inside");
//! assert!(out.starts_with(scope.root().expect("root")));
//! let up = Path::new("../x.docx");
//! assert!(matches!(scope.resolve(up, false), Err(ScopeError::OutsideRoot)));
//! assert_eq!(PathScope::unrestricted().resolve(up, true).expect("unchanged"), up);
//! ```

use std::{
    error::Error,
    fmt, fs, io,
    path::{Component, Path, PathBuf},
};

/// Why [`PathScope`] or [`check_unlinked`] refused a path.
#[derive(Debug)]
pub enum ScopeError {
    /// The configured root is not a directory.
    NotADirectory(PathBuf),
    /// The resolved path is not below the canonical root.
    OutsideRoot,
    /// The request contains `..` and the caller forbids it.
    ParentTraversal,
    /// This component is a symlink or a Windows reparse point.
    LinkedPath(PathBuf),
    /// The path could not be inspected or canonicalized.
    Io { path: PathBuf, source: io::Error },
}

impl fmt::Display for ScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotADirectory(p) => write!(f, "{} is not a directory", p.display()),
            Self::OutsideRoot => f.write_str("path is outside --root"),
            Self::ParentTraversal => f.write_str("parent traversal in scoped path"),
            Self::LinkedPath(p) => write!(f, "refusing linked path {}", p.display()),
            Self::Io { path, source } => write!(f, "cannot inspect {}: {source}", path.display()),
        }
    }
}

impl Error for ScopeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_error(path: &Path, source: io::Error) -> ScopeError {
    ScopeError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Optional `--root` containment; without a root every path passes unchanged.
#[derive(Debug, Clone, Default)]
pub struct PathScope {
    raw_root: Option<PathBuf>,
    root: Option<PathBuf>,
}

impl PathScope {
    /// A scope without `--root`.
    pub fn unrestricted() -> Self {
        Self::default()
    }

    /// Canonicalizes `root`; with `require_dir` it must also be a directory.
    pub fn new(root: &Path, require_dir: bool) -> Result<Self, ScopeError> {
        let canon = fs::canonicalize(root).map_err(|e| io_error(root, e))?;
        if require_dir && !canon.is_dir() {
            return Err(ScopeError::NotADirectory(root.to_path_buf()));
        }
        Ok(Self {
            raw_root: Some(root.to_path_buf()),
            root: Some(canon),
        })
    }

    /// The canonical root in native form (`\\?\` on Windows).
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The root as supplied, e.g. `/var/...` for a `/private/var/...` canonical root; pass it
    /// as `stop_at` to [`check_unlinked`] when inspecting raw absolute inputs.
    pub fn raw_root(&self) -> Option<&Path> {
        self.raw_root.as_deref()
    }

    /// Resolves `raw` against the root. The closest existing entry is canonicalized (in-root
    /// links are followed) and the missing suffix re-appended. [`ScopeError::OutsideRoot`] is
    /// checked before [`ScopeError::ParentTraversal`].
    pub fn resolve(&self, raw: &Path, reject_raw_parent: bool) -> Result<PathBuf, ScopeError> {
        let Some(root) = &self.root else {
            return Ok(raw.to_path_buf());
        };
        // Windows `C:x` and `\x` replace part of the root here and are still bounded below.
        let resolved = resolve_existing(&root.join(raw))?;
        if !resolved.starts_with(root) {
            return Err(ScopeError::OutsideRoot);
        }
        if reject_raw_parent && has_parent_dir(raw) {
            return Err(ScopeError::ParentTraversal);
        }
        Ok(resolved)
    }
}

/// Canonicalizes the closest existing ancestor, stepping up only past missing entries: a
/// dangling link exists, so it fails here instead of passing as a missing file.
fn resolve_existing(path: &Path) -> Result<PathBuf, ScopeError> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let real = fs::canonicalize(ancestor).map_err(|e| io_error(ancestor, e))?;
                let tail = path.strip_prefix(ancestor).unwrap_or(Path::new(""));
                if has_parent_dir(tail) {
                    return Err(ScopeError::OutsideRoot);
                }
                return Ok(if tail.as_os_str().is_empty() {
                    real
                } else {
                    real.join(tail)
                });
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(ancestor, e)),
        }
    }
    Err(ScopeError::OutsideRoot)
}

/// True for a symlink or, on Windows, any reparse point (junctions included).
pub fn is_link_metadata(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    let reparse = std::os::windows::fs::MetadataExt::file_attributes(meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let reparse = false;
    meta.file_type().is_symlink() || reparse
}

/// True when `path` has a `..` component.
pub fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|c| c == Component::ParentDir)
}

/// True when `path` ends with a separator, as in `out.xlsx/`.
pub fn ends_with_separator(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    bytes
        .last()
        .is_some_and(|&b| std::path::is_separator(b.into()))
}

/// `path` rebuilt from its components, for inspection only: never write to it in place of a
/// request where [`ends_with_separator`] holds.
pub fn strip_trailing_separators(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Rejects symlinks and reparse points in `path`, shallowest first, skipping missing entries.
/// When `stop_at` is a prefix of `path`, only components strictly below it are inspected, so a
/// linked root such as macOS `/var -> /private/var` passes. Never creates directories.
pub fn check_unlinked(path: &Path, stop_at: Option<&Path>) -> Result<(), ScopeError> {
    // A trailing slash would make `symlink_metadata` follow a directory link on Unix.
    let path = strip_trailing_separators(path);
    let stop = stop_at.filter(|stop| path.starts_with(stop));
    let parts: Vec<&Path> = path
        .ancestors()
        .take_while(|p| !p.as_os_str().is_empty() && Some(*p) != stop)
        .collect();
    for part in parts.into_iter().rev() {
        match fs::symlink_metadata(part) {
            Ok(meta) if is_link_metadata(&meta) => {
                return Err(ScopeError::LinkedPath(part.to_path_buf()))
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(part, e)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scoped() -> (tempfile::TempDir, PathScope) {
        let tmp = tempfile::tempdir().unwrap();
        let scope = PathScope::new(tmp.path(), true).unwrap();
        (tmp, scope)
    }

    fn try_symlink(target: &Path, link: &Path, dir: bool) -> bool {
        #[cfg(unix)]
        let made = {
            let _ = dir;
            std::os::unix::fs::symlink(target, link)
        };
        #[cfg(windows)]
        let made = if dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        match made {
            Ok(()) => true,
            // Unprivileged Windows (no Developer Mode): ERROR_PRIVILEGE_NOT_HELD.
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(1314) => false,
            Err(e) => panic!("symlink {}: {e}", link.display()),
        }
    }

    #[test]
    fn unrestricted_returns_input_unchanged() {
        let scope = PathScope::unrestricted();
        assert_eq!(scope.root(), None);
        for raw in ["../foo", "."] {
            assert_eq!(scope.resolve(Path::new(raw), true).unwrap(), Path::new(raw));
        }
    }

    #[test]
    fn new_requires_directory_only_when_asked() {
        let (tmp, _) = scoped();
        let file = tmp.path().join("f.txt");
        fs::write(&file, b"x").unwrap();
        let err = PathScope::new(&file, true).unwrap_err();
        assert!(matches!(err, ScopeError::NotADirectory(_)), "{err}");
        assert_eq!(
            PathScope::new(&file, false).unwrap().raw_root(),
            Some(&*file)
        );
        let missing = PathScope::new(&tmp.path().join("missing"), false);
        assert!(matches!(missing, Err(ScopeError::Io { .. })));
    }

    #[test]
    fn resolve_bounds_paths_by_canonical_root() {
        let (_tmp, scope) = scoped();
        let root = scope.root().unwrap();
        fs::write(root.join("a.txt"), b"x").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        let resolve = |raw: &str, reject: bool| scope.resolve(Path::new(raw), reject);
        assert_eq!(resolve("a.txt", true).unwrap(), root.join("a.txt"));
        let raw_abs = scope.raw_root().unwrap().join("a.txt");
        assert_eq!(scope.resolve(&raw_abs, true).unwrap(), root.join("a.txt"));
        let nested = root.join("new").join("deeper").join("x.docx");
        assert_eq!(resolve("new/deeper/x.docx", true).unwrap(), nested);
        assert_eq!(resolve("sub/../ok", false).unwrap(), root.join("ok"));
        assert!(matches!(
            resolve("sub/../ok", true),
            Err(ScopeError::ParentTraversal)
        ));
        for reject in [false, true] {
            let err = resolve("../outside", reject).unwrap_err();
            assert!(matches!(err, ScopeError::OutsideRoot), "{err}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn resolve_bounds_rooted_and_drive_relative_windows_paths() {
        let (_tmp, scope) = scoped();
        // The canonical root is `\\?\X:\...`; reuse its drive letter.
        let drive = &scope.root().unwrap().to_str().unwrap()[4..6];
        for raw in [r"\outside".to_string(), format!("{drive}outside")] {
            let err = scope.resolve(Path::new(&raw), false).unwrap_err();
            assert!(matches!(err, ScopeError::OutsideRoot), "{raw}: {err}");
        }
    }

    #[test]
    fn separators_and_parent_components() {
        assert!(ends_with_separator(Path::new("a/b/")));
        assert!(!ends_with_separator(Path::new("a/b")));
        let stripped = strip_trailing_separators(Path::new("a/b/"));
        assert!(!ends_with_separator(&stripped));
        assert_eq!(stripped, Path::new("a").join("b"));
        assert!(has_parent_dir(Path::new("a/../b")));
        assert!(!has_parent_dir(Path::new("a/..b")));
    }

    #[test]
    fn check_unlinked_rejects_links_below_stop_at() {
        let (_tmp, scope) = scoped();
        let root = scope.root().unwrap();
        let file = root.join("real.txt");
        fs::write(&file, b"x").unwrap();
        assert!(!is_link_metadata(&fs::symlink_metadata(&file).unwrap()));
        check_unlinked(&file, None).unwrap();
        check_unlinked(&root.join("missing/deeper/"), Some(root)).unwrap();

        let alias = root.join("alias");
        if !try_symlink(root, &alias, true) {
            return;
        }
        assert!(is_link_metadata(&fs::symlink_metadata(&alias).unwrap()));
        check_unlinked(&alias.join("real.txt"), Some(&alias)).unwrap();
        let err = check_unlinked(&alias.join("real.txt"), Some(root)).unwrap_err();
        assert!(
            matches!(&err, ScopeError::LinkedPath(p) if *p == alias),
            "{err}"
        );
        let slash = check_unlinked(&root.join("alias/"), Some(root));
        assert!(matches!(slash, Err(ScopeError::LinkedPath(_))));
        // resolve follows in-root aliases; apps that forbid links call check_unlinked.
        assert_eq!(
            scope.resolve(Path::new("alias/real.txt"), true).unwrap(),
            file
        );

        let dangling = root.join("dangling");
        assert!(try_symlink(&root.join("nowhere"), &dangling, true));
        let err = check_unlinked(&dangling, Some(root)).unwrap_err();
        assert!(matches!(err, ScopeError::LinkedPath(_)), "{err}");
        let err = scope.resolve(Path::new("dangling/x"), false).unwrap_err();
        assert!(matches!(err, ScopeError::Io { .. }), "{err}");
    }
}
