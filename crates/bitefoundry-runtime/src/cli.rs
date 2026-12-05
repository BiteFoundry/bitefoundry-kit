//! CLI startup helpers: adaptive single/multi-thread Tokio runtime selection, fast-path
//! version/help checks, Windows debug 8 MiB stack guard, structured JSON error envelopes, and
//! inline/file/stdin text input.

use std::{ffi::OsStr, future::Future, io::Read, path::Path};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Standard BiteFoundry long-running subcommands that require a multi-threaded Tokio runtime.
/// Two-word entries like `"daemon run"` match consecutive positional tokens.
pub const DEFAULT_MULTI_THREAD_CMDS: &[&str] = &["tui", "serve", "api", "daemon run"];

/// Determines whether `args` (typically `std::env::args_os()`) requires a multi-threaded Tokio
/// runtime rather than a lightweight `current_thread` runtime.
///
/// Leading global flags before the subcommand are skipped cleanly:
/// - Flags listed in `flags_with_value` (e.g. `&["--theme", "--site", "--vault"]`) consume the
///   following argument, and `--flag=value` inline forms are also skipped.
/// - Other leading boolean flags (e.g. `--no-nerd-fonts`) are skipped.
/// - `-h`, `--help`, `-V`, and `--version` always return `false`.
/// - Bare invocations with no subcommand (only binary name and optional global flags) return
///   `true` so default TUI launches get a multi-threaded runtime.
/// - Entries in `multi_thread_cmds` may be single words (e.g. `"tui"`, `"serve"`, `"mcp"`) or
///   two-word subcommand pairs separated by whitespace (e.g. `"daemon run"`).
pub fn needs_multi_thread_runtime<I, S>(
    args: I,
    flags_with_value: &[&str],
    multi_thread_cmds: &[&str],
) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut iter = args.into_iter();
    let _bin = iter.next();

    let first = loop {
        let Some(arg) = iter.next() else {
            return true;
        };
        let Some(text) = arg.as_ref().to_str() else {
            break arg;
        };
        if matches!(text, "-h" | "--help" | "-V" | "--version") {
            return false;
        }
        if text == "--" {
            return false;
        }
        if flags_with_value.contains(&text) {
            let _ = iter.next();
            continue;
        }
        if flags_with_value.iter().any(|flag| {
            text.strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='))
        }) {
            continue;
        }
        if text.starts_with('-') {
            continue;
        }
        break arg;
    };

    let Some(cmd) = first.as_ref().to_str() else {
        return false;
    };
    let next_sub = iter.next();
    let next_str = next_sub.as_ref().and_then(|s| s.as_ref().to_str());

    multi_thread_cmds.iter().any(|entry| {
        if let Some((parent, child)) = entry.split_once(char::is_whitespace) {
            cmd == parent && next_str == Some(child.trim())
        } else {
            cmd == *entry
        }
    })
}

/// Fast-path version check that handles top-level `-V` / `--version` before initializing Tokio,
/// `rustls`, keyrings, or SQLite.
///
/// Returns `Some("<name> <version>")` when `args` is a clean top-level version query (`[bin, "-V"]`
/// or `[bin, "--version"]`), and `None` for all other invocations.
pub fn try_fast_help_or_version(args: &[String], name: &str, version: &str) -> Option<String> {
    if args.len() == 2 && matches!(args[1].as_str(), "-V" | "--version") {
        return Some(format!("{name} {version}"));
    }
    None
}

/// Fast-path version and top-level help check handling `-V`/`--version` and `-h`/`--help`/`help`
/// before runtime initialization.
pub fn try_fast_help_or_version_with_help(
    args: &[String],
    name: &str,
    version: &str,
    help_text: &str,
) -> Option<String> {
    if let Some(ver) = try_fast_help_or_version(args, name, version) {
        return Some(ver);
    }
    if args.len() == 2 && matches!(args[1].as_str(), "-h" | "--help" | "help") {
        return Some(help_text.to_string());
    }
    None
}

/// Returns `true` if `args` contains a help or version request (`help`, `-h`, `--help`, `-V`,
/// `--version`) before any `--` argument terminator.
///
/// Useful for `clap`-based CLIs that want to run `Cli::try_parse_from` synchronously before
/// constructing a Tokio runtime.
pub fn has_help_or_version_flag<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut after_bin = args.into_iter().skip(1);
    let Some(first) = after_bin.next() else {
        return false;
    };
    if first.as_ref().to_str() == Some("help") {
        return true;
    }
    std::iter::once(first)
        .chain(after_bin)
        .take_while(|arg| arg.as_ref().to_str() != Some("--"))
        .any(|arg| {
            matches!(
                arg.as_ref().to_str(),
                Some("--help" | "-h" | "--version" | "-V")
            )
        })
}

/// Executes an async entrypoint on either a multi-threaded or `current_thread` Tokio runtime.
///
/// The multi-threaded runtime runs 2–4 workers (by available parallelism) and at most 16
/// blocking threads, so a TUI app does not spawn one OS thread per core on large machines.
///
/// On Windows debug builds (`all(windows, debug_assertions)`), spawns an 8 MiB stack worker thread
/// so unoptimized `clap` parsers and deep async futures never overflow Windows' 1 MiB default main
/// thread stack.
pub fn run_with_adaptive_runtime<F, Fut>(multi_thread: bool, f: F) -> Result<()>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>>,
{
    let run = move || -> Result<()> {
        let rt = if multi_thread {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get().clamp(2, 4))
                .unwrap_or(2);
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(workers)
                .max_blocking_threads(16)
                .enable_all()
                .build()?
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
        };
        rt.block_on(f())
    };

    #[cfg(all(windows, debug_assertions))]
    {
        std::thread::Builder::new()
            .name("bf-runtime-main".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(run)?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    #[cfg(not(all(windows, debug_assertions)))]
    {
        run()
    }
}

/// Reads a text argument given either inline (`--body TEXT`) or from a file (`--body-file PATH`,
/// where `-` reads stdin).
///
/// Inline text is returned verbatim. File and stdin input must be UTF-8 and lose at most one
/// leading byte-order mark. Passing both is an error; passing neither returns `Ok(None)`.
pub fn read_text_input(inline: Option<&str>, file: Option<&Path>) -> Result<Option<String>> {
    match (inline, file) {
        (Some(_), Some(_)) => bail!("inline text and a text file cannot be used together"),
        (Some(text), None) => Ok(Some(text.to_string())),
        (None, Some(path)) if path.as_os_str() == "-" => {
            read_text_input_from_reader(std::io::stdin().lock(), "stdin").map(Some)
        }
        (None, Some(path)) => {
            let source = path.display().to_string();
            let file =
                std::fs::File::open(path).with_context(|| format!("failed to open {source}"))?;
            read_text_input_from_reader(file, &source).map(Some)
        }
        (None, None) => Ok(None),
    }
}

/// Like [`read_text_input`], but fails with a message naming `label` when no input was given.
pub fn read_required_text_input(
    inline: Option<&str>,
    file: Option<&Path>,
    label: &str,
) -> Result<String> {
    read_text_input(inline, file)?
        .ok_or_else(|| anyhow!("{label} is required: pass it inline or as a file (`-` for stdin)"))
}

fn read_text_input_from_reader(mut reader: impl Read, source: &str) -> Result<String> {
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {source}"))?;
    let mut text =
        String::from_utf8(bytes).with_context(|| format!("{source} is not valid UTF-8"))?;
    if text.starts_with('\u{FEFF}') {
        text.drain(..'\u{FEFF}'.len_utf8());
    }
    Ok(text)
}

/// Structured inner `"error"` object inside [`JsonErrorEnvelope`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonErrorBody {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Standard BiteFoundry machine-readable JSON error envelope:
/// `{"ok": false, "error": {"code": ..., "message": ..., "http_status": ..., "candidates": ..., "details": ...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonErrorEnvelope {
    pub ok: bool,
    pub error: JsonErrorBody,
}

impl JsonErrorEnvelope {
    /// Creates a new error envelope with `ok: false`, `code`, and `message`.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: JsonErrorBody {
                code: code.into(),
                message: message.into(),
                http_status: None,
                candidates: None,
                details: None,
            },
        }
    }

    /// Creates a new error envelope from an [`anyhow::Error`] formatted with `{err:#}`.
    pub fn from_anyhow(code: impl Into<String>, err: &anyhow::Error) -> Self {
        Self::new(code, format!("{err:#}"))
    }

    /// Attaches an HTTP status code to the error body.
    pub fn with_http_status(mut self, status: u16) -> Self {
        self.error.http_status = Some(status);
        self
    }

    /// Attaches an optional HTTP status code to the error body.
    pub fn with_optional_http_status(mut self, status: Option<u16>) -> Self {
        self.error.http_status = status;
        self
    }

    /// Attaches pre-built JSON candidate values (e.g. for ambiguous target resolution).
    pub fn with_candidates(mut self, candidates: Vec<Value>) -> Self {
        self.error.candidates = Some(candidates);
        self
    }

    /// Serializes a slice of candidate values into `error.candidates`.
    pub fn with_serialized_candidates<T: Serialize>(mut self, candidates: &[T]) -> Result<Self> {
        let values = candidates
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        self.error.candidates = Some(values);
        Ok(self)
    }

    /// Attaches structured extra details to `error.details`.
    pub fn with_details(mut self, details: Value) -> Self {
        self.error.details = Some(details);
        self
    }

    /// Converts this envelope into a [`serde_json::Value`].
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            json!({
                "ok": false,
                "error": {
                    "code": self.error.code,
                    "message": self.error.message,
                }
            })
        })
    }

    /// Serializes this envelope to a compact single-line JSON string.
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"ok":false,"error":{"code":"serialization_error","message":"failed to serialize error envelope"}}"#.to_string()
        })
    }

    /// Serializes this envelope to a pretty-printed JSON string.
    pub fn to_json_string_pretty(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| self.to_json_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_FLAGS: &[&str] = &["--theme", "--site", "--vault"];

    #[test]
    fn needs_multi_thread_runtime_handles_global_flags_and_subcommands() {
        // Bare invocations & global-flag-only invocations launch TUI -> multi-thread.
        assert!(needs_multi_thread_runtime(
            ["teams"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));
        assert!(needs_multi_thread_runtime(
            ["teams", "--theme", "dracula"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));
        assert!(needs_multi_thread_runtime(
            ["teams", "--theme=dracula"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));
        assert!(needs_multi_thread_runtime(
            ["teams", "--no-nerd-fonts"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));
        assert!(needs_multi_thread_runtime(
            ["atlassian", "--site", "prod", "--no-nerd-fonts", "tui"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));
        assert!(!needs_multi_thread_runtime(
            ["obsidian", "--vault=work", "mcp"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));
        assert!(needs_multi_thread_runtime(
            ["teams", "daemon", "run"],
            TEST_FLAGS,
            DEFAULT_MULTI_THREAD_CMDS
        ));

        // Single-shot CLI commands & help/version -> current-thread.
        for args in [
            vec!["teams", "--no-nerd-fonts", "read", "chat:1", "-p"],
            vec!["teams", "--theme", "nord", "chats"],
            vec!["atlassian", "--site", "prod", "issues"],
            vec!["obsidian", "--vault", "work", "search", "roadmap"],
            vec!["teams", "daemon", "status"],
            vec!["teams", "daemon", "stop"],
            vec!["teams", "--help"],
            vec!["teams", "-h"],
            vec!["teams", "--version"],
            vec!["teams", "-V"],
            vec!["teams", "--theme", "nord", "--help"],
        ] {
            assert!(
                !needs_multi_thread_runtime(&args, TEST_FLAGS, DEFAULT_MULTI_THREAD_CMDS),
                "expected single-thread for {args:?}"
            );
        }
    }

    #[test]
    fn try_fast_help_or_version_matches_only_top_level_flags() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();

        assert_eq!(
            try_fast_help_or_version(&s(&["teams", "-V"]), "teams", "0.9.0"),
            Some("teams 0.9.0".to_string())
        );
        assert_eq!(
            try_fast_help_or_version(&s(&["teams", "--version"]), "teams", "0.9.0"),
            Some("teams 0.9.0".to_string())
        );
        assert_eq!(
            try_fast_help_or_version(&s(&["teams"]), "teams", "0.9.0"),
            None
        );
        assert_eq!(
            try_fast_help_or_version(&s(&["teams", "chats", "--version"]), "teams", "0.9.0"),
            None
        );
        assert_eq!(
            try_fast_help_or_version(&s(&["teams", "--", "--version"]), "teams", "0.9.0"),
            None
        );

        assert_eq!(
            try_fast_help_or_version_with_help(&s(&["teams", "--help"]), "teams", "0.9.0", "USAGE"),
            Some("USAGE".to_string())
        );
        assert_eq!(
            try_fast_help_or_version_with_help(&s(&["teams", "help"]), "teams", "0.9.0", "USAGE"),
            Some("USAGE".to_string())
        );

        assert!(has_help_or_version_flag(["teams", "read", "--help"]));
        assert!(has_help_or_version_flag(["teams", "help", "read"]));
        assert!(!has_help_or_version_flag(["teams", "read", "--", "--help"]));
        assert!(!has_help_or_version_flag(["teams", "chats"]));
    }

    #[test]
    fn run_with_adaptive_runtime_executes_both_modes() {
        run_with_adaptive_runtime(false, || async { Ok(()) }).unwrap();
        run_with_adaptive_runtime(true, || async {
            let val = tokio::task::spawn(async { 42usize }).await.unwrap();
            assert_eq!(val, 42);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn json_error_envelope_omits_unset_fields_and_serializes_full_shape() {
        let minimal = JsonErrorEnvelope::new("not_found", "Item missing");
        let parsed: Value = serde_json::from_str(&minimal.to_json_string()).unwrap();
        assert_eq!(
            parsed,
            json!({
                "ok": false,
                "error": {
                    "code": "not_found",
                    "message": "Item missing"
                }
            })
        );

        let full =
            JsonErrorEnvelope::from_anyhow("target_ambiguous", &anyhow::anyhow!("2 matches"))
                .with_http_status(409)
                .with_candidates(vec![
                    json!({"id": "1", "name": "Alpha"}),
                    json!({"id": "2", "name": "Alpha Team"}),
                ])
                .with_details(json!({"query": "Alpha"}));
        let parsed_full: Value = serde_json::from_str(&full.to_json_string()).unwrap();
        assert_eq!(parsed_full["ok"], json!(false));
        assert_eq!(parsed_full["error"]["code"], json!("target_ambiguous"));
        assert_eq!(parsed_full["error"]["message"], json!("2 matches"));
        assert_eq!(parsed_full["error"]["http_status"], json!(409));
        assert_eq!(
            parsed_full["error"]["candidates"].as_array().unwrap().len(),
            2
        );
        assert_eq!(parsed_full["error"]["details"]["query"], json!("Alpha"));
        assert_eq!(full.to_value(), parsed_full);
    }

    #[test]
    fn read_text_input_handles_inline_none_and_mutual_exclusion() {
        assert_eq!(read_text_input(None, None).unwrap(), None);
        for inline in ["", "  spaced\n", "\u{FEFF}bom kept"] {
            assert_eq!(
                read_text_input(Some(inline), None).unwrap().as_deref(),
                Some(inline)
            );
        }
        let err = read_text_input(Some("x"), Some(Path::new("body.md"))).unwrap_err();
        assert!(
            err.to_string().contains("cannot be used together"),
            "{err:#}"
        );
    }

    #[test]
    fn read_text_input_reads_files_and_strips_one_bom() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("body.md");
        std::fs::write(&path, "\u{FEFF}\u{FEFF}# 제목\r\n본문\n").unwrap();
        assert_eq!(
            read_text_input(None, Some(&path)).unwrap().as_deref(),
            Some("\u{FEFF}# 제목\r\n본문\n")
        );
        std::fs::write(&path, "").unwrap();
        assert_eq!(
            read_required_text_input(None, Some(&path), "body").unwrap(),
            ""
        );
    }

    #[test]
    fn read_text_input_reports_source_on_read_and_utf8_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("missing.md");
        let err = read_text_input(None, Some(&missing)).unwrap_err();
        assert!(format!("{err:#}").contains("missing.md"), "{err:#}");

        let invalid = tmp.path().join("latin1.txt");
        std::fs::write(&invalid, b"caf\xe9").unwrap();
        let err = format!("{:#}", read_text_input(None, Some(&invalid)).unwrap_err());
        assert!(err.contains("latin1.txt") && err.contains("UTF-8"), "{err}");

        let err = read_text_input_from_reader(&b"\xff\xfe"[..], "stdin").unwrap_err();
        assert!(
            format!("{err:#}").contains("stdin is not valid UTF-8"),
            "{err:#}"
        );
    }

    #[test]
    fn read_text_input_from_reader_strips_single_bom_for_stdin() {
        let text = read_text_input_from_reader("\u{FEFF}piped\n".as_bytes(), "stdin").unwrap();
        assert_eq!(text, "piped\n");
        let text = read_text_input_from_reader("plain".as_bytes(), "stdin").unwrap();
        assert_eq!(text, "plain");
    }

    #[test]
    fn read_required_text_input_names_the_missing_label() {
        let err = read_required_text_input(None, None, "--body").unwrap_err();
        assert!(err.to_string().contains("--body is required"), "{err:#}");
        assert_eq!(
            read_required_text_input(Some(""), None, "--body").unwrap(),
            ""
        );
    }
}
