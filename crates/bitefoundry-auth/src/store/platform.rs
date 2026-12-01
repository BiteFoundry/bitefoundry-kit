//! Platform-specific keyring guards (Linux 800ms timeout + D-Bus probe, Windows 2,500B blob cap)
//! and atomic `0600` credential file persistence.

use std::{
    fs,
    io::Write,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[cfg(target_os = "linux")]
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;

/// Maximum serialized payload size (in bytes) written to Windows Credential Manager before
/// falling back to the `0600` credential file. Windows CredWrite enforces a ~2,560-byte blob cap.
pub const WINDOWS_CRED_MAX_BYTES: usize = 2500;

#[cfg(target_os = "linux")]
const LINUX_KEYRING_TIMEOUT: Duration = Duration::from_millis(800);

/// Process-wide latch set when D-Bus Secret Service fails or times out on Linux so subsequent
/// calls immediately fall back to the `0600` file without blocking again.
static KEYRING_RUNTIME_FAILED: AtomicBool = AtomicBool::new(false);

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn should_bypass_keyring_for_size(is_windows: bool, payload_bytes: usize) -> bool {
    is_windows && payload_bytes > WINDOWS_CRED_MAX_BYTES
}

pub(super) fn platform_keyring_available() -> bool {
    if KEYRING_RUNTIME_FAILED.load(Ordering::Relaxed) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        if !linux_secret_service_likely_available() {
            return false;
        }
    }
    true
}

pub(super) fn read_keyring_raw(service: &str, account: &str) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let service_owned = service.to_string();
        let account_owned = account.to_string();
        match run_linux_keyring_op(move || {
            let entry = keyring::Entry::new(&service_owned, &account_owned)?;
            entry.get_password()
        }) {
            Some(Ok(secret)) => Some(secret),
            _ => None,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let entry = keyring::Entry::new(service, account).ok()?;
        entry.get_password().ok()
    }
}

pub(super) fn write_keyring_raw(service: &str, account: &str, secret: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        let service_owned = service.to_string();
        let account_owned = account.to_string();
        let secret_owned = secret.to_string();
        matches!(
            run_linux_keyring_op(move || {
                let entry = keyring::Entry::new(&service_owned, &account_owned)?;
                entry.set_password(&secret_owned)
            }),
            Some(Ok(()))
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        keyring::Entry::new(service, account)
            .and_then(|entry| entry.set_password(secret))
            .is_ok()
    }
}

pub(super) fn delete_keyring_raw(service: &str, account: &str) {
    #[cfg(target_os = "linux")]
    {
        let service_owned = service.to_string();
        let account_owned = account.to_string();
        let _ = run_linux_keyring_op(move || {
            let entry = keyring::Entry::new(&service_owned, &account_owned)?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(e),
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        if let Ok(entry) = keyring::Entry::new(service, account) {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_secret_service_likely_available_with<F>(
    dbus_addr: Option<&str>,
    runtime_failed: bool,
    path_exists: F,
) -> bool
where
    F: Fn(&Path) -> bool,
{
    if runtime_failed {
        return false;
    }
    let Some(raw) = dbus_addr.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };

    for segment in raw.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(params) = segment.strip_prefix("unix:") {
            let mut socket_path: Option<&str> = None;
            for kv in params.split(',') {
                if let Some(p) = kv.trim().strip_prefix("path=") {
                    socket_path = Some(p.trim());
                    break;
                }
            }
            match socket_path {
                Some(p) if !p.is_empty() && path_exists(Path::new(p)) => return true,
                Some(_) => continue,
                None => return true,
            }
        } else {
            return true;
        }
    }

    false
}

#[cfg(target_os = "linux")]
fn linux_secret_service_likely_available() -> bool {
    let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    linux_secret_service_likely_available_with(
        addr.as_deref(),
        KEYRING_RUNTIME_FAILED.load(Ordering::Relaxed),
        |p| p.exists(),
    )
}

#[cfg(target_os = "linux")]
fn run_linux_keyring_op<T, F>(op: F) -> Option<std::result::Result<T, keyring::Error>>
where
    T: Send + 'static,
    F: FnOnce() -> std::result::Result<T, keyring::Error> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("bitefoundry-keyring".to_string())
        .spawn(move || {
            let _ = tx.send(op());
        })
        .is_err()
    {
        KEYRING_RUNTIME_FAILED.store(true, Ordering::Relaxed);
        return None;
    }

    match rx.recv_timeout(LINUX_KEYRING_TIMEOUT) {
        Ok(Ok(val)) => Some(Ok(val)),
        Ok(Err(err)) => {
            if !matches!(err, keyring::Error::NoEntry) {
                KEYRING_RUNTIME_FAILED.store(true, Ordering::Relaxed);
            }
            Some(Err(err))
        }
        Err(_) => {
            KEYRING_RUNTIME_FAILED.store(true, Ordering::Relaxed);
            None
        }
    }
}

pub(super) fn load_json_file<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read credential file: {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let parsed: T = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse credential file: {}", path.display()))?;
    Ok(Some(parsed))
}

pub(super) fn remove_file_if_exists(path: &Path) -> Result<()> {
    if path.exists() {
        fs::remove_file(path)
            .with_context(|| format!("Failed to delete credential file: {}", path.display()))?;
    }
    Ok(())
}

/// Atomically writes sensitive bytes to `path` via a unique sibling temp file (`create_new(true)`),
/// flushing before rename, rejecting symlinks/directories, and enforcing `0o600` permissions on Unix.
pub fn write_atomic_0600(path: &Path, data: &[u8]) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            bail!(
                "Refusing to write sensitive file through symlink: {}",
                path.display()
            );
        }
        Ok(meta) if meta.is_dir() => {
            bail!("Refusing to overwrite directory: {}", path.display());
        }
        _ => {}
    }

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "Failed to create credential directory: {}",
                parent.display()
            )
        })?;
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("credentials");
    let pid = std::process::id();
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{pid}.{seq}.tmp"));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> Result<()> {
        let mut file = opts
            .open(&tmp)
            .with_context(|| format!("Failed to create temp file: {}", tmp.display()))?;
        file.write_all(data)
            .with_context(|| format!("Failed to write temp file: {}", tmp.display()))?;
        file.flush()
            .with_context(|| format!("Failed to flush temp file: {}", tmp.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(rename_err) = fs::rename(&tmp, path) {
        if let Err(replace_err) =
            replace_existing_with_backup(&tmp, path, parent, name, pid, seq, rename_err)
        {
            let _ = fs::remove_file(&tmp);
            return Err(replace_err);
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn replace_existing_with_backup(
    tmp: &Path,
    path: &Path,
    parent: &Path,
    name: &str,
    pid: u32,
    seq: u64,
    original_err: std::io::Error,
) -> Result<()> {
    if path.symlink_metadata().is_err() {
        return Err(original_err)
            .with_context(|| format!("Failed to save file: {}", path.display()));
    }
    let backup = parent.join(format!(".{name}.{pid}.{seq}.bak"));
    fs::rename(path, &backup)
        .with_context(|| format!("Failed to back up existing file: {}", path.display()))?;
    match fs::rename(tmp, path) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(err) => {
            let _ = fs::rename(&backup, path);
            Err(err).with_context(|| format!("Atomic file save failed: {}", path.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_dbus_probe_prevents_headless_hang() {
        assert!(!linux_secret_service_likely_available_with(
            None,
            false,
            |_| true
        ));
        assert!(!linux_secret_service_likely_available_with(
            Some("unix:path=/run/user/1000/bus"),
            true,
            |_| true
        ));
        assert!(!linux_secret_service_likely_available_with(
            Some("unix:path=/run/user/1000/missing"),
            false,
            |_| false
        ));
        assert!(linux_secret_service_likely_available_with(
            Some("unix:path=/run/user/1000/bus"),
            false,
            |p| p == Path::new("/run/user/1000/bus")
        ));
        assert!(linux_secret_service_likely_available_with(
            Some("unix:abstract=/tmp/dbus-abc"),
            false,
            |_| false
        ));
    }
}
