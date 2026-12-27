//! Live external-change watching for the file open in a Studio TUI.
//!
//! [`LiveWatcher`] only says "the file may have changed"; it also fires for the app's own saves.
//! [`ExternalChangeTracker`] then compares the bytes on disk with the last loaded or saved bytes
//! to tell whether another program changed the file.
//!
//! Start the watcher before loading the file, so an edit made while it loads is still reported.
//!
//! ```
//! use bitefoundry_runtime::live_watch::ExternalChangeTracker;
//!
//! let dir = tempfile::tempdir().expect("tempdir");
//! let path = dir.path().join("note.txt");
//! std::fs::write(&path, "mine").expect("write");
//! let mut tracker = ExternalChangeTracker::new(&path, "mine");
//! assert!(!tracker.has_external_change());
//!
//! std::fs::write(&path, "theirs").expect("write");
//! assert!(tracker.has_external_change());
//!
//! tracker.keep_my_edits();
//! assert!(!tracker.has_external_change(), "this version was dismissed");
//! assert!(tracker.save_conflicts(), "saving would still overwrite it");
//! ```

use std::{
    fs, io, mem,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::watch::FileStamp;

/// How long events are collected after the first one before a change is reported.
pub const DEBOUNCE: Duration = Duration::from_millis(120);
/// [`FileStamp`] polling interval used when the OS file watcher cannot start.
pub const POLL_INTERVAL: Duration = Duration::from_millis(150);

enum Signal {
    Changed,
    Stop,
}

/// Background watcher for one file. Dropping it stops the background thread.
pub struct LiveWatcher {
    signals: Sender<Signal>,
    polling: bool,
}

impl LiveWatcher {
    /// Watches `path` and calls `on_change` on a background thread after each burst of changes.
    ///
    /// The parent directory is watched, so a save that renames a temporary file over `path` keeps
    /// being seen. If `path` is a symlink, both the link and the file it currently leads to are
    /// watched. Where the OS watcher cannot be used, the file's [`FileStamp`] is polled every
    /// [`POLL_INTERVAL`] instead. Fails only when the thread cannot be created.
    pub fn spawn(path: &Path, on_change: impl FnMut() + Send + 'static) -> io::Result<Self> {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let (signals, received) = mpsc::channel();
        let mut watches = Watches {
            path: path.clone(),
            active: Vec::new(),
            signals: signals.clone(),
        };
        let polling = watches.refresh().is_err();
        let stamp = FileStamp::capture(&path);
        thread::Builder::new()
            .name("live-watch".to_string())
            .spawn(move || {
                if polling {
                    drop(watches);
                    poll_stamps(&received, &path, stamp, on_change);
                } else {
                    report_events(&received, watches, on_change);
                }
            })?;
        Ok(Self { signals, polling })
    }

    /// Whether the OS watcher could not start and the file is being polled.
    pub fn is_polling(&self) -> bool {
        self.polling
    }
}

impl Drop for LiveWatcher {
    /// Signals the thread without joining it: `on_change` may be waiting on the dropping thread.
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

/// OS watchers for `path` and, while it is a symlink, for everything it leads through.
struct Watches {
    path: PathBuf,
    active: Vec<(PathBuf, RecommendedWatcher)>,
    signals: Sender<Signal>,
}

impl Watches {
    /// Watches where the links lead now, and checks again afterwards in case one was replaced
    /// before its watcher started. Watchers that are still needed keep running.
    fn refresh(&mut self) -> notify::Result<()> {
        loop {
            let chain = link_chain(&self.path)?;
            if self.active.iter().map(|(path, _)| path).eq(&chain) {
                return Ok(());
            }
            let mut old = mem::take(&mut self.active);
            for path in chain {
                let watcher = match old.iter().position(|(watched, _)| *watched == path) {
                    Some(index) => old.swap_remove(index).1,
                    None => watch_parent(&path, self.signals.clone())?,
                };
                self.active.push((path, watcher));
            }
        }
    }
}

/// `path` itself, then each symlink target up to the final file, which may not exist.
fn link_chain(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut chain = Vec::new();
    let mut next = path.to_path_buf();
    loop {
        let (Some(dir), Some(name)) = (next.parent(), next.file_name()) else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let dir = fs::canonicalize(dir)?;
        let entry = dir.join(name);
        if chain.contains(&entry) {
            return Ok(chain); // a link cycle
        }
        let target = fs::read_link(&entry);
        chain.push(entry);
        match target {
            Ok(target) => next = dir.join(target),
            Err(_) => return Ok(chain),
        }
    }
}

fn watch_parent(path: &Path, signals: Sender<Signal>) -> notify::Result<RecommendedWatcher> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(notify::Error::path_not_found());
    };
    let name = name.to_os_string();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // Reads are skipped: the app reading the file back would otherwise report itself forever.
        let relevant = event.map_or(true, |event| {
            event.need_rescan()
                || (!event.kind.is_access()
                    && event.paths.iter().any(|p| p.file_name() == Some(&name)))
        });
        if relevant {
            let _ = signals.send(Signal::Changed);
        }
    })?;
    watcher.watch(parent, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

fn report_events(received: &Receiver<Signal>, mut watches: Watches, mut on_change: impl FnMut()) {
    while let Ok(Signal::Changed) = received.recv() {
        let until = Instant::now() + DEBOUNCE;
        loop {
            match received.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Signal::Changed) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        // Before reporting, so that edits made after the app reads the file are seen.
        if watches.refresh().is_err() {
            let stamp = FileStamp::capture(&watches.path);
            on_change();
            return poll_stamps(received, &watches.path, stamp, on_change);
        }
        on_change();
    }
}

fn poll_stamps(
    received: &Receiver<Signal>,
    path: &Path,
    mut last: Option<FileStamp>,
    mut on_change: impl FnMut(),
) {
    while let Ok(Signal::Changed) | Err(RecvTimeoutError::Timeout) =
        received.recv_timeout(POLL_INTERVAL)
    {
        let now = FileStamp::capture(path);
        if now.is_some() && now != last {
            last = now;
            on_change();
        }
    }
}

/// Tells external edits of a file apart from the app's own loads and saves by comparing bytes.
///
/// Two versions are remembered separately: the last loaded or saved bytes, which decide
/// [`save_conflicts`](Self::save_conflicts), and the external version the user chose to ignore with
/// [`keep_my_edits`](Self::keep_my_edits), which only silences
/// [`has_external_change`](Self::has_external_change) for that version.
#[derive(Debug, Clone)]
pub struct ExternalChangeTracker {
    path: PathBuf,
    saved: Vec<u8>,
    observed: Option<Vec<u8>>,
    ignored: Option<Vec<u8>>,
}

impl ExternalChangeTracker {
    /// Starts tracking `path`, whose content was just loaded or saved as `bytes`.
    pub fn new(path: impl Into<PathBuf>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            path: path.into(),
            saved: bytes.into(),
            observed: None,
            ignored: None,
        }
    }

    /// Call after every successful load, reload or save with the exact bytes read or written.
    pub fn record_loaded_or_saved_bytes(&mut self, bytes: impl Into<Vec<u8>>) {
        self.saved = bytes.into();
        self.observed = None;
        self.ignored = None;
    }

    /// Whether the file now holds an external version the user has not dismissed.
    ///
    /// Reads the whole file, so call it when [`LiveWatcher`] reports a change rather than on every
    /// frame. A file that is missing or cannot be read right now counts as unchanged.
    pub fn has_external_change(&mut self) -> bool {
        let now = fs::read(&self.path).ok();
        if now.is_some() && now != self.ignored {
            self.ignored = None; // the dismissed version is gone; its return is a new change
        }
        self.observed = now.filter(|now| *now != self.saved && self.ignored.as_ref() != Some(now));
        self.observed.is_some()
    }

    /// Dismisses the version last reported by [`has_external_change`](Self::has_external_change),
    /// until `has_external_change` sees other content in the file. Any other external version is
    /// reported again, and [`save_conflicts`](Self::save_conflicts) is unaffected.
    pub fn keep_my_edits(&mut self) {
        if let Some(observed) = self.observed.take() {
            self.ignored = Some(observed);
        }
    }

    /// Whether saving now would overwrite external content, including a dismissed version. A
    /// missing file is no conflict; one that exists but cannot be read is.
    pub fn save_conflicts(&self) -> bool {
        match FileStamp::capture(&self.path) {
            Some(stamp) if stamp.len != self.saved.len() as u64 => true,
            _ => match fs::read(&self.path) {
                Ok(now) => now != self.saved,
                Err(err) => err.kind() != io::ErrorKind::NotFound,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn watch(path: &Path) -> (LiveWatcher, Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let watcher = LiveWatcher::spawn(path, move || {
            let _ = tx.send(());
        })
        .unwrap();
        (watcher, rx)
    }

    fn replace(path: &Path, bytes: &str) {
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bytes).unwrap();
        fs::rename(&tmp, path).unwrap();
    }

    #[test]
    fn keeps_reporting_across_atomic_replacements_and_ignores_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one").unwrap();
        let (watcher, rx) = watch(&path);
        assert!(!watcher.is_polling());

        for version in ["two", "three", "four"] {
            replace(&path, version);
            rx.recv_timeout(WAIT).expect(version);
        }

        while rx.recv_timeout(DEBOUNCE * 3).is_ok() {}
        fs::write(dir.path().join("b.txt"), "other").unwrap();
        assert!(rx.recv_timeout(DEBOUNCE * 3).is_err());
    }

    #[test]
    fn a_burst_is_grouped_and_reading_back_is_not_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "0").unwrap();
        let (_watcher, rx) = watch(&path);
        for i in 0..100 {
            fs::write(&path, i.to_string()).unwrap();
        }
        rx.recv_timeout(WAIT).unwrap();
        let mut reports = 1;
        while rx.recv_timeout(DEBOUNCE * 3).is_ok() {
            reports += 1;
        }
        assert!(reports < 100);
        fs::read(&path).unwrap();
        assert!(rx.recv_timeout(DEBOUNCE * 3).is_err());
    }

    #[test]
    fn falls_back_to_polling_when_the_directory_cannot_be_watched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("later").join("a.txt");
        let (watcher, rx) = watch(&path);
        assert!(watcher.is_polling());

        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, "one").unwrap();
        rx.recv_timeout(WAIT).unwrap();
        while rx.recv_timeout(POLL_INTERVAL * 3).is_ok() {}
        replace(&path, "longer");
        rx.recv_timeout(WAIT).unwrap();
    }

    #[test]
    fn drop_stops_both_kinds_of_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one").unwrap();
        for target in [path, dir.path().join("missing").join("a.txt")] {
            let (watcher, rx) = watch(&target);
            drop(watcher);
            // The callback, and with it the sender, is dropped when the thread ends.
            assert_eq!(rx.recv_timeout(WAIT), Err(RecvTimeoutError::Disconnected));
        }
    }

    #[test]
    fn own_save_is_not_external_even_with_a_new_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one").unwrap();
        let mut tracker = ExternalChangeTracker::new(&path, "one");

        replace(&path, "mine");
        tracker.record_loaded_or_saved_bytes("mine");
        assert!(!tracker.has_external_change());
        assert!(!tracker.save_conflicts());

        replace(&path, "them");
        assert!(tracker.has_external_change(), "same length, other bytes");
        assert!(tracker.save_conflicts());
    }

    #[test]
    fn keep_dismisses_only_the_observed_version_and_not_the_save_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "v1").unwrap();
        let mut tracker = ExternalChangeTracker::new(&path, "v1");

        fs::write(&path, "v2").unwrap();
        assert!(tracker.has_external_change());
        // v3 lands after the banner showed v2, so keeping must not hide it.
        fs::write(&path, "v3").unwrap();
        tracker.keep_my_edits();
        assert!(tracker.has_external_change());
        tracker.keep_my_edits();
        assert!(!tracker.has_external_change());
        assert!(tracker.save_conflicts());

        fs::write(&path, "v4").unwrap();
        assert!(tracker.has_external_change());
        tracker.record_loaded_or_saved_bytes("v4");
        assert!(!tracker.has_external_change());
        assert!(!tracker.save_conflicts());
    }

    #[test]
    fn a_dismissed_version_is_reported_again_after_the_file_changed_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "A").unwrap();
        let mut tracker = ExternalChangeTracker::new(&path, "A");

        fs::write(&path, "B").unwrap();
        assert!(tracker.has_external_change());
        tracker.keep_my_edits();
        assert!(!tracker.has_external_change());

        fs::write(&path, "A").unwrap();
        assert!(!tracker.has_external_change());
        fs::write(&path, "B").unwrap();
        assert!(tracker.has_external_change());
        assert!(tracker.save_conflicts());
    }

    #[cfg(unix)]
    #[test]
    fn follows_a_symlink_that_is_atomically_replaced() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = |name: &str| {
            let sub = dir.path().join(name);
            fs::create_dir(&sub).unwrap();
            let file = sub.join(format!("{name}.txt"));
            fs::write(&file, name).unwrap();
            file
        };
        let (old, new) = (target("old"), target("new"));
        let link = dir.path().join("link.txt");
        symlink(&old, &link).unwrap();
        let (watcher, rx) = watch(&link);
        assert!(!watcher.is_polling());
        let settle = || while rx.recv_timeout(DEBOUNCE * 3).is_ok() {};

        replace(&old, "saved through the first target");
        rx.recv_timeout(WAIT).expect("first target");
        settle();

        let relink = |to: &Path| {
            let tmp = dir.path().join("link.tmp");
            symlink(to, &tmp).unwrap();
            fs::rename(&tmp, &link).unwrap();
        };
        relink(&new);
        rx.recv_timeout(WAIT).expect("link replaced");
        settle();
        for version in ["two", "three"] {
            replace(&new, version);
            rx.recv_timeout(WAIT).expect(version);
            settle();
        }
        fs::write(&old, "no longer open").unwrap();
        assert!(rx.recv_timeout(DEBOUNCE * 3).is_err());

        // A target directory that does not exist yet cannot be watched, so it is polled.
        let later = dir.path().join("later").join("a.txt");
        relink(&later);
        rx.recv_timeout(WAIT).expect("link to a missing directory");
        settle();
        fs::create_dir(later.parent().unwrap()).unwrap();
        fs::write(&later, "created").unwrap();
        rx.recv_timeout(WAIT).expect("target created");
    }

    #[test]
    fn missing_file_is_neither_a_change_nor_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = ExternalChangeTracker::new(dir.path().join("a.txt"), "gone");
        assert!(!tracker.has_external_change());
        assert!(!tracker.save_conflicts());
    }
}
