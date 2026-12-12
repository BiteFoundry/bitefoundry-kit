//! Synchronous external-change detection for a single file.
//!
//! A [`FileStamp`] is the `(modified time, length)` pair of a file at one moment. A
//! [`FileStampTracker`] remembers the stamp from the last load or save, so an app can ask right
//! before saving whether another program changed the file. A rewrite that keeps both the modified
//! time and the length is not seen.
//!
//! ```
//! use bitefoundry_runtime::watch::FileStampTracker;
//!
//! let dir = tempfile::tempdir().expect("tempdir");
//! let path = dir.path().join("note.txt");
//! std::fs::write(&path, "one").expect("write");
//!
//! let mut tracker = FileStampTracker::from_path(&path);
//! assert!(!tracker.changed(&path));
//!
//! std::fs::write(&path, "one, two").expect("write");
//! assert!(tracker.changed(&path));
//!
//! tracker.mark_saved(&path);
//! assert!(!tracker.changed(&path));
//! ```

use std::{fs, path::Path, time::SystemTime};

/// Modified time and length of a file at the moment of [`FileStamp::capture`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// Last modification time, or `None` where the platform does not report one.
    pub modified: Option<SystemTime>,
    /// File length in bytes.
    pub len: u64,
}

impl FileStamp {
    /// Reads the stamp of `path`, or `None` when its metadata cannot be read right now (missing
    /// file, or the middle of another program's save).
    pub fn capture(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }
}

/// Remembers the [`FileStamp`] of a file as of the last load or save.
#[derive(Debug, Clone, Default)]
pub struct FileStampTracker {
    stamp: Option<FileStamp>,
}

impl FileStampTracker {
    /// Starts tracking from the current stamp of `path`.
    pub fn from_path(path: &Path) -> Self {
        Self {
            stamp: FileStamp::capture(path),
        }
    }

    /// The stamp remembered from the last load or save.
    pub fn stamp(&self) -> Option<FileStamp> {
        self.stamp
    }

    /// Remembers the current stamp of `path`; call after loading, saving or reloading it.
    pub fn mark_saved(&mut self, path: &Path) {
        self.stamp = FileStamp::capture(path);
    }

    /// Whether `path` differs on disk from the remembered stamp. A file that cannot be read right
    /// now, or one that had no stamp when it was last marked, counts as unchanged.
    pub fn changed(&self, path: &Path) -> bool {
        match (self.stamp, FileStamp::capture(path)) {
            (Some(prev), Some(now)) => prev != now,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_reads_len_and_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        assert_eq!(FileStamp::capture(&path), None);
        fs::write(&path, "abc").unwrap();
        let stamp = FileStamp::capture(&path).unwrap();
        assert_eq!(stamp.len, 3);
        assert!(stamp.modified.is_some());
    }

    #[test]
    fn changed_reports_external_write_until_mark_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "abc").unwrap();
        let mut tracker = FileStampTracker::from_path(&path);
        assert_eq!(tracker.stamp(), FileStamp::capture(&path));
        assert!(!tracker.changed(&path));

        fs::write(&path, "abcdef").unwrap();
        assert!(tracker.changed(&path));
        assert!(tracker.changed(&path), "stays true until marked");

        tracker.mark_saved(&path);
        assert!(!tracker.changed(&path));
        assert_eq!(tracker.stamp().map(|s| s.len), Some(6));
    }

    #[test]
    fn missing_file_and_untracked_stamp_count_as_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");

        let untracked = FileStampTracker::from_path(&path);
        assert_eq!(untracked.stamp(), None);
        fs::write(&path, "abc").unwrap();
        assert!(!untracked.changed(&path));
        assert!(!FileStampTracker::default().changed(&path));

        let tracker = FileStampTracker::from_path(&path);
        fs::remove_file(&path).unwrap();
        assert!(!tracker.changed(&path));
    }
}
