//! Small shared utilities used across BiteFoundry runtime modules.

use std::{
    borrow::Cow,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::safe_text::{split_short_extension, trim_filename_end, MAX_FILENAME_BYTES};

static ATOMIC_CONFIG_SEQ: AtomicU64 = AtomicU64::new(0);

/// Encodes `bytes` as lowercase hexadecimal without external crate dependencies.
pub fn hex_encode(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let input = bytes.as_ref();
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Constant-time equality comparison for fixed-length secrets such as IPC tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Strips the Windows extended-length verbatim path prefix (`\\?\` or `\\?\UNC\`)
/// when present, returning `Cow::Borrowed` if untouched.
pub fn strip_verbatim_prefix(path: &str) -> Cow<'_, str> {
    if let Some(unc_rest) = path.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(format!(r"\\{unc_rest}"));
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(path)
}

/// Canonicalizes the deepest existing ancestor of `path` and re-appends any non-existent
/// trailing components. Useful for hashing a config/data directory consistently even before
/// it has been created on disk.
pub fn canonicalize_existing_ancestor(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut cur = abs.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for comp in tail.into_iter().rev() {
                out.push(comp);
            }
            return out;
        }
        match (cur.file_name(), cur.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name.to_os_string());
                cur = parent;
            }
            _ => return abs,
        }
    }
}

/// Atomically writes a non-secret configuration file (`config.toml`, etc.) using a sibling
/// temporary file, `sync_all`, and rename.
///
/// If `path` is a symlink to an existing regular file (for example dotfiles managed by `stow` or
/// `chezmoi`), the link target is resolved and replaced atomically so the symlink itself stays
/// intact. Broken/dangling symlinks and symlinks pointing to directories are rejected.
///
/// For credentials and other secret files, use `bitefoundry_auth::write_atomic_0600` instead,
/// which refuses symlinks outright and enforces `0600` permissions on Unix.
pub fn write_atomic_config(path: &Path, data: &[u8]) -> io::Result<()> {
    let target: Cow<'_, Path> = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let resolved = fs::canonicalize(path).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "Refusing to write config through broken symlink {}: {err}",
                        path.display()
                    ),
                )
            })?;
            if fs::metadata(&resolved)?.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "Refusing to overwrite directory through symlink: {} -> {}",
                        path.display(),
                        resolved.display()
                    ),
                ));
            }
            Cow::Owned(resolved)
        }
        Ok(meta) if meta.is_dir() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Refusing to overwrite directory: {}", path.display()),
            ));
        }
        Ok(_) => Cow::Borrowed(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Cow::Borrowed(path),
        Err(err) => return Err(err),
    };

    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let seq = ATOMIC_CONFIG_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, target.as_ref()) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    Ok(())
}

/// Writes a sibling temporary file, syncs it, and atomically replaces a regular file.
/// Refuses existing symlinks in the supplied path, including Windows reparse points.
/// Callers must control the parent directories throughout the write.
pub fn write_atomic_no_follow(path: &Path, data: &[u8]) -> io::Result<()> {
    let ancestors: Vec<_> = path
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    for component in ancestors.into_iter().rev() {
        let meta = match fs::symlink_metadata(component) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if component == path {
                    break;
                }
                match fs::create_dir(component) {
                    Ok(()) => continue,
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        fs::symlink_metadata(component)?
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(err) => return Err(err),
        };
        #[cfg(windows)]
        let is_link = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        };
        #[cfg(not(windows))]
        let is_link = meta.file_type().is_symlink();
        if is_link || (component == path && !meta.is_file()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "refusing linked or non-regular destination: {}",
                    component.display()
                ),
            ));
        }
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    let (file, tmp_path) = tmp.keep().map_err(|err| err.error)?;
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Creates a new file named `safe_name` in `dir` without replacing an existing one, trying
/// `stem-1.ext`, `stem-2.ext`, ... while the name is taken (`note` becomes `note-1`, `.env`
/// becomes `.env-1`). The stem is shortened on a UTF-8 boundary so the counter and a short
/// extension stay within [`MAX_FILENAME_BYTES`].
///
/// `safe_name` must be a single file name such as one returned by
/// [`crate::safe_text::sanitize_filename`]: empty names, `.`, `..` and paths fail with
/// [`io::ErrorKind::InvalidInput`]. Other errors, such as a missing `dir`, are returned as is.
pub fn create_unique_file(dir: &Path, safe_name: &str) -> io::Result<(PathBuf, fs::File)> {
    let mut components = Path::new(safe_name).components();
    let single_leaf = matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
        && !safe_name.contains(['/', '\\']);
    if !single_leaf {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("expected a single file name, got {safe_name:?}"),
        ));
    }
    let (stem, ext) = split_short_extension(safe_name);
    let mut candidate = safe_name.to_string();
    let mut counter: u64 = 0;
    loop {
        let path = dir.join(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        counter += 1;
        let suffix = format!("-{counter}");
        let budget = MAX_FILENAME_BYTES.saturating_sub(suffix.len() + ext.len());
        // The stem is always followed by `-N`, so a shortened stem cannot form a reserved name.
        let stem = trim_filename_end(&stem[..stem.floor_char_boundary(budget)]);
        candidate = format!("{stem}{suffix}{ext}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_encode_formats_lowercase() {
        assert_eq!(hex_encode([]), "");
        assert_eq!(hex_encode([0x00, 0x0a, 0xfe, 0x5c]), "000afe5c");
    }

    #[test]
    fn constant_time_eq_handles_equal_different_and_mismatched_lengths() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"short", b"longer"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn strip_verbatim_prefix_handles_local_and_unc() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Users\me"), r"C:\Users\me");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\file.txt"),
            r"\\server\share\file.txt"
        );
        let plain = "/home/user/.config/app";
        let res = strip_verbatim_prefix(plain);
        assert!(matches!(res, Cow::Borrowed(_)));
        assert_eq!(res.as_ref(), plain);
    }

    #[test]
    fn canonicalize_existing_ancestor_handles_nonexistent_leaf() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("does-not-exist").join("leaf");
        let resolved = canonicalize_existing_ancestor(&nested);
        let expected = fs::canonicalize(tmp.path())
            .unwrap()
            .join("does-not-exist")
            .join("leaf");
        assert_eq!(resolved, expected);
    }

    fn try_symlink_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_file(target, link) {
                Ok(()) => true,
                Err(err) if err.raw_os_error() == Some(1314) => false,
                Err(err) => panic!("unexpected symlink_file error: {err}"),
            }
        }
    }

    fn try_symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_dir(target, link) {
                Ok(()) => true,
                Err(err) if err.raw_os_error() == Some(1314) => false,
                Err(err) => panic!("unexpected symlink_dir error: {err}"),
            }
        }
    }

    #[test]
    fn no_follow_creates_and_replaces_files_and_rejects_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("new").join("note");
        write_atomic_no_follow(&file, b"one").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"one");
        write_atomic_no_follow(&file, b"two").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"two");
        assert!(write_atomic_no_follow(&root, b"no").is_err());
    }

    #[test]
    fn write_atomic_no_follow_replaces_file_held_open() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?.join("note");
        fs::write(&path, b"initial")?;
        let reader = fs::File::open(&path)?;
        write_atomic_no_follow(&path, b"updated")?;
        drop(reader);
        assert_eq!(fs::read(&path)?, b"updated");
        Ok(())
    }

    #[test]
    fn no_follow_rejects_linked_leaf_and_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("original");
        fs::write(&file, b"original").unwrap();
        let link = root.join("link");
        if !try_symlink_file(&file, &link) {
            return;
        }
        assert!(write_atomic_no_follow(&link, b"no").is_err());
        assert_eq!(fs::read(&file).unwrap(), b"original");
        fs::remove_file(&file).unwrap();
        assert!(write_atomic_no_follow(&link, b"no").is_err());
        assert!(!file.exists());

        let dir_link = root.join("linked_dir");
        assert!(try_symlink_dir(&root, &dir_link));
        assert!(write_atomic_no_follow(&dir_link.join("new").join("note"), b"no").is_err());
        assert!(!root.join("new").exists());
    }

    #[test]
    fn write_atomic_config_writes_plain_and_preserves_valid_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("nested").join("config.toml");
        write_atomic_config(&plain, b"theme = \"dark\"\n").unwrap();
        assert_eq!(fs::read_to_string(&plain).unwrap(), "theme = \"dark\"\n");
        write_atomic_config(&plain, b"theme = \"light\"\n").unwrap();
        assert_eq!(fs::read_to_string(&plain).unwrap(), "theme = \"light\"\n");

        let dotfiles = tmp.path().join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        let real_cfg = dotfiles.join("config.toml");
        fs::write(&real_cfg, b"theme = \"old\"\n").unwrap();

        let cfg_dir = tmp.path().join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();
        let link = cfg_dir.join("config.toml");
        if !try_symlink_file(Path::new("../dotfiles/config.toml"), &link) {
            return;
        }

        write_atomic_config(&link, b"theme = \"catppuccin\"\n").unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_to_string(&real_cfg).unwrap(),
            "theme = \"catppuccin\"\n"
        );

        let dangling = cfg_dir.join("broken.toml");
        assert!(try_symlink_file(&dotfiles.join("missing.toml"), &dangling));
        let err = write_atomic_config(&dangling, b"x = 1\n").unwrap_err();
        assert!(err.to_string().contains("broken symlink"), "{err}");

        let dir_link = cfg_dir.join("dir_link");
        if try_symlink_dir(&dotfiles, &dir_link) {
            let err = write_atomic_config(&dir_link, b"x = 1\n").unwrap_err();
            assert!(err.to_string().contains("directory"), "{err}");
        }
    }

    fn leaf_name(path: &Path) -> String {
        path.file_name().unwrap().to_str().unwrap().to_string()
    }

    #[test]
    fn create_unique_file_rejects_non_leaf_names() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["", ".", "..", "a/b", "a\\b", "../escape.txt"] {
            let err = create_unique_file(tmp.path(), name).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{name:?}");
        }
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn create_unique_file_reports_missing_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let err = create_unique_file(&tmp.path().join("missing"), "note.txt").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn create_unique_file_numbers_collisions_without_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("report.txt"), b"keep").unwrap();
        let names: Vec<String> = ["report.txt", "report.txt", "note", "note", ".env", ".env"]
            .iter()
            .map(|name| leaf_name(&create_unique_file(tmp.path(), name).unwrap().0))
            .collect();
        assert_eq!(
            names,
            [
                "report-1.txt",
                "report-2.txt",
                "note",
                "note-1",
                ".env",
                ".env-1"
            ]
        );
        assert_eq!(fs::read(tmp.path().join("report.txt")).unwrap(), b"keep");

        let (path, mut file) = create_unique_file(tmp.path(), "report.txt").unwrap();
        file.write_all(b"new").unwrap();
        drop(file);
        assert_eq!(fs::read(path).unwrap(), b"new");
    }

    #[test]
    fn create_unique_file_keeps_counter_within_max_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let name = format!("{}.txt", "a".repeat(196));
        assert_eq!(name.len(), MAX_FILENAME_BYTES);
        let names: Vec<String> = (0..11)
            .map(|_| leaf_name(&create_unique_file(tmp.path(), &name).unwrap().0))
            .collect();
        assert!(
            names.iter().all(|n| n.len() <= MAX_FILENAME_BYTES),
            "{names:?}"
        );
        assert_eq!(names[9], format!("{}-9.txt", "a".repeat(194)));
        assert_eq!(names[10], format!("{}-10.txt", "a".repeat(193)));

        let korean = format!("a{}.md", "가".repeat(65));
        assert_eq!(korean.len(), 199);
        create_unique_file(tmp.path(), &korean).unwrap();
        let (path, _) = create_unique_file(tmp.path(), &korean).unwrap();
        assert_eq!(leaf_name(&path), format!("a{}-1.md", "가".repeat(64)));
    }

    #[test]
    fn create_unique_file_concurrent_callers_get_distinct_files() {
        let tmp = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(8);
        let paths: Vec<PathBuf> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        create_unique_file(tmp.path(), "race.txt").unwrap().0
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), 8);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 8);
    }
}
