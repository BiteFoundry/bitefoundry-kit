//! Shared runtime infrastructure for BiteFoundry Rust CLI & TUI apps.
//!
//! Provides:
//! - [`safe_text`]: Zero-allocation terminal/agent output sanitization, Hangul NFD-to-NFC
//!   composition, safe OS-openable URL validation, and SQL `LIKE` escaping.
//! - [`util`]: Hex encoding, constant-time comparison, and path canonicalization helpers.
//! - [`updater`] (feature `updater`, enabled by default): Verified GitHub Releases self-updater
//!   with SHA-256 verification and atomic Windows/Unix binary replacement.
//! - [`daemon`] (feature `daemon`, enabled by default): Cross-platform local IPC transport
//!   (Windows Named Pipe, Unix Domain Socket, loopback TCP), atomic lockfile & `0600` state file
//!   primitives, JSON-line framing, fast liveness probes, and detached process spawning.
//!
//! ```
//! use bitefoundry_runtime::safe_text::{sanitize_terminal_inline, sanitize_terminal_text};
//!
//! assert_eq!(sanitize_terminal_text("\x1b[31mALERT\x1b[0m\r\nok"), "ALERT\nok");
//! assert_eq!(sanitize_terminal_inline("Title\nForged\tRow"), "Title Forged Row");
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod safe_text;
pub mod util;

#[cfg(feature = "updater")]
pub mod updater;

#[cfg(feature = "daemon")]
pub mod daemon;

pub use safe_text::{
    compose_hangul_nfd, escape_like, is_openable_url, sanitize_terminal_inline,
    sanitize_terminal_text,
};
pub use util::{
    canonicalize_existing_ancestor, constant_time_eq, hex_encode, strip_verbatim_prefix,
};
