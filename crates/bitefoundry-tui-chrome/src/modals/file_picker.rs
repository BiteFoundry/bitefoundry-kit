//! Local file picker modal with `..`/Backspace parent traversal, type-to-filter,
//! and optional `zoxide query -l` directory jump mode.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub use super::file_picker_render::render_file_picker_modal;
use super::step_wrap;
use crate::ime::{is_actionable_key, printable_text_char};

/// Single directory or file entry shown in [`FilePickerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePickerEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: Option<u64>,
}

/// Active interaction mode of [`FilePickerState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilePickerMode {
    #[default]
    Browse,
    ZoxideJump,
}

/// Result of handling a [`KeyEvent`] inside [`FilePickerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePickerOutcome {
    Picked(PathBuf),
    Handled,
    Closed,
}

/// Stateful local file picker with `..` parent entry, type-to-filter, and optional `zoxide` jump.
#[derive(Debug, Clone)]
pub struct FilePickerState {
    pub current_dir: PathBuf,
    pub entries: Vec<FilePickerEntry>,
    pub filter: String,
    pub selected: usize,
    pub mode: FilePickerMode,
    pub zoxide_dirs: Vec<PathBuf>,
    pub zoxide_filter: String,
    pub zoxide_selected: usize,
    pub status: Option<String>,
    pub enable_zoxide: bool,
}

impl Default for FilePickerState {
    fn default() -> Self {
        Self::new()
    }
}

impl FilePickerState {
    /// Opens a picker starting at the current working directory (falling back to home or `.`).
    #[must_use]
    pub fn new() -> Self {
        let start = std::env::current_dir()
            .ok()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        Self::open_dir(start)
    }

    /// Opens a picker initialized to `dir` and loads its directory listing.
    #[must_use]
    pub fn open_dir(dir: PathBuf) -> Self {
        let mut picker = Self {
            current_dir: dir,
            entries: Vec::new(),
            filter: String::new(),
            selected: 0,
            mode: FilePickerMode::Browse,
            zoxide_dirs: Vec::new(),
            zoxide_filter: String::new(),
            zoxide_selected: 0,
            status: None,
            enable_zoxide: true,
        };
        picker.reload_entries();
        picker
    }

    /// Enables or disables pressing `z` (on empty filter) to query `zoxide query -l`.
    #[must_use]
    pub const fn with_zoxide(mut self, enabled: bool) -> Self {
        self.enable_zoxide = enabled;
        self
    }

    /// Reloads directory entries (`..` parent first, then dirs, then files).
    pub fn reload_entries(&mut self) {
        self.entries.clear();
        self.selected = 0;
        if let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) {
            if parent != self.current_dir {
                self.entries.push(FilePickerEntry {
                    name: "..".into(),
                    path: parent,
                    is_dir: true,
                    size: None,
                });
            }
        }
        let Ok(read_dir) = std::fs::read_dir(&self.current_dir) else {
            self.status = Some(format!("Cannot read {}", self.current_dir.display()));
            return;
        };
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for entry in read_dir.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().map_or_else(|| path.is_dir(), |m| m.is_dir());
            let size = (!is_dir).then(|| meta.as_ref().map(|m| m.len())).flatten();
            let item = FilePickerEntry {
                name,
                path,
                is_dir,
                size,
            };
            if is_dir {
                dirs.push(item);
            } else {
                files.push(item);
            }
        }
        let cmp = |a: &FilePickerEntry, b: &FilePickerEntry| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        };
        dirs.sort_by(cmp);
        files.sort_by(cmp);
        self.entries.extend(dirs);
        self.entries.extend(files);
        self.status = None;
    }

    /// Navigates to the parent directory of `current_dir` if one exists.
    pub fn go_parent(&mut self) {
        if let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) {
            if parent != self.current_dir {
                self.current_dir = parent;
                self.filter.clear();
                self.reload_entries();
            }
        }
    }

    /// Returns entries matching the current case-insensitive `filter`.
    #[must_use]
    pub fn filtered_entries(&self) -> Vec<&FilePickerEntry> {
        let needle = self.filter.trim().to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|e| needle.is_empty() || e.name.to_ascii_lowercase().contains(&needle))
            .collect()
    }

    /// Returns zoxide directories matching `zoxide_filter`.
    #[must_use]
    pub fn filtered_zoxide_dirs(&self) -> Vec<&PathBuf> {
        let needle = self.zoxide_filter.trim().to_ascii_lowercase();
        self.zoxide_dirs
            .iter()
            .filter(|p| {
                needle.is_empty() || p.to_string_lossy().to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Switches into [`FilePickerMode::ZoxideJump`] using a caller-supplied directory list.
    pub fn enter_zoxide_mode_with(&mut self, dirs: Vec<PathBuf>) -> bool {
        if dirs.is_empty() {
            self.status = Some("zoxide not available or has no indexed directories".into());
            return false;
        }
        self.zoxide_dirs = dirs;
        self.zoxide_filter.clear();
        self.zoxide_selected = 0;
        self.mode = FilePickerMode::ZoxideJump;
        self.status = None;
        true
    }

    /// Selects a filtered row index in the active mode.
    pub fn select(&mut self, index: usize) {
        match self.mode {
            FilePickerMode::Browse if index < self.filtered_entries().len() => {
                self.selected = index;
            }
            FilePickerMode::ZoxideJump if index < self.filtered_zoxide_dirs().len() => {
                self.zoxide_selected = index;
            }
            _ => {}
        }
    }

    /// Appends pasted text (newlines stripped) into the active filter input.
    pub fn handle_paste(&mut self, text: &str) {
        let clean = text.replace(['\r', '\n'], "");
        if clean.is_empty() {
            return;
        }
        match self.mode {
            FilePickerMode::Browse => {
                self.filter.push_str(&clean);
                self.selected = 0;
                self.status = None;
            }
            FilePickerMode::ZoxideJump => {
                self.zoxide_filter.push_str(&clean);
                self.zoxide_selected = 0;
            }
        }
    }

    /// Processes a single terminal [`KeyEvent`].
    pub fn handle_key(&mut self, key: KeyEvent) -> FilePickerOutcome {
        if !is_actionable_key(key) {
            return FilePickerOutcome::Handled;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return FilePickerOutcome::Closed;
        }
        match (self.mode, key.code) {
            (FilePickerMode::Browse, KeyCode::Esc) => return FilePickerOutcome::Closed,
            (FilePickerMode::ZoxideJump, KeyCode::Esc) => self.mode = FilePickerMode::Browse,
            (FilePickerMode::Browse, KeyCode::Up | KeyCode::Down) => {
                let len = self.filtered_entries().len();
                self.selected = step_wrap(self.selected, len, key.code == KeyCode::Down);
            }
            (FilePickerMode::ZoxideJump, KeyCode::Up | KeyCode::Down) => {
                let len = self.filtered_zoxide_dirs().len();
                self.zoxide_selected =
                    step_wrap(self.zoxide_selected, len, key.code == KeyCode::Down);
            }
            (FilePickerMode::Browse, KeyCode::Enter) => {
                let list = self.filtered_entries();
                if let Some(e) = list
                    .get(self.selected.min(list.len().saturating_sub(1)))
                    .copied()
                    .cloned()
                {
                    if e.is_dir {
                        self.current_dir = e.path;
                        self.filter.clear();
                        self.reload_entries();
                    } else {
                        return FilePickerOutcome::Picked(e.path);
                    }
                }
            }
            (FilePickerMode::ZoxideJump, KeyCode::Enter) => {
                let list = self.filtered_zoxide_dirs();
                let dir = list
                    .get(self.zoxide_selected.min(list.len().saturating_sub(1)))
                    .copied()
                    .cloned();
                self.mode = FilePickerMode::Browse;
                if let Some(d) = dir {
                    self.current_dir = d;
                    self.filter.clear();
                    self.reload_entries();
                }
            }
            (FilePickerMode::Browse, KeyCode::Backspace) => {
                if self.filter.pop().is_some() {
                    self.selected = 0;
                    self.status = None;
                } else {
                    self.go_parent();
                }
            }
            (FilePickerMode::ZoxideJump, KeyCode::Backspace) => {
                if self.zoxide_filter.pop().is_some() {
                    self.zoxide_selected = 0;
                } else {
                    self.mode = FilePickerMode::Browse;
                }
            }
            (FilePickerMode::Browse, _) => {
                if let Some(ch) = printable_text_char(key) {
                    if ch == 'z' && self.enable_zoxide && self.filter.is_empty() {
                        let dirs = query_zoxide_dirs();
                        self.enter_zoxide_mode_with(dirs);
                    } else {
                        self.filter.push(ch);
                        self.selected = 0;
                        self.status = None;
                    }
                }
            }
            (FilePickerMode::ZoxideJump, _) => {
                if let Some(ch) = printable_text_char(key) {
                    self.zoxide_filter.push(ch);
                    self.zoxide_selected = 0;
                }
            }
        }
        FilePickerOutcome::Handled
    }
}

/// Parses newline-delimited directory paths returned by `zoxide query -l`.
#[must_use]
pub fn parse_zoxide_output(stdout: &str) -> Vec<PathBuf> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn query_zoxide_dirs() -> Vec<PathBuf> {
    let Ok(out) = Command::new("zoxide")
        .args(["query", "-l"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if out.status.success() {
        parse_zoxide_output(&String::from_utf8_lossy(&out.stdout))
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use bitefoundry_theme::{editorial_light, SemanticStyles};
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use super::*;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn file_picker_browse_filter_parent_zoxide_and_render() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("bf-chrome-fp-{}-{seq}", std::process::id()));
        let sub = root.join("alpha");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("spec.md");
        std::fs::write(&file, b"# hello").unwrap();
        std::fs::write(root.join("readme.txt"), b"hi").unwrap();

        let mut p = FilePickerState::open_dir(root.clone());
        assert_eq!(
            (&p.entries[0].name, &p.entries[1].name, &p.entries[2].name),
            (&"..".into(), &"alpha".into(), &"readme.txt".into())
        );
        p.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(
            p.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            FilePickerOutcome::Handled
        );
        assert_eq!(p.current_dir, sub);
        p.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert_eq!(
            p.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            FilePickerOutcome::Picked(file)
        );
        p.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        p.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(p.current_dir, root);

        let parsed = parse_zoxide_output(&format!("{}\n\n{}\n", root.display(), sub.display()));
        assert!(p.enter_zoxide_mode_with(parsed));
        p.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        p.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(p.current_dir, sub);

        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        assert!(!render_file_picker_modal(
            &mut buf,
            area,
            &p,
            &SemanticStyles::new(editorial_light())
        )
        .is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
