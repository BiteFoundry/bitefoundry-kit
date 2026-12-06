//! Server bind address, origin validation, and authentication startup policy.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::http::StatusCode;
use rand::{rngs::OsRng, RngCore};

use crate::guard::normalize_origin;

/// Default loopback interface address (`127.0.0.1`).
pub const DEFAULT_BIND: &str = "127.0.0.1";

/// Startup options for a hardened BiteFoundry HTTP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeOptions {
    /// Interface IP address (or `"localhost"`) to bind. Defaults to `"127.0.0.1"`.
    pub bind: String,
    /// TCP port to listen on. `0` asks the OS for an ephemeral port.
    pub port: u16,
    /// Explicit Bearer token (`--token`). Required on non-loopback binds.
    pub token: Option<String>,
    /// Opt-in keyless mode (`--allow-keyless`) for loopback binds only.
    /// Rejected on non-loopback binds and when combined with `token`.
    pub allow_keyless: bool,
    /// Exact allowed browser `Origin` headers (`scheme://host[:port]`, no wildcards).
    pub allowed_origins: Vec<String>,
    /// When `true`, `x-api-key: <token>` is accepted in addition to `Authorization: Bearer <token>`.
    pub accept_x_api_key: bool,
    /// HTTP status code returned when a loopback server rejects a foreign `Host` header.
    /// Defaults to `403 Forbidden`; set to `StatusCode::MISDIRECTED_REQUEST` (`421`) if preferred.
    pub foreign_host_status: StatusCode,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.to_string(),
            port: 0,
            token: None,
            allow_keyless: false,
            allowed_origins: Vec::new(),
            accept_x_api_key: false,
            foreign_host_status: StatusCode::FORBIDDEN,
        }
    }
}

impl ServeOptions {
    /// Creates default loopback options bound to `127.0.0.1:<port>`.
    pub fn loopback(port: u16) -> Self {
        Self {
            port,
            ..Self::default()
        }
    }
}

/// Authentication mode resolved once at server startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeAuth {
    /// Operator supplied an explicit secret token.
    Token(String),
    /// Loopback bind without an explicit token: a random 32-byte per-session token was generated.
    GeneratedToken(String),
    /// Loopback bind with `allow_keyless == true`: no token required.
    Keyless,
}

impl ServeAuth {
    /// Returns the active secret token, or `None` in [`ServeAuth::Keyless`] mode.
    pub fn token(&self) -> Option<&str> {
        match self {
            Self::Token(token) | Self::GeneratedToken(token) => Some(token.as_str()),
            Self::Keyless => None,
        }
    }

    /// Returns `true` when running in [`ServeAuth::Keyless`] mode.
    pub fn is_keyless(&self) -> bool {
        matches!(self, Self::Keyless)
    }

    /// Returns `true` when the token was freshly generated for this session.
    pub fn is_generated(&self) -> bool {
        matches!(self, Self::GeneratedToken(_))
    }
}

/// Configuration errors returned by [`validate_bind_and_auth`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServeConfigError {
    #[error("invalid bind address '{bind}:{port}': {detail}")]
    InvalidBindAddress {
        bind: String,
        port: u16,
        detail: String,
    },
    #[error("refusing to bind non-loopback address {addr} without an explicit auth token")]
    NonLoopbackRequiresToken { addr: SocketAddr },
    #[error(
        "refusing to bind non-loopback address {addr} with --allow-keyless; non-loopback binds always require an explicit auth token"
    )]
    NonLoopbackKeylessForbidden { addr: SocketAddr },
    #[error("--allow-keyless cannot be combined with an explicit auth token")]
    TokenAndKeylessConflict,
    #[error(
        "invalid allowed origin '{origin}': expected exact http(s)://host[:port] with no path, query, fragment, credentials, or wildcard"
    )]
    InvalidOrigin { origin: String },
}

/// Parses `bind` and `port` into a [`SocketAddr`], validates `allowed_origins`, and resolves
/// the [`ServeAuth`] startup policy.
///
/// Security invariants:
/// - Non-loopback binds with `allow_keyless == true` are ALWAYS rejected.
/// - Non-loopback binds without a non-empty `token` are ALWAYS rejected.
/// - Combining `token` and `allow_keyless == true` is rejected.
/// - Loopback binds with no `token` and `allow_keyless == false` generate a 32-byte random hex token.
pub fn validate_bind_and_auth(
    opts: &ServeOptions,
) -> Result<(SocketAddr, ServeAuth), ServeConfigError> {
    let addr = parse_bind_addr(&opts.bind, opts.port)?;

    for origin in &opts.allowed_origins {
        if normalize_origin(origin).is_none() {
            return Err(ServeConfigError::InvalidOrigin {
                origin: origin.clone(),
            });
        }
    }

    let clean_token = opts
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());

    if !addr.ip().is_loopback() {
        if opts.allow_keyless {
            return Err(ServeConfigError::NonLoopbackKeylessForbidden { addr });
        }
        return match clean_token {
            Some(tok) => Ok((addr, ServeAuth::Token(tok.to_string()))),
            None => Err(ServeConfigError::NonLoopbackRequiresToken { addr }),
        };
    }

    match (clean_token, opts.allow_keyless) {
        (Some(_), true) => Err(ServeConfigError::TokenAndKeylessConflict),
        (Some(tok), false) => Ok((addr, ServeAuth::Token(tok.to_string()))),
        (None, true) => Ok((addr, ServeAuth::Keyless)),
        (None, false) => Ok((addr, ServeAuth::GeneratedToken(generate_session_token()))),
    }
}

/// Generates 32 cryptographically random bytes from the OS CSPRNG, encoded as 64 lowercase hex characters.
pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex_encode(&bytes)
}

fn parse_bind_addr(bind: &str, port: u16) -> Result<SocketAddr, ServeConfigError> {
    let trimmed = bind.trim();
    if trimmed.is_empty() {
        return Err(ServeConfigError::InvalidBindAddress {
            bind: bind.to_string(),
            port,
            detail: "bind address is empty".to_string(),
        });
    }

    if trimmed.eq_ignore_ascii_case("localhost") {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }

    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);

    bare.parse::<IpAddr>()
        .map(|ip| SocketAddr::new(ip, port))
        .map_err(|err| ServeConfigError::InvalidBindAddress {
            bind: bind.to_string(),
            port,
            detail: err.to_string(),
        })
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_loopback_without_token_is_rejected() {
        let opts = ServeOptions {
            bind: "0.0.0.0".to_string(),
            port: 8788,
            ..ServeOptions::default()
        };
        let err = validate_bind_and_auth(&opts).unwrap_err();
        assert!(matches!(
            err,
            ServeConfigError::NonLoopbackRequiresToken { .. }
        ));
    }

    #[test]
    fn non_loopback_with_blank_token_is_rejected() {
        let opts = ServeOptions {
            bind: "192.168.1.20".to_string(),
            port: 8788,
            token: Some("   ".to_string()),
            ..ServeOptions::default()
        };
        let err = validate_bind_and_auth(&opts).unwrap_err();
        assert!(matches!(
            err,
            ServeConfigError::NonLoopbackRequiresToken { .. }
        ));
    }

    #[test]
    fn non_loopback_with_allow_keyless_is_rejected() {
        let opts = ServeOptions {
            bind: "0.0.0.0".to_string(),
            port: 8788,
            allow_keyless: true,
            ..ServeOptions::default()
        };
        let err = validate_bind_and_auth(&opts).unwrap_err();
        assert!(matches!(
            err,
            ServeConfigError::NonLoopbackKeylessForbidden { .. }
        ));
    }

    #[test]
    fn non_loopback_with_explicit_token_succeeds() {
        let opts = ServeOptions {
            bind: "0.0.0.0".to_string(),
            port: 8788,
            token: Some("  super-secret  ".to_string()),
            ..ServeOptions::default()
        };
        let (addr, auth) = validate_bind_and_auth(&opts).unwrap();
        assert_eq!(addr.to_string(), "0.0.0.0:8788");
        assert_eq!(auth, ServeAuth::Token("super-secret".to_string()));
    }

    #[test]
    fn loopback_auto_generates_64_hex_char_token() {
        let opts = ServeOptions::loopback(8788);
        let (addr, auth) = validate_bind_and_auth(&opts).unwrap();
        assert_eq!(addr.to_string(), "127.0.0.1:8788");
        assert!(auth.is_generated());
        let token = auth.token().unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));

        let (_, auth2) = validate_bind_and_auth(&opts).unwrap();
        assert_ne!(auth.token(), auth2.token());
    }

    #[test]
    fn loopback_ipv6_and_localhost_are_accepted() {
        for bind in ["::1", "[::1]", "localhost", "127.0.0.2"] {
            let opts = ServeOptions {
                bind: bind.to_string(),
                port: 9000,
                allow_keyless: true,
                ..ServeOptions::default()
            };
            let (addr, auth) = validate_bind_and_auth(&opts).unwrap();
            assert!(addr.ip().is_loopback(), "expected loopback for {bind}");
            assert_eq!(auth, ServeAuth::Keyless);
        }
    }

    #[test]
    fn token_and_keyless_conflict_is_rejected() {
        let opts = ServeOptions {
            bind: "127.0.0.1".to_string(),
            port: 8788,
            token: Some("secret".to_string()),
            allow_keyless: true,
            ..ServeOptions::default()
        };
        assert_eq!(
            validate_bind_and_auth(&opts).unwrap_err(),
            ServeConfigError::TokenAndKeylessConflict
        );
    }

    #[test]
    fn auth_errors_do_not_name_an_app_specific_token_flag() {
        let addr: SocketAddr = "0.0.0.0:8788".parse().unwrap();
        for err in [
            ServeConfigError::NonLoopbackRequiresToken { addr },
            ServeConfigError::NonLoopbackKeylessForbidden { addr },
            ServeConfigError::TokenAndKeylessConflict,
        ] {
            let message = err.to_string();
            assert!(!message.contains("--token"), "{message}");
            assert!(message.contains("explicit auth token"), "{message}");
        }
    }

    #[test]
    fn invalid_origin_is_rejected_up_front() {
        let opts = ServeOptions {
            bind: "127.0.0.1".to_string(),
            port: 8788,
            allowed_origins: vec!["https://*.example.com".to_string()],
            ..ServeOptions::default()
        };
        assert!(matches!(
            validate_bind_and_auth(&opts).unwrap_err(),
            ServeConfigError::InvalidOrigin { .. }
        ));
    }
}
