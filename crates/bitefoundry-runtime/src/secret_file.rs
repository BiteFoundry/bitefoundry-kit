//! Owner-only (`0600`) state files shared by the `daemon` and `studio-watch` features: atomic
//! writes, cleanup limited to files this process still owns, and short path hashes for file names.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

use anyhow::{anyhow, Context, Result};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::util::{canonicalize_existing_ancestor, constant_time_eq, hex_encode};

/// Computes a stable 12-character hex hash of `dir` after canonicalizing its existing ancestor.
pub fn dir_short_hash(dir: &Path) -> String {
    let canonical = canonicalize_existing_ancestor(dir);
    let mut hasher = Sha256::new();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hasher.update(canonical.as_os_str().as_bytes());
    }
    #[cfg(not(unix))]
    {
        hasher.update(canonical.to_string_lossy().as_bytes());
    }
    let digest = hex_encode(hasher.finalize());
    digest[..12].to_string()
}

/// Ensures the parent directory of `path` exists.
pub fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory: {}", parent.display()))?;
    }
    Ok(())
}

/// Atomically writes secret daemon metadata (such as `daemon.json` containing the IPC token)
/// using a PID-suffixed temp file, `sync_all()`, `0o600` mode on Unix, and atomic rename with
/// Windows overwrite fallback.
pub fn write_secret_file_atomic(path: &Path, data: &[u8]) -> Result<()> {
    ensure_parent(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Invalid state file path: {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("daemon.json");
    let tmp = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("Failed to create temporary state file: {}", tmp.display()))?;
        file.write_all(data)
            .with_context(|| format!("Failed to write temporary state file: {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("Failed to sync temporary state file: {}", tmp.display()))?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!("Failed to set permissions on state file: {}", tmp.display())
        })?;
    }

    #[cfg(not(unix))]
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .with_context(|| format!("Failed to create temporary state file: {}", tmp.display()))?;
        file.write_all(data)
            .with_context(|| format!("Failed to write temporary state file: {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("Failed to sync temporary state file: {}", tmp.display()))?;
    }

    if let Err(err) = fs::rename(&tmp, path) {
        if path.exists() {
            fs::remove_file(path).with_context(|| {
                format!("Failed to replace existing state file: {}", path.display())
            })?;
            fs::rename(&tmp, path).with_context(|| {
                format!("Failed to atomically save state file: {}", path.display())
            })?;
        } else {
            let _ = fs::remove_file(&tmp);
            return Err(err)
                .with_context(|| format!("Failed to save state file: {}", path.display()));
        }
    }
    Ok(())
}

/// Removes the JSON state file at `path` only if the secret (or instance id) read from it by
/// `extract_secret` still equals `our_secret`, compared in constant time.
pub fn cleanup_owned_state_file<T, F>(path: &Path, our_secret: &str, extract_secret: F)
where
    T: DeserializeOwned,
    F: FnOnce(&T) -> &str,
{
    if let Ok(raw) = fs::read(path) {
        if let Ok(info) = serde_json::from_slice::<T>(&raw) {
            if constant_time_eq(extract_secret(&info).as_bytes(), our_secret.as_bytes()) {
                let _ = fs::remove_file(path);
            }
        }
    }
}
