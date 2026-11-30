//! Constant-time secret comparison and Bearer / `x-api-key` authentication middleware.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{header, Method},
    middleware::Next,
    response::Response,
};

use crate::{config::ServeAuth, error::ApiError};

/// Constant-time equality comparison for secrets such as Bearer tokens and API keys.
///
/// Always inspects every byte when lengths match so timing does not reveal prefix matches.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Configuration for [`auth_middleware`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// Active server authentication policy.
    pub auth: ServeAuth,
    /// When `true`, also accepts `x-api-key: <token>` in addition to `Authorization: Bearer <token>`.
    pub accept_x_api_key: bool,
    /// Request paths that bypass authentication (defaults to `["/health"]`).
    pub exempt_paths: Vec<String>,
}

impl AuthConfig {
    /// Creates an [`AuthConfig`] with default exempt path `["/health"]` and `accept_x_api_key = false`.
    pub fn new(auth: ServeAuth) -> Self {
        Self {
            auth,
            accept_x_api_key: false,
            exempt_paths: vec!["/health".to_string()],
        }
    }

    /// Configures whether `x-api-key` headers are accepted alongside `Authorization: Bearer`.
    #[must_use]
    pub fn with_accept_x_api_key(mut self, accept: bool) -> Self {
        self.accept_x_api_key = accept;
        self
    }

    /// Replaces the list of paths exempt from authentication.
    #[must_use]
    pub fn with_exempt_paths(mut self, paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.exempt_paths = paths.into_iter().map(Into::into).collect();
        self
    }
}

/// Axum middleware enforcing Bearer token (and optional `x-api-key`) authentication.
///
/// Exempts `OPTIONS` preflight requests and any path listed in `config.exempt_paths`.
/// On mismatch, returns a structured `401 Unauthorized` JSON [`ApiError`].
pub async fn auth_middleware(
    State(config): State<Arc<AuthConfig>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if request.method() == Method::OPTIONS
        || config
            .exempt_paths
            .iter()
            .any(|path| path == request.uri().path())
    {
        return Ok(next.run(request).await);
    }

    let Some(expected) = config.auth.token() else {
        return Ok(next.run(request).await);
    };

    if expected.is_empty() {
        return Err(ApiError::unauthorized("missing or invalid bearer token"));
    }

    let headers = request.headers();
    let bearer_ok = extract_bearer_token(headers)
        .is_some_and(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()));

    let x_api_key_ok = if config.accept_x_api_key {
        extract_x_api_key(headers)
            .is_some_and(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()))
    } else {
        false
    };

    if !(bearer_ok | x_api_key_ok) {
        let msg = if config.accept_x_api_key {
            "missing or invalid Authorization: Bearer <token> or x-api-key"
        } else {
            "missing or invalid Authorization: Bearer <token>"
        };
        return Err(ApiError::unauthorized(msg));
    }

    Ok(next.run(request).await)
}

fn extract_bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn extract_x_api_key(headers: &axum::http::HeaderMap) -> Option<&str> {
    let token = headers.get("x-api-key")?.to_str().ok()?.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};

    use super::*;

    #[test]
    fn constant_time_eq_compares_correctly() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"short", b"longer"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn extract_bearer_token_handles_case_and_rejects_other_schemes() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer abc123"),
        );
        assert_eq!(extract_bearer_token(&headers), Some("abc123"));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer   xyz789  "),
        );
        assert_eq!(extract_bearer_token(&headers), Some("xyz789"));

        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic dXNlcjpwYXNz"),
        );
        assert_eq!(extract_bearer_token(&headers), None);

        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer   "));
        assert_eq!(extract_bearer_token(&headers), None);
    }
}
