//! Detached background process spawning, shutdown wait helpers, and attached-client guards.

use std::{
    ffi::OsStr,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

/// Default timeout while waiting for a newly spawned daemon to come online.
pub const DEFAULT_STARTUP_WAIT_TIMEOUT: Duration = Duration::from_secs(3);
/// Default poll interval while waiting for a newly spawned daemon to come online.
pub const DEFAULT_STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(60);
/// Default timeout while waiting for a stopping daemon to remove its state file.
pub const DEFAULT_STOP_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Default poll interval while waiting for a stopping daemon to remove its state file.
pub const DEFAULT_STOP_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// Configures `cmd` to run detached in the background with null stdio and, on Windows,
/// `CREATE_NO_WINDOW | DETACHED_PROCESS`.
pub fn configure_detached_command(cmd: &mut Command) {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
}

/// Spawns `program` with `args` detached in the background.
pub fn spawn_detached<I, S>(program: &Path, args: I) -> Result<Child>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args);
    configure_detached_command(&mut cmd);
    cmd.spawn()
        .with_context(|| format!("Failed to spawn detached process: {}", program.display()))
}

/// Spawns the current executable (`std::env::current_exe()`) detached with `args`
/// (e.g. `["daemon", "run"]`).
pub fn spawn_detached_self<I, S>(args: I) -> Result<Child>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let exe = std::env::current_exe().context("Failed to determine current executable path")?;
    spawn_detached(&exe, args)
}

/// Waits until `path` no longer exists on disk or `timeout` elapses.
/// Returns `true` if the file was removed before the deadline.
pub async fn wait_for_file_removal(
    path: &Path,
    timeout: Duration,
    poll_interval: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !path.exists() {
            return true;
        }
        tokio::time::sleep(poll_interval).await;
    }
    !path.exists()
}

/// RAII guard tracking the count of attached IPC clients and invoking an optional callback when
/// the last client disconnects.
pub struct AttachedClientGuard<F: FnOnce() = fn()> {
    counter: Arc<AtomicUsize>,
    on_last_disconnect: Option<F>,
}

impl AttachedClientGuard<fn()> {
    /// Increments `counter` and decrements it on drop with no extra callback.
    pub fn acquire(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self {
            counter: Arc::clone(counter),
            on_last_disconnect: None,
        }
    }
}

impl<F: FnOnce()> AttachedClientGuard<F> {
    /// Increments `counter` and invokes `on_last_disconnect` when the count drops back to zero.
    pub fn acquire_with_callback(counter: &Arc<AtomicUsize>, on_last_disconnect: F) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self {
            counter: Arc::clone(counter),
            on_last_disconnect: Some(on_last_disconnect),
        }
    }
}

impl<F: FnOnce()> Drop for AttachedClientGuard<F> {
    fn drop(&mut self) {
        if self.counter.fetch_sub(1, Ordering::SeqCst) == 1 {
            if let Some(cb) = self.on_last_disconnect.take() {
                cb();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn attached_client_guard_tracks_count_and_runs_last_disconnect_callback() {
        let counter = Arc::new(AtomicUsize::new(0));
        let callback_fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&callback_fired);

        let g1 = AttachedClientGuard::acquire_with_callback(&counter, move || {
            flag.store(true, Ordering::SeqCst);
        });
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        let g2 = AttachedClientGuard::acquire(&counter);
        assert_eq!(counter.load(Ordering::SeqCst), 2);

        drop(g2);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        assert!(!callback_fired.load(Ordering::SeqCst));

        drop(g1);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert!(callback_fired.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn wait_for_file_removal_detects_deletion_and_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("state.json");
        std::fs::write(&file, b"{}").unwrap();

        let file_clone = file.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = std::fs::remove_file(file_clone);
        });
        assert!(
            wait_for_file_removal(&file, Duration::from_millis(500), Duration::from_millis(10))
                .await
        );

        let stuck = tmp.path().join("stuck.json");
        std::fs::write(&stuck, b"{}").unwrap();
        assert!(
            !wait_for_file_removal(&stuck, Duration::from_millis(40), Duration::from_millis(10))
                .await
        );
    }
}
