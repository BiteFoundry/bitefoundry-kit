# bitefoundry-auth

Hardened OAuth2 PKCE, OS keyring/`0600` token persistence, external token brokers, unverified JWT diagnostics, and optional Microsoft 365 Entra ID authentication primitives for BiteFoundry apps.

Enforces `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` crate-wide with a 2-tier orthogonal feature layout:

- **`default = []`** — Lean core (`store`, `pkce`, `external`, `jwt`) with zero `reqwest`, `chrono`, or `toml` dependencies.
- **`m365`** — Microsoft 365 Entra ID OAuth2 flows, single-flight 401 refresh, Graph 403 scope diagnostics, and shared M365 session discovery (via `bitefoundry-runtime/tls`).

## Modules

| Module | Feature | Key Types & Functions | Purpose |
| --- | --- | --- | --- |
| [`store`](src/store/mod.rs) | Core | `TokenStore<T>`, `MemoryTokenStore<T>`, `KeyringStoreConfig`, `KeyringTokenStore<T>`, `TokenBackend`, `WINDOWS_CRED_MAX_BYTES`, `write_atomic_0600` | OS keyring persistence with Linux 800ms D-Bus timeout & socket probe, process failure latch, Windows 2,500-byte blob cap fallback, atomic `0600` file writes, and `*_DISABLE_KEYRING` support |
| [`pkce`](src/pkce.rs) | Core | `PkceChallenge`, `compute_pkce_s256`, `generate_oauth_state`, `verify_oauth_state`, `should_open_browser`, `open_browser_if_allowed`, `LoopbackCallbackResult`, `await_loopback_callback` | RFC 7636 PKCE `S256`, constant-time OAuth2 `state` verification, headless/SSH/opt-out browser guards, and loopback HTTP callback server |
| [`external`](src/external/mod.rs) | Core | `ExternalTokenConfig`, `ExternalTokenSource`, `ResolvedExternalToken`, `ExternalTokenBroker`, `parse_external_token_payload` | `*_ACCESS_TOKEN`, `*_TOKEN_FILE` `(mtime, len)` caching, and `*_TOKEN_REFRESH_CMD` execution with timeout, failure cooldown, and double-checked mutex |
| [`jwt`](src/jwt.rs) | Core | `JwtClaims`, `decode_jwt_claims_unverified`, `strip_bearer_prefix` | Safe zero-crypto Base64URL JWT payload parser for scope/role/expiry diagnostics |
| [`m365`](src/m365/mod.rs) | `m365` | `M365AppSpec`, `M365Tokens`, `DeviceCodePrompt`, `M365LoginOptions`, `M365AuthManager`, `explain_graph_403`, `looks_like_graph_403`, `discover_shared_m365_tokens`, `discover_shared_m365_token_file` | Entra ID PKCE loopback, Device Code, Client Credentials, single-flight 401 refresh rotation, Graph 403 explanations, and cross-app M365 session discovery |

## License

MIT — see [LICENSE](LICENSE).
