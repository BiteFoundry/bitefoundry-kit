//! Shared runtime infrastructure for BiteFoundry Rust CLI & TUI apps.
//!
//! Provides:
//! - [`path_scope`]: Native-path `--root` containment ([`PathScope`]) and symlink/reparse-point
//!   inspection for app file arguments, leaving each app's write policy in the app.
//! - [`safe_text`]: Zero-allocation terminal/agent output sanitization, Hangul NFD-to-NFC
//!   composition, safe OS-openable URL validation, SQL `LIKE` escaping, and Windows-safe file
//!   name sanitization.
//! - [`util`]: Hex encoding, constant-time comparison, path canonicalization, and
//!   collision-free file creation helpers.
//! - [`updater`] (feature `updater`, enabled by default): Verified GitHub Releases self-updater
//!   with SHA-256 verification and atomic Windows/Unix binary replacement.
//! - [`daemon`] (feature `daemon`, enabled by default): Generic single-instance local IPC
//!   [`daemon::DaemonHost`] and streaming [`daemon::DaemonClient`] over cross-platform local IPC
//!   (Windows Named Pipe, Unix Domain Socket, loopback TCP), authenticated JSON-line protocol
//!   frames, atomic lockfile & `0600` state persistence, fast liveness probes, graceful shutdown,
//!   and detached startup with bounded readiness backoff.
//! - [`tls`] (feature `tls`, optional; `tls-ws` adds WebSocket `rustls::ClientConfig` builder):
//!   Extra corporate/custom PEM CA loading (file path or inline PEM, plus `SSL_CERT_FILE` and
//!   `NODE_EXTRA_CA_CERTS` fallbacks), per-certificate usability validation, `doctor` diagnostics,
//!   and unknown-issuer error detection/hints.
//! - [`sync`] (feature `sync`, optional): Atomic idle/focus/auth-pause shared sync state,
//!   exponential jittered error backoff, periodic idle throttling, and generic per-endpoint
//!   circuit breakers with `Retry-After` parsing.
//! - [`cli`] (feature `cli`, optional): Adaptive single/multi-thread Tokio runtime selection,
//!   fast-path version/help inspection, 8 MiB Windows debug stack guard, structured JSON error
//!   envelopes, and inline/file/stdin text input.
//! - [`desktop`] (feature `desktop`, optional): Validated URL and local-file opening in the
//!   desktop's default app, PDF printing through the OS print handler, and headless/SSH detection
//!   with a distinguishable [`desktop::DesktopError`].
//! - [`watch`]: Synchronous `(mtime, len)` [`watch::FileStamp`] capture and a
//!   [`watch::FileStampTracker`] for "changed on disk since load/save" checks.
//! - [`live_watch`] (feature `studio-watch`, optional): Debounced background file watcher and a
//!   byte-exact external-change tracker for live-reloading Studio TUIs.
//! - [`secret_file`] (feature `daemon` or `studio-watch`): Atomic `0600` state files, owner-checked
//!   cleanup, and short path hashes.
//!
//! ```
//! use bitefoundry_runtime::safe_text::{sanitize_terminal_inline, sanitize_terminal_text};
//!
//! assert_eq!(sanitize_terminal_text("\x1b[31mALERT\x1b[0m\r\nok"), "ALERT\nok");
//! assert_eq!(sanitize_terminal_inline("Title\nForged\tRow"), "Title Forged Row");
//! ```
//!
//! ## Constant-time comparison and updater verification
//!
//! ```rust
//! use bitefoundry_runtime::util::{constant_time_eq, hex_encode};
//!
//! assert!(constant_time_eq(b"token-abc", b"token-abc"));
//! assert!(!constant_time_eq(b"token-abc", b"token-xyz"));
//! assert_eq!(hex_encode([0xde, 0xad]), "dead");
//!
//! #[cfg(feature = "updater")]
//! {
//!     use bitefoundry_runtime::updater::{parse_semver, validate_github_repo};
//!     assert_eq!(validate_github_repo("BiteFoundry/teams").expect("repo"), "BiteFoundry/teams");
//!     assert_eq!(parse_semver("v0.6.0").expect("semver"), (0, 6, 0));
//! }
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod path_scope;
pub mod safe_text;
pub mod util;
pub mod watch;

#[cfg(feature = "updater")]
pub mod updater;

#[cfg(feature = "daemon")]
pub mod daemon;

#[cfg(any(feature = "daemon", feature = "studio-watch"))]
pub mod secret_file;

#[cfg(feature = "studio-watch")]
pub mod live_watch;

#[cfg(feature = "tls")]
pub mod tls;

#[cfg(feature = "sync")]
pub mod sync;

#[cfg(feature = "cli")]
pub mod cli;

#[cfg(feature = "desktop")]
pub mod desktop;

#[cfg(feature = "cli")]
pub use cli::{read_required_text_input, read_text_input};
#[cfg(feature = "desktop")]
pub use desktop::{
    can_launch_desktop, can_launch_desktop_with_env, open_external_url, open_local_file, print_pdf,
    DesktopError,
};
pub use path_scope::{
    check_unlinked, ends_with_separator, has_parent_dir, is_link_metadata,
    strip_trailing_separators, PathScope, ScopeError,
};
pub use safe_text::{
    compose_hangul_nfd, escape_like, is_http_url, is_openable_url, is_windows_reserved_name,
    sanitize_filename, sanitize_filename_with_extra_forbidden, sanitize_terminal_inline,
    sanitize_terminal_text, MAX_FILENAME_BYTES,
};
pub use util::{
    canonicalize_existing_ancestor, constant_time_eq, create_unique_file, hex_encode,
    strip_verbatim_prefix, write_atomic_config, write_atomic_no_follow,
};
pub use watch::{FileStamp, FileStampTracker};
