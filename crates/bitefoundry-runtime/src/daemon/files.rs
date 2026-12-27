//! Daemon file paths, atomic startup lockfile, `0600` secret state persistence, and cleanup.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{anyhow, Context, Result};
use rand::RngCore;
use serde::de::DeserializeOwned;

pub use crate::secret_file::{ensure_parent, write_secret_file_atomic};
use crate::util::hex_encode;

/// Default age after which an existing startup lockfile is treated as stale.
pub const DEFAULT_LOCK_STALE_AGE: Duration = Duration::from_secs(5);
/// Default maximum time to wait while acquiring a daemon startup lockfile.
pub const DEFAULT_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(3);

/// Filesystem paths owned by a single-instance background daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonPaths {
    pub dir: PathBuf,
    pub state_file: PathBuf,
    pub lock_file: PathBuf,
}

impl DaemonPaths {
    /// Creates [`DaemonPaths`] with explicit state and lock filenames inside `dir`.
    pub fn new(dir: impl Into<PathBuf>, state_file_name: &str, lock_file_name: &str) -> Self {
        let dir = dir.into();
        let state_file = dir.join(state_file_name);
        let lock_file = dir.join(lock_file_name);
        Self {
            dir,
            state_file,
            lock_file,
        }
    }

    /// Creates [`DaemonPaths`] using `<prefix>-daemon.json` and `<prefix>-daemon.lock`, or
    /// `daemon.json` / `daemon.lock` when `prefix` is empty.
    pub fn prefixed(dir: impl Into<PathBuf>, prefix: &str) -> Self {
        let trimmed = prefix.trim();
        if trimmed.is_empty() {
            Self::new(dir, "daemon.json", "daemon.lock")
        } else {
            Self::new(
                dir,
                &format!("{trimmed}-daemon.json"),
                &format!("{trimmed}-daemon.lock"),
            )
        }
    }
}

/// Generates a 256-bit cryptographically random hex-encoded IPC authentication secret.
pub fn generate_ipc_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex_encode(bytes)
}

/// Returns `true` when two optional account/profile scopes are compatible (i.e. equal when both
/// are present and non-empty, or compatible when either side is unknown).
pub fn is_scope_compatible(expected: Option<&str>, actual: Option<&str>) -> bool {
    match (
        expected.map(str::trim).filter(|s| !s.is_empty()),
        actual.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(exp), Some(act)) => exp == act,
        _ => true,
    }
}

/// Reads and deserializes a JSON state file. If the file exists but cannot be parsed, it is
/// removed automatically so corrupt state files do not permanently block startup.
pub fn read_json_or_clean<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read(path).ok()?;
    match serde_json::from_slice::<T>(&raw) {
        Ok(parsed) => Some(parsed),
        Err(_) => {
            let _ = fs::remove_file(path);
            None
        }
    }
}

/// Removes a stale state file and, on Unix, its associated Unix domain socket file if
/// `transport == Some("unix")`.
pub fn cleanup_stale_files(paths: &DaemonPaths, transport: Option<&str>, endpoint: Option<&str>) {
    let _ = fs::remove_file(&paths.state_file);
    #[cfg(unix)]
    if transport == Some("unix") {
        if let Some(ep) = endpoint.filter(|s| !s.is_empty()) {
            let _ = fs::remove_file(ep);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (transport, endpoint);
    }
}

/// Removes `paths.state_file` only if it still belongs to this daemon instance (verified in
/// constant time against `our_secret`), and removes `unix_socket_path` on Unix.
pub fn cleanup_owned_state_file<T, F>(
    paths: &DaemonPaths,
    our_secret: &str,
    extract_secret: F,
    unix_socket_path: Option<&Path>,
) where
    T: DeserializeOwned,
    F: FnOnce(&T) -> &str,
{
    crate::secret_file::cleanup_owned_state_file(&paths.state_file, our_secret, extract_secret);
    #[cfg(unix)]
    if let Some(path) = unix_socket_path {
        let _ = fs::remove_file(path);
    }
    #[cfg(not(unix))]
    let _ = unix_socket_path;
}

/// RAII single-instance startup lockfile guard backed by atomic `create_new` file creation.
///
/// Automatically clears stale locks older than `stale_age` and performs a single bounded
/// recovery attempt after `timeout` without spinning endlessly if the file cannot be removed.
#[derive(Debug)]
pub struct StartupLockGuard {
    path: PathBuf,
}

impl StartupLockGuard {
    /// Acquires the startup lock at `path` using [`DEFAULT_LOCK_ACQUIRE_TIMEOUT`] (3s) and
    /// [`DEFAULT_LOCK_STALE_AGE`] (5s).
    pub async fn acquire(path: &Path) -> Result<Self> {
        Self::acquire_with_timeouts(path, DEFAULT_LOCK_ACQUIRE_TIMEOUT, DEFAULT_LOCK_STALE_AGE)
            .await
    }

    /// Acquires the startup lock at `path` with custom acquisition timeout and stale lock age.
    pub async fn acquire_with_timeouts(
        path: &Path,
        timeout: Duration,
        stale_age: Duration,
    ) -> Result<Self> {
        ensure_parent(path)?;
        let deadline = Instant::now() + timeout;
        let unavailable = |err: &io::Error| {
            anyhow!(
                "Could not acquire daemon startup lock {}: another process holds it or it cannot be removed ({err}). Delete the file manually or retry.",
                path.display()
            )
        };
        let mut removed_after_deadline = false;
        loop {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self {
                        path: path.to_path_buf(),
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if removed_after_deadline {
                        return Err(unavailable(&err));
                    }
                    if let Ok(meta) = fs::metadata(path) {
                        if let Ok(modified) = meta.modified() {
                            if SystemTime::now()
                                .duration_since(modified)
                                .unwrap_or_default()
                                >= stale_age
                                && fs::remove_file(path).is_ok()
                            {
                                continue;
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        match fs::remove_file(path) {
                            Ok(()) => {}
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                            Err(err) => return Err(unavailable(&err)),
                        }
                        removed_after_deadline = true;
                        continue;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!(
                            "Failed to create daemon startup lock file: {}",
                            path.display()
                        )
                    });
                }
            }
        }
    }

    /// Returns the path of the held lockfile.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StartupLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct DummyState {
        secret: String,
    }

    #[test]
    fn daemon_paths_prefixed_and_unprefixed() {
        let p1 = DaemonPaths::prefixed("/tmp/cfg", "");
        assert_eq!(p1.state_file, PathBuf::from("/tmp/cfg").join("daemon.json"));
        assert_eq!(p1.lock_file, PathBuf::from("/tmp/cfg").join("daemon.lock"));

        let p2 = DaemonPaths::prefixed("/tmp/cfg", "atlassian");
        assert_eq!(
            p2.state_file,
            PathBuf::from("/tmp/cfg").join("atlassian-daemon.json")
        );
        assert_eq!(
            p2.lock_file,
            PathBuf::from("/tmp/cfg").join("atlassian-daemon.lock")
        );
    }

    #[test]
    fn scope_compatibility_handles_unknown_and_mismatch() {
        assert!(is_scope_compatible(Some("user-1"), Some("user-1")));
        assert!(!is_scope_compatible(Some("user-1"), Some("user-2")));
        assert!(is_scope_compatible(None, Some("user-1")));
        assert!(is_scope_compatible(Some("user-1"), None));
        assert!(is_scope_compatible(Some("  "), Some("user-1")));
    }

    #[test]
    fn atomic_secret_file_read_clean_and_owned_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = DaemonPaths::prefixed(tmp.path(), "demo");
        let secret = generate_ipc_secret();
        assert_eq!(secret.len(), 64);

        let payload = serde_json::to_vec(&DummyState {
            secret: secret.clone(),
        })
        .unwrap();
        write_secret_file_atomic(&paths.state_file, &payload).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&paths.state_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded: DummyState = read_json_or_clean(&paths.state_file).unwrap();
        assert_eq!(loaded.secret, secret);

        // Wrong secret must NOT delete the file.
        cleanup_owned_state_file::<DummyState, _>(&paths, "wrong", |s| &s.secret, None);
        assert!(paths.state_file.exists());

        // Matching secret deletes it.
        cleanup_owned_state_file::<DummyState, _>(&paths, &secret, |s| &s.secret, None);
        assert!(!paths.state_file.exists());

        // Corrupt JSON is cleaned automatically.
        fs::write(&paths.state_file, b"{corrupt").unwrap();
        assert!(read_json_or_clean::<DummyState>(&paths.state_file).is_none());
        assert!(!paths.state_file.exists());
    }

    #[tokio::test]
    async fn startup_lock_guard_acquires_cleans_on_drop_and_reclaims_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("demo.lock");

        {
            let guard = StartupLockGuard::acquire(&lock_path).await.unwrap();
            assert!(guard.path().exists());
        }
        assert!(!lock_path.exists());

        // Pre-existing lock reclaimed when stale_age == 0.
        fs::write(&lock_path, b"99999\n").unwrap();
        let guard = StartupLockGuard::acquire_with_timeouts(
            &lock_path,
            Duration::from_millis(200),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert!(guard.path().exists());
        drop(guard);
        assert!(!lock_path.exists());
    }
}
