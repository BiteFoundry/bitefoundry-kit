# bitefoundry-runtime

Shared runtime infrastructure for BiteFoundry Rust CLI & TUI apps (`atlassian`, `teams`, `outlook`, `onenote`, `sharepoint`, `notion`, `obsidian`).

## Modules

- **`safe_text`** (always enabled): Zero-allocation (`Cow<'_, str>`) terminal & agent output sanitization (`sanitize_terminal_text`, `sanitize_terminal_inline`), zero-dependency Hangul NFD-to-NFC composition (`compose_hangul_nfd`), safe OS-openable URL validation (`is_openable_url`), and SQL `LIKE` escaping (`escape_like`). Strips ANSI/VT100 CSI, OSC, DCS/SOS/PM/APC, 2-byte ESC, 8-bit C1 sequences, bare `\r`, C0/C1 control characters, Trojan Source Bidi overrides/isolates, and invisible Unicode Tag block characters (`U+E0000..=U+E007F`).
- **`util`** (always enabled): Lowercase hex encoding (`hex_encode`), constant-time byte comparison (`constant_time_eq`), Windows verbatim prefix stripping (`strip_verbatim_prefix`), and existing-ancestor path canonicalization (`canonicalize_existing_ancestor`).
- **`updater`** (`updater` feature, default on): Verified GitHub Releases self-updater with repository slug validation, host-checked GitHub auth attachment, mandatory `SHA256SUMS.txt` integrity checking, Windows `System32\tar.exe` + PowerShell `Expand-Archive` `.zip` extraction, symlink-safe archive scanning, symlink-preserving atomic NTFS `.old` executable replacement, and caller-supplied `reqwest::Client` support for custom/corporate TLS roots.
- **`daemon`** (`daemon` feature, default on): Cross-platform local IPC daemon primitives — atomic `create_new` stale-aware startup lockfile (`StartupLockGuard`), atomic `0600` secret/state file persistence, Windows Named Pipe + Unix Domain Socket (with 90-byte `sun_path` XDG/tmp hash fallback) + loopback TCP transport (`IpcListener`, `IpcStream`), bounded 4 MiB JSON-line framing, fast liveness probes (`probe_endpoint_fast`), detached background spawning (`CREATE_NO_WINDOW | DETACHED_PROCESS` on Windows), and RAII attached-client counting.

## Cargo Features

| Feature | Default | Description |
| --- | --- | --- |
| `updater` | Yes | Enables GitHub Releases self-updater (`bitefoundry_runtime::updater`) |
| `daemon` | Yes | Enables local IPC & daemon lifecycle primitives (`bitefoundry_runtime::daemon`) |

## License

MIT
