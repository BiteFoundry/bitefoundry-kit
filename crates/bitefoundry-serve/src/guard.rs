//! Request-level security guards: DNS-rebinding `Host` checks, `Origin` / `Sec-Fetch-Site`
//! CSRF protection, and exact-origin CORS.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{header, HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::Response,
};
use tower_http::cors::{AllowOrigin, CorsLayer};
use url::{Host, Url};

use crate::error::ApiError;

/// Canonical `scheme://host[:port]` form of an HTTP(S) origin.
///
/// Default ports (`:80` for `http`, `:443` for `https`) are normalized away and the scheme
/// and domain are lowercased. Returns `None` for non-HTTP(S) schemes, wildcards (`*`),
/// `null`, credentials, non-root paths, queries, fragments, or control characters.
pub fn normalize_origin(origin: &str) -> Option<String> {
    let trimmed = origin.trim();
    if trimmed.is_empty()
        || trimmed.contains('*')
        || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || !matches!(parsed.path(), "" | "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

/// Returns `true` when `host` (a `Host` header or HTTP/2 `:authority` value) names the
/// loopback interface: `localhost`, `127.0.0.0/8`, or `[::1]`, with an optional `:port`.
///
/// Rejects foreign domains (`evil.com`, `127.0.0.1.evil.com`), unspecified addresses
/// (`0.0.0.0`, `[::]`), empty values, bare trailing colons, credentials, and paths.
pub fn is_loopback_host_header(host: &str) -> bool {
    let Some(parsed) = parse_host_authority(host) else {
        return false;
    };
    match parsed.host() {
        Some(Host::Domain(name)) => {
            let bare = name.strip_suffix('.').unwrap_or(name);
            bare.eq_ignore_ascii_case("localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Returns `true` when `origin` normalizes to an exact entry in `allowed_origins`.
pub fn origin_allowed(origin: &str, allowed_origins: &[String]) -> bool {
    let Some(normalized) = normalize_origin(origin) else {
        return false;
    };
    allowed_origins
        .iter()
        .filter_map(|allowed| normalize_origin(allowed))
        .any(|allowed| allowed == normalized)
}

/// Configuration for [`request_guard_middleware`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestGuardConfig {
    /// When `true`, every request carrying a `Host` header (or URI authority) must target a
    /// loopback host (or an entry in `allowed_hosts`), blocking DNS-rebinding attacks.
    pub loopback_bind: bool,
    /// Canonical `scheme://host[:port]` browser origins explicitly permitted to call the API.
    pub allowed_origins: Vec<String>,
    /// Optional additional host names (without port) allowed alongside loopback hosts.
    pub allowed_hosts: Vec<String>,
    /// HTTP status code returned when a `Host` header is rejected.
    /// Defaults to `403 Forbidden`; set to `StatusCode::MISDIRECTED_REQUEST` (`421`) if desired.
    pub foreign_host_status: StatusCode,
}

impl Default for RequestGuardConfig {
    fn default() -> Self {
        Self {
            loopback_bind: true,
            allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
            foreign_host_status: StatusCode::FORBIDDEN,
        }
    }
}

impl RequestGuardConfig {
    /// Creates a [`RequestGuardConfig`], keeping only valid normalized origins.
    pub fn new(
        loopback_bind: bool,
        allowed_origins: impl IntoIterator<Item = impl AsRef<str>>,
        foreign_host_status: StatusCode,
    ) -> Self {
        let normalized = allowed_origins
            .into_iter()
            .filter_map(|o| normalize_origin(o.as_ref()))
            .collect();
        Self {
            loopback_bind,
            allowed_origins: normalized,
            allowed_hosts: Vec::new(),
            foreign_host_status,
        }
    }

    /// Appends extra allowed host names (e.g. from `--allowed-host`).
    #[must_use]
    pub fn with_allowed_hosts(
        mut self,
        hosts: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.allowed_hosts = hosts.into_iter().map(Into::into).collect();
        self
    }

    fn host_permitted(&self, host: &str) -> bool {
        if is_loopback_host_header(host) {
            return true;
        }
        let Some(candidate) = normalized_host_name(host) else {
            return false;
        };
        self.allowed_hosts
            .iter()
            .any(|extra| normalized_host_name(extra).is_some_and(|allowed| allowed == candidate))
    }
}

/// Axum middleware enforcing:
/// 1. DNS-rebinding `Host` header check when `config.loopback_bind == true`.
/// 2. Foreign `Origin` rejection (`403 Forbidden`) whenever `Origin` is present and not
///    explicitly listed in `config.allowed_origins`.
/// 3. `Sec-Fetch-Site: cross-site` rejection (`403 Forbidden`) unless `Origin` is present and
///    explicitly listed in `config.allowed_origins`.
pub async fn request_guard_middleware(
    State(config): State<Arc<RequestGuardConfig>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let headers = request.headers();

    if config.loopback_bind {
        let mut host_values = headers.get_all(header::HOST).iter();
        let host = match (host_values.next(), host_values.next()) {
            (Some(_), Some(_)) => {
                return Err(ApiError::new(
                    config.foreign_host_status,
                    "forbidden_host",
                    "duplicate Host headers are not allowed",
                ));
            }
            (Some(val), None) => match val.to_str() {
                Ok(h) => Some(h),
                Err(_) => {
                    return Err(ApiError::new(
                        config.foreign_host_status,
                        "forbidden_host",
                        "Host header is not valid UTF-8",
                    ));
                }
            },
            (None, _) => request.uri().authority().map(|a| a.as_str()),
        };

        if let Some(h) = host {
            if !config.host_permitted(h) {
                return Err(ApiError::new(
                    config.foreign_host_status,
                    "forbidden_host",
                    "Host header is not allowed for this loopback server",
                ));
            }
        }
    }

    let mut origin_values = headers.get_all(header::ORIGIN).iter();
    let origin_explicitly_allowed = match (origin_values.next(), origin_values.next()) {
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden_origin",
                "duplicate Origin headers are not allowed",
            ));
        }
        (Some(val), None) => {
            let allowed = val
                .to_str()
                .ok()
                .is_some_and(|raw| origin_allowed(raw, &config.allowed_origins));
            if !allowed {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden_origin",
                    "cross-origin request refused",
                ));
            }
            true
        }
        (None, _) => false,
    };

    if !origin_explicitly_allowed {
        let cross_site = headers.get_all("sec-fetch-site").iter().any(|v| {
            v.to_str()
                .ok()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("cross-site"))
        });
        if cross_site {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "cross_site_forbidden",
                "cross-site request refused",
            ));
        }
    }

    Ok(next.run(request).await)
}

/// Builds an exact-origin [`CorsLayer`] that never emits wildcard `*` headers.
///
/// Allowed origins may send `Accept`, `MCP-Protocol-Version` and `Mcp-Session-Id` (for
/// Streamable HTTP MCP clients) and read the `MCP-Protocol-Version` response header.
///
/// When `allowed_origins` is empty (or contains no valid origins), returns a bare
/// [`CorsLayer::new()`] that emits no `Access-Control-Allow-*` headers at all.
pub fn cors_layer(allowed_origins: &[String]) -> CorsLayer {
    let values: Vec<HeaderValue> = allowed_origins
        .iter()
        .filter_map(|o| normalize_origin(o))
        .filter_map(|o| HeaderValue::from_str(&o).ok())
        .collect();

    if values.is_empty() {
        CorsLayer::new()
    } else {
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(values))
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([
                header::CONTENT_TYPE,
                header::AUTHORIZATION,
                header::ACCEPT,
                HeaderName::from_static("x-api-key"),
                HeaderName::from_static("mcp-protocol-version"),
                HeaderName::from_static("mcp-session-id"),
            ])
            .expose_headers([HeaderName::from_static("mcp-protocol-version")])
    }
}

fn parse_host_authority(host: &str) -> Option<Url> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.ends_with(':')
        || trimmed.contains(['/', '@', '?', '#', '\\', ' '])
        || trimmed.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    let parsed = Url::parse(&format!("http://{trimmed}")).ok()?;
    if parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed)
}

fn normalized_host_name(host: &str) -> Option<String> {
    let trimmed = host.trim();
    if let Ok(ip) = trimmed.parse::<std::net::Ipv6Addr>() {
        return Some(format!("[{ip}]"));
    }
    let parsed = parse_host_authority(trimmed)?;
    match parsed.host()? {
        Host::Domain(name) => Some(name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()),
        Host::Ipv4(ip) => Some(ip.to_string()),
        Host::Ipv6(ip) => Some(format!("[{ip}]")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_origin_normalizes_valid_and_rejects_invalid() {
        assert_eq!(
            normalize_origin("http://localhost:3000"),
            Some("http://localhost:3000".to_string())
        );
        assert_eq!(
            normalize_origin("HTTPS://App.Example.COM:443/"),
            Some("https://app.example.com".to_string())
        );
        assert_eq!(
            normalize_origin("http://127.0.0.1:80"),
            Some("http://127.0.0.1".to_string())
        );
        assert_eq!(
            normalize_origin("http://[::1]:5173"),
            Some("http://[::1]:5173".to_string())
        );

        for invalid in [
            "",
            "null",
            "*",
            "https://*.example.com",
            "ftp://example.com",
            "file:///tmp/a.html",
            "http://localhost:3000/path",
            "http://localhost:3000?a=1",
            "http://localhost:3000#frag",
            "http://user:pass@localhost:3000",
            "http://local\thost:3000",
        ] {
            assert_eq!(normalize_origin(invalid), None, "should reject {invalid:?}");
        }
    }

    #[test]
    fn is_loopback_host_header_accepts_loopback_and_rejects_rebinding() {
        for ok in [
            "localhost",
            "LOCALHOST",
            "localhost:8788",
            "localhost.:8788",
            "127.0.0.1",
            "127.0.0.1:8788",
            "127.0.0.2:8788",
            "[::1]",
            "[::1]:8788",
        ] {
            assert!(is_loopback_host_header(ok), "should allow {ok:?}");
        }

        for bad in [
            "",
            "   ",
            "evil.com",
            "evil.com:8788",
            "127.0.0.1.evil.com",
            "127.0.0.1.evil.com:8788",
            "localhost.evil.com",
            "0.0.0.0:8788",
            "[::]:8788",
            "::1",
            "127.0.0.1:",
            "localhost:abc",
            "localhost:99999",
            "user@localhost:8788",
            "localhost/evil",
            "localhost?x=1",
            "localhost#frag",
        ] {
            assert!(!is_loopback_host_header(bad), "should reject {bad:?}");
        }
    }

    #[test]
    fn origin_allowed_matches_normalized_exact_origins() {
        let allowed = vec!["https://App.Example.COM:443".to_string()];
        assert!(origin_allowed("https://app.example.com", &allowed));
        assert!(origin_allowed("https://app.example.com:443", &allowed));
        assert!(!origin_allowed("http://app.example.com", &allowed));
        assert!(!origin_allowed("https://evil.example.com", &allowed));
        assert!(!origin_allowed("null", &allowed));
    }
}
