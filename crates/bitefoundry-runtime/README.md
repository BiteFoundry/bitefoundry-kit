# bitefoundry-runtime

Shared runtime infrastructure for BiteFoundry Rust CLI & TUI apps (`atlassian`, `teams`, `outlook`, `onenote`, `sharepoint`, `notion`, `obsidian`).

## Modules

- **`safe_text`** (always enabled): Zero-allocation (`Cow<'_, str>`) terminal & agent output sanitization (`sanitize_terminal_text`, `sanitize_terminal_inline`), zero-dependency Hangul NFD-to-NFC composition (`compose_hangul_nfd`), safe OS-openable URL validation (`is_openable_url`), SQL `LIKE` escaping (`escape_like`), and Windows-safe single-leaf file names (`sanitize_filename`, `sanitize_filename_with_extra_forbidden`, `is_windows_reserved_name`, `MAX_FILENAME_BYTES` = 200 bytes). Strips ANSI/VT100 CSI, OSC, DCS/SOS/PM/APC, 2-byte ESC, 8-bit C1 sequences, bare `\r`, C0/C1 control characters, Trojan Source Bidi overrides/isolates, and invisible Unicode Tag block characters (`U+E0000..=U+E007F`).
- **`util`** (always enabled): Lowercase hex encoding (`hex_encode`), constant-time byte comparison (`constant_time_eq`), Windows verbatim prefix stripping (`strip_verbatim_prefix`), existing-ancestor path canonicalization (`canonicalize_existing_ancestor`), and no-overwrite `stem-N.ext` file creation (`create_unique_file`).
- **`updater`** (`updater` feature, default on): Verified GitHub Releases self-updater with repository slug validation, host-checked GitHub auth attachment, mandatory `SHA256SUMS.txt` integrity checking, Windows `System32\tar.exe` + PowerShell `Expand-Archive` `.zip` extraction, symlink-safe archive scanning, symlink-preserving atomic NTFS `.old` executable replacement, and caller-supplied `reqwest::Client` support for custom/corporate TLS roots.
- **`daemon`** (`daemon` feature, default on): Generic single-instance local IPC daemon host, client, protocol, and lifecycle stack — `DaemonHost` / `DaemonBackend` / `ChannelDaemonBackend` / `DaemonHostHandle`, authenticated wire frames (`AuthenticatedRequest`, `DaemonRequest<Cmd, Focus>`, `DaemonResponse<Ev>`, `DaemonStatus`, `DaemonRuntimeInfo`), persistent streaming `DaemonClient<Cmd, Focus, Ev>` (with `split()` and `into_channels()` TUI bridge), `try_connect_tui_at`, `ipc_roundtrip`, `query_daemon_status_at`, `stop_daemon_at`, `ensure_daemon_started_at` (detached spawn with bounded backoff), atomic `create_new` stale-aware `StartupLockGuard`, `0600` secret state persistence, Windows Named Pipe + Unix Domain Socket (with 90-byte `sun_path` XDG/tmp hash fallback) + loopback TCP transport, and bounded 4 MiB JSON-line framing.
- **`tls`** (`tls` feature, optional; `tls-ws` adds WebSocket `rustls::ClientConfig`): Corporate/custom extra PEM CA loading (app-specific `*_EXTRA_CA_PEM` file path or inline PEM, plus `SSL_CERT_FILE` and `NODE_EXTRA_CA_CERTS` fallbacks), per-certificate `rustls::RootCertStore` usability validation with warn-once skipping, `CaReport` diagnostics for `doctor`, unknown-issuer detection (`is_unknown_issuer`), and actionable recovery hints (`tls_trust_hint`).
- **`sync`** (`sync` feature, optional): Lock-free `SyncSharedState` (idle clock, `activity_seq`, auth-expiry pause, `WindowFocusState`), exponential jittered `ErrorBackoffState`, `idle_multiplier` (`1x` / `4x` / `10x`), `PeriodicBackoffTracker`, and generic per-endpoint `EndpointCircuitBreaker<K>` (`Closed` / `Open` / `HalfOpen`, `parse_retry_after_secs`).
- **`cli`** (`cli` feature, optional): Adaptive single/multi-thread Tokio runtime selection (`needs_multi_thread_runtime`, `run_with_adaptive_runtime` with 8 MiB Windows debug stack guard), fast-path version/help inspection (`try_fast_help_or_version`), structured `JsonErrorEnvelope`, and inline/file/stdin (`-`) text arguments (`read_text_input`, `read_required_text_input`).
- **`live_watch`** (`studio-watch` feature, optional, independent of `daemon`): `LiveWatcher` watches a file's parent directory through `notify` (120 ms debounce, 150 ms `FileStamp` polling when the OS watcher cannot start), and `ExternalChangeTracker` tells external edits from the app's own saves byte for byte, keeping "ignore this version" separate from the save-conflict baseline.
- **`secret_file`** (`daemon` or `studio-watch` feature): `write_secret_file_atomic` (`0600`), `cleanup_owned_state_file`, `ensure_parent`, and `dir_short_hash` for plain paths.

## Cargo Features

| Feature | Default | Description |
| --- | --- | --- |
| `updater` | Yes | Enables GitHub Releases self-updater (`bitefoundry_runtime::updater`) |
| `daemon` | Yes | Enables local IPC & daemon lifecycle primitives (`bitefoundry_runtime::daemon`) |
| `tls` | No | Enables extra-CA TLS client builder, `CaReport` diagnostics, and unknown-issuer hints (`bitefoundry_runtime::tls`) |
| `tls-ws` | No | Extends `tls` with `websocket_tls_config()` (`rustls-native-certs` + `webpki-roots`) |
| `sync` | No | Enables adaptive sync state, error/idle backoff, and generic circuit breaker (`bitefoundry_runtime::sync`) |
| `cli` | No | Enables CLI runtime selection, fast version/help check, and `JsonErrorEnvelope` (`bitefoundry_runtime::cli`) |
| `studio-watch` | No | Enables live file watching and shared secret-file helpers without `daemon` (`bitefoundry_runtime::live_watch`, `bitefoundry_runtime::secret_file`) |

## License

MIT
