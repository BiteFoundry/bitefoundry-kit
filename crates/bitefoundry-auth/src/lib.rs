//! Shared hardened OAuth2, OS keyring/`0600` token persistence, external token broker,
//! JWT claim inspection, and optional Microsoft 365 Entra ID auth primitives for BiteFoundry apps.
//!
//! # Feature layout
//!
//! - **Default (`default = []`)**: Lean core with zero `reqwest`, `chrono`, or `toml`
//!   dependencies — provides [`store`], [`pkce`], [`external`], and [`jwt`].
//! - **`m365`**: Enables [`m365`] (Microsoft Entra ID OAuth2 PKCE loopback, Device Code,
//!   Client Credentials, single-flight 401 refresh, Graph 403 scope diagnostics, and shared M365
//!   session discovery) using `bitefoundry-runtime`'s TLS extra-CA trust layer.
//!
//! ```
//! use bitefoundry_auth::pkce::{compute_pkce_s256, verify_oauth_state, PkceChallenge};
//! use bitefoundry_auth::store::{MemoryTokenStore, TokenStore};
//!
//! let pkce = PkceChallenge::generate();
//! assert_eq!(pkce.challenge, compute_pkce_s256(&pkce.verifier));
//! assert!(verify_oauth_state("state-123", "state-123"));
//! assert!(!verify_oauth_state("state-123", "state-456"));
//!
//! let store = MemoryTokenStore::<String>::new();
//! store.save(&"secret-token".to_string()).expect("save");
//! assert_eq!(store.load().expect("load").as_deref(), Some("secret-token"));
//! ```
//!
//! ## JWT claim inspection (unverified)
//!
//! ```rust
//! use bitefoundry_auth::jwt::{decode_jwt_claims_unverified, strip_bearer_prefix};
//!
//! let raw = "Bearer e30.eyJzdWIiOiJ1MSIsInNjcCI6IlVzZXIuUmVhZCBDaGF0LlJlYWQifQ.sig";
//! assert_eq!(strip_bearer_prefix(raw), "e30.eyJzdWIiOiJ1MSIsInNjcCI6IlVzZXIuUmVhZCBDaGF0LlJlYWQifQ.sig");
//! let claims = decode_jwt_claims_unverified(raw).expect("valid payload");
//! assert_eq!(claims.account_hint(), Some("u1"));
//! assert!(claims.has_scope("User.Read"));
//! assert_eq!(claims.missing_scopes(&["User.Read", "Mail.Send"]), vec!["Mail.Send"]);
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod external;
pub mod jwt;
pub mod pkce;
pub mod store;

#[cfg(feature = "m365")]
pub mod m365;

pub use external::{
    parse_external_token_payload, ExternalTokenBroker, ExternalTokenConfig, ExternalTokenSource,
    ResolvedExternalToken,
};
pub use jwt::{decode_jwt_claims_unverified, strip_bearer_prefix, JwtClaims};
pub use pkce::{
    await_loopback_callback, compute_pkce_s256, generate_oauth_state, open_browser_if_allowed,
    should_open_browser, verify_oauth_state, LoopbackCallbackResult, PkceChallenge,
};
pub use store::{
    write_atomic_0600, KeyringStoreConfig, KeyringTokenStore, MemoryTokenStore, TokenBackend,
    TokenStore, WINDOWS_CRED_MAX_BYTES,
};

#[cfg(feature = "m365")]
pub use m365::{
    discover_shared_m365_token_file, discover_shared_m365_tokens, explain_graph_403,
    looks_like_graph_403, DeviceCodePrompt, M365AppSpec, M365AuthManager, M365LoginOptions,
    M365Tokens, INSUFFICIENT_PERMISSIONS_PREFIX,
};

pub(crate) fn is_truthy_env(val: Option<&str>) -> bool {
    val.is_some_and(|v| {
        let trimmed = v.trim();
        trimmed.eq_ignore_ascii_case("1")
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("yes")
    })
}
