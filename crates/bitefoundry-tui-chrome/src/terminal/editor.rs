//! Cross-platform external `$VISUAL` / `$EDITOR` handoff and suspended-TUI helpers.
//!
//! Suspends [`EventReader`] and [`TerminalGuard`] cleanly before spawning an external
//! process (avoiding stdin contention and raw-mode corruption), parses `$VISUAL`/`$EDITOR`
//! arguments safely without invoking a subshell, and always cleans up temporary edit files
//! via RAII.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use ratatui::backend::Backend;
use ratatui::Terminal;

use super::{EventReader, TerminalGuard};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolves the user's preferred external editor command from `$VISUAL`, then `$EDITOR`,
/// falling back to `"notepad"` on Windows and `"vi"` on Unix.
#[must_use]
pub fn resolve_external_editor() -> String {
    let visual = std::env::var("VISUAL").ok();
    let editor = std::env::var("EDITOR").ok();
    resolve_external_editor_from(visual.as_deref(), editor.as_deref())
}

/// Pure resolver for the preferred external editor command given optional `$VISUAL` and
/// `$EDITOR` values, falling back to `"notepad"` on Windows and `"vi"` on Unix.
#[must_use]
pub fn resolve_external_editor_from(visual: Option<&str>, editor: Option<&str>) -> String {
    if let Some(v) = visual.map(str::trim).filter(|s| !s.is_empty()) {
        return v.to_string();
    }
    if let Some(e) = editor.map(str::trim).filter(|s| !s.is_empty()) {
        return e.to_string();
    }
    #[cfg(windows)]
    {
        "notepad".to_string()
    }
    #[cfg(not(windows))]
    {
        "vi".to_string()
    }
}

/// Splits a command string (such as `$VISUAL`, `$EDITOR`, or `$PAGER`) into executable
/// and arguments without shelling out.
///
/// Supports single-quoted (`'...'`) and double-quoted (`"..."`) segments while preserving
/// literal Windows backslash path separators inside double quotes (treating `\"` as an
/// escaped quote).
#[must_use]
pub(crate) fn split_command_line(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;

    let mut chars = cmd.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '\\' && chars.peek() == Some(&'"') {
                let _ = chars.next();
                current.push('"');
            } else if ch == '"' {
                in_double = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                in_token = true;
            }
            '"' => {
                in_double = true;
                in_token = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            other => {
                current.push(other);
                in_token = true;
            }
        }
    }

    if in_token {
        tokens.push(current);
    }

    tokens
}

/// Suspends the TUI ([`EventReader::pause`], [`TerminalGuard::restore`]), runs `edit_fn`,
/// and always re-enters the alternate screen ([`TerminalGuard::reenter`], `terminal.clear()`,
/// [`EventReader::resume`]) even if `edit_fn` returns an error.
///
/// On Unix, Ctrl+C while suspended stops a child spawned by `edit_fn` but not the app: a
/// default SIGINT disposition is swapped for a no-op handler until the TUI is back.
pub fn run_with_suspended_tui<B, T, F>(
    terminal: &mut Terminal<B>,
    guard: &mut TerminalGuard,
    events: Option<&EventReader>,
    edit_fn: F,
) -> io::Result<T>
where
    B: Backend,
    F: FnOnce() -> io::Result<T>,
{
    if let Some(reader) = events {
        reader.pause();
    }
    let _sigint = super::sigint::SuspendSigintGuard::install();
    if let Err(err) = guard.restore() {
        if let Some(reader) = events {
            reader.resume();
        }
        return Err(err);
    }

    let edit_result = edit_fn();

    let reenter_result = guard.reenter();
    let clear_result = terminal
        .clear()
        .map_err(|err| io::Error::other(err.to_string()));
    if let Some(reader) = events {
        reader.resume();
    }

    reenter_result?;
    clear_result?;
    edit_result
}

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn sanitize_extension(extension: &str) -> String {
    let clean: String = extension
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect();
    if clean.is_empty() {
        "txt".to_string()
    } else {
        clean
    }
}

fn create_unique_temp_file(extension: &str) -> io::Result<(TempFileGuard, fs::File)> {
    let ext = sanitize_extension(extension);
    let dir = std::env::temp_dir();
    let pid = std::process::id();

    for _ in 0..64 {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("bitefoundry-edit-{pid}-{seq}.{ext}"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(file) => return Ok((TempFileGuard { path }, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to allocate unique temporary editor file",
    ))
}

fn edit_text_with_command(
    initial_content: &str,
    extension: &str,
    editor_cmd: &str,
) -> io::Result<Option<String>> {
    let tokens = split_command_line(editor_cmd);
    let Some((program, args)) = tokens.split_first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "external editor command is empty",
        ));
    };

    let (temp_guard, mut file) = create_unique_temp_file(extension)?;
    file.write_all(initial_content.as_bytes())?;
    file.flush()?;
    // Drop handle before spawning external editor so Windows editors can lock & save freely.
    drop(file);

    let status = Command::new(program)
        .args(args)
        .arg(&temp_guard.path)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "external editor `{program}` exited with status {status}"
        )));
    }

    let updated = fs::read_to_string(&temp_guard.path)?;
    if updated == initial_content {
        Ok(None)
    } else {
        Ok(Some(updated))
    }
}

/// Opens `initial_content` in an external `$VISUAL`/`$EDITOR` using a temporary file with
/// extension `extension` (e.g. `"md"`), returning `Ok(Some(updated))` if the user saved
/// changes or `Ok(None)` if unchanged.
///
/// The temporary file is always deleted on return or unwind.
pub fn edit_text_in_external_editor(
    initial_content: &str,
    extension: &str,
) -> io::Result<Option<String>> {
    let editor_cmd = resolve_external_editor();
    edit_text_with_command(initial_content, extension, &editor_cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_external_editor_from_prefers_visual_then_editor_then_platform_default() {
        assert_eq!(
            resolve_external_editor_from(Some("code --wait"), Some("vim")),
            "code --wait"
        );
        assert_eq!(
            resolve_external_editor_from(Some("   "), Some("nvim")),
            "nvim"
        );
        assert_eq!(resolve_external_editor_from(None, Some("  hx  ")), "hx");

        let fallback = resolve_external_editor_from(None, None);
        #[cfg(windows)]
        assert_eq!(fallback, "notepad");
        #[cfg(not(windows))]
        assert_eq!(fallback, "vi");

        assert_eq!(resolve_external_editor_from(Some(""), Some("  ")), fallback);
    }

    #[test]
    fn split_command_line_handles_args_and_quoted_windows_and_unix_paths() {
        assert_eq!(split_command_line("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            split_command_line(
                "\"C:\\Program Files\\Microsoft VS Code\\bin\\code.cmd\" --wait --reuse-window"
            ),
            vec![
                "C:\\Program Files\\Microsoft VS Code\\bin\\code.cmd",
                "--wait",
                "--reuse-window"
            ]
        );
        assert_eq!(
            split_command_line("'/opt/My Editor/bin/ed' -n --wait"),
            vec!["/opt/My Editor/bin/ed", "-n", "--wait"]
        );
        assert_eq!(
            split_command_line("nvim -c 'set ft=markdown'"),
            vec!["nvim", "-c", "set ft=markdown"]
        );
        assert_eq!(
            split_command_line("\"my \\\"quoted\\\" arg\" next"),
            vec!["my \"quoted\" arg", "next"]
        );
        assert!(split_command_line("   \t  ").is_empty());
    }

    #[test]
    fn sanitize_extension_and_temp_file_guard_clean_up_on_drop() {
        assert_eq!(sanitize_extension(".md"), "md");
        assert_eq!(sanitize_extension("  markdown "), "markdown");
        assert_eq!(sanitize_extension("../bad/ext"), "badext");
        assert_eq!(sanitize_extension("..."), "txt");

        let path = {
            let (guard, mut file) = create_unique_temp_file("md").unwrap();
            file.write_all(b"draft").unwrap();
            let p = guard.path.clone();
            assert!(p.exists());
            assert_eq!(p.extension().and_then(|e| e.to_str()), Some("md"));
            p
        };
        assert!(
            !path.exists(),
            "temp file must be deleted on TempFileGuard drop"
        );

        // Empty editor command fails cleanly with InvalidInput.
        let err = edit_text_with_command("hello", "md", "   ").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
