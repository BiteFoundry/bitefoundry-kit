# bitefoundry-serve

Hardened loopback-first Axum (`0.8`) HTTP server security middleware shared across BiteFoundry applications.

Enforces `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]`. The default build depends on `bitefoundry-runtime` (`studio-watch` only, without `daemon`) and the opt-in `mcp` feature on `bitefoundry-mcp`, so pin all `bitefoundry-*` git dependencies of an app to the same kit tag.

## Security Model

- **Loopback-first authentication**: Non-loopback binds without an explicit `--token` or with `--allow-keyless` are refused up front. Loopback binds default to a cryptographically random 32-byte (64-hex-char) per-session Bearer token unless `--allow-keyless` is explicitly chosen.
- **DNS-rebinding `Host` guard**: Loopback listeners reject foreign, malformed, or duplicate `Host` headers (and HTTP/2 `:authority`) with configurable status (`403 Forbidden` by default, or `421 Misdirected Request`).
- **CSRF / cross-origin guard**: Rejects foreign `Origin` headers and `Sec-Fetch-Site: cross-site` requests with `403 Forbidden` unless the exact normalized `Origin` is explicitly allowlisted.
- **Exact-origin CORS**: Never emits wildcard `*` CORS headers; opt-in allowlist only.
- **Constant-time authentication**: Compares `Authorization: Bearer <token>` (and optional `x-api-key`) via constant-time equality, exempting `OPTIONS` and configured health paths (`/health` by default).
- **Structured JSON errors**: Uniform `{"ok": false, "error": {"code": ..., "message": ...}}` envelopes plus `Content-Type: application/json` enforcement.
- **Graceful shutdown**: `Ctrl+C` and Unix `SIGTERM` shutdown built into `BoundServer::serve`.

## Modules

| Module | Key Types & Functions | Purpose |
| --- | --- | --- |
| [`config`](src/config.rs) | `ServeOptions`, `ServeAuth`, `ServeConfigError`, `validate_bind_and_auth`, `generate_session_token` | Bind address parsing, loopback/token policy enforcement, CSPRNG session token generation |
| [`guard`](src/guard.rs) | `RequestGuardConfig`, `request_guard_middleware`, `cors_layer`, `normalize_origin`, `is_loopback_host_header`, `origin_allowed` | DNS-rebinding `Host` guard, `Origin`/`Sec-Fetch-Site` CSRF guard, exact-origin CORS |
| [`auth`](src/auth.rs) | `AuthConfig`, `auth_middleware`, `constant_time_eq` | Constant-time Bearer & optional `x-api-key` authentication middleware |
| [`error`](src/error.rs) | `ApiError`, `ErrorEnvelope`, `ErrorBody`, `require_json_content_type`, `require_json_content_type_for_body` | Structured JSON error responses and JSON `Content-Type` validation |
| [`server`](src/server.rs) | `HardenedServeConfig`, `harden_router`, `BoundServer`, `ServeError`, `bind_and_serve`, `shutdown_signal` | Deterministic middleware layering, TCP binding, and graceful shutdown |
| [`studio_bridge`](src/studio_bridge.rs) | `StudioBridge`, `SelectionSnapshot`, `GotoRequest`, `fetch_selection`, `post_goto`, `trim_text_preview` | Two-route (`GET /api/selection`, `POST /api/goto`) bridge to a running Studio TUI on its own thread, `0600` per-user discovery files, and the matching loopback client |
| [`mcp`](src/mcp.rs) (feature `mcp`) | `mcp_router`, `default_http_mcp_config` | Stateless Streamable HTTP `POST /mcp` transport for `bitefoundry-mcp` handlers: MCP `2025-03-26` (incl. batches) and `2025-06-18`, `MCP-Protocol-Version` / `Accept` / `Content-Type` checks, body cap, read-only by default |

## License

MIT — see [LICENSE](LICENSE).
