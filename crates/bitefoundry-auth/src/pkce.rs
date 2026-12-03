//! RFC 7636 PKCE (`S256`), constant-time OAuth2 state verification, browser-launch guards,
//! and loopback HTTP callback capture.

use std::{collections::HashMap, fmt, time::Duration};

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use bitefoundry_runtime::util::constant_time_eq;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use url::Url;

use crate::is_truthy_env;

/// RFC 7636 PKCE (`S256`) verifier and challenge pair.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    /// High-entropy code verifier sent during token exchange.
    pub verifier: String,
    /// `BASE64URL-NO-PAD(SHA256(ASCII(verifier)))` sent in the authorization URL.
    pub challenge: String,
}

impl fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceChallenge")
            .field("verifier", &"[REDACTED]")
            .field("challenge", &self.challenge)
            .finish()
    }
}

impl PkceChallenge {
    /// Generates a fresh cryptographically random RFC 7636 `S256` verifier/challenge pair.
    pub fn generate() -> Self {
        let verifier = generate_random_b64url(32);
        Self::from_verifier(verifier)
    }

    /// Computes a [`PkceChallenge`] from an explicit `verifier` (useful for deterministic tests).
    pub fn from_verifier(verifier: impl Into<String>) -> Self {
        let verifier = verifier.into();
        let challenge = compute_pkce_s256(&verifier);
        Self {
            verifier,
            challenge,
        }
    }

    /// Returns `"S256"`.
    pub fn method(&self) -> &'static str {
        "S256"
    }
}

/// Computes RFC 7636 PKCE `S256` challenge: `BASE64URL-NO-PAD(SHA256(ASCII(code_verifier)))`.
pub fn compute_pkce_s256(code_verifier: &str) -> String {
    let digest = Sha256::digest(code_verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Generates a cryptographically random URL-safe OAuth2 `state` token (192 bits of entropy).
pub fn generate_oauth_state() -> String {
    generate_random_b64url(24)
}

/// Verifies an OAuth2 `state` parameter in constant time.
///
/// Always returns `false` when `expected` is empty to prevent empty-state bypasses.
pub fn verify_oauth_state(expected: &str, actual: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    constant_time_eq(expected.as_bytes(), actual.as_bytes())
}

fn generate_random_b64url(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Pure, testable browser-launch heuristic checking headless / SSH / opt-out env vars.
pub fn should_open_browser_with_env(
    is_unix_non_macos: bool,
    no_browser_val: Option<&str>,
    ssh_connection: Option<&str>,
    display: Option<&str>,
    wayland_display: Option<&str>,
    wsl_distro_name: Option<&str>,
) -> bool {
    if is_truthy_env(no_browser_val) {
        return false;
    }
    let has_non_empty = |v: Option<&str>| v.is_some_and(|s| !s.trim().is_empty());
    if has_non_empty(ssh_connection) {
        return false;
    }
    if !is_unix_non_macos {
        return true;
    }
    has_non_empty(display) || has_non_empty(wayland_display) || has_non_empty(wsl_distro_name)
}

/// Returns `true` when launching a local browser is likely to succeed in the current environment.
///
/// Respects:
/// - `no_browser_env` (an app-specific `*_NO_BROWSER` env var name when provided)
/// - `SSH_CONNECTION` (suppresses browser launch on remote SSH sessions)
/// - `DISPLAY`, `WAYLAND_DISPLAY`, and `WSL_DISTRO_NAME` on non-macOS Unix systems
pub fn should_open_browser(no_browser_env: Option<&str>) -> bool {
    let no_browser_val = no_browser_env.and_then(|key| std::env::var(key).ok());
    should_open_browser_with_env(
        cfg!(all(unix, not(target_os = "macos"))),
        no_browser_val.as_deref(),
        std::env::var("SSH_CONNECTION").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("WSL_DISTRO_NAME").ok().as_deref(),
    )
}

/// Opens `url` in the system browser if [`should_open_browser`] permits it.
/// Returns `true` if a browser launch was attempted and reported success.
pub fn open_browser_if_allowed(url: &str, no_browser_env: Option<&str>) -> bool {
    open_if_safe(url, |url| {
        should_open_browser(no_browser_env) && open::that(url).is_ok()
    })
}

fn open_if_safe(url: &str, open: impl FnOnce(&str) -> bool) -> bool {
    bitefoundry_runtime::is_openable_url(url) && open(url.trim())
}

/// Verified authorization code and state returned by [`await_loopback_callback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackCallbackResult {
    /// Authorization code extracted from the callback query string.
    pub code: String,
    /// Verified OAuth2 `state` value echoed back by the identity provider.
    pub state: String,
}

/// Waits for a single valid OAuth2 redirect on `listener` within `timeout`.
///
/// - Ignores non-callback paths (e.g. `/favicon.ico`) with `404 Not Found`.
/// - Verifies `state` using constant-time [`verify_oauth_state`]; mismatches receive `400 Bad Request`
///   without aborting the listener.
/// - Immediately fails on provider `?error=...` redirects with a clean HTML error page.
/// - Sends a clean HTML success page naming `app_title` upon receiving a valid code.
pub async fn await_loopback_callback(
    listener: TcpListener,
    expected_state: &str,
    timeout: Duration,
    app_title: &str,
) -> Result<LoopbackCallbackResult> {
    if expected_state.is_empty() {
        bail!("OAuth loopback callback requires a non-empty expected state");
    }

    tokio::time::timeout(
        timeout,
        accept_loopback_callback(&listener, expected_state, app_title),
    )
    .await
    .map_err(|_| {
        anyhow!(
            "Timed out waiting for browser login callback ({}s).",
            timeout.as_secs()
        )
    })?
}

async fn accept_loopback_callback(
    listener: &TcpListener,
    expected_state: &str,
    app_title: &str,
) -> Result<LoopbackCallbackResult> {
    let escaped_title = html_escape(app_title);

    loop {
        let (mut socket, _) = listener
            .accept()
            .await
            .context("Failed to accept loopback callback connection")?;

        let mut buf = Vec::with_capacity(4096);
        let read_res = tokio::time::timeout(Duration::from_secs(5), async {
            let mut chunk = [0u8; 2048];
            loop {
                let n = socket.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 16384 {
                    break;
                }
            }
            Ok::<(), std::io::Error>(())
        })
        .await;

        if !matches!(read_res, Ok(Ok(()))) {
            let _ = write_http_response(
                &mut socket,
                "408 Request Timeout",
                "<!doctype html><html><body><h1>Request Timeout</h1></body></html>",
            )
            .await;
            continue;
        }

        let req_text = String::from_utf8_lossy(&buf);
        let first_line = req_text.lines().next().unwrap_or("");
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");

        let parsed = match Url::parse(&format!("http://localhost{target}")) {
            Ok(u) => u,
            Err(_) => {
                let _ = write_http_response(
                    &mut socket,
                    "400 Bad Request",
                    "<!doctype html><html><body><h1>Invalid request</h1></body></html>",
                )
                .await;
                continue;
            }
        };

        if !matches!(parsed.path(), "/" | "/callback") {
            let _ = write_http_response(
                &mut socket,
                "404 Not Found",
                "<!doctype html><html><body><h1>Not Found</h1></body></html>",
            )
            .await;
            continue;
        }

        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();

        if let Some(err) = params.get("error") {
            let desc = params.get("error_description").cloned().unwrap_or_default();
            let html = format!(
                "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{escaped_title} - Login Failed</title></head>\
                 <body style=\"font-family:sans-serif;padding:2rem\"><h2>{escaped_title} Login Failed</h2><p>{}: {}</p></body></html>",
                html_escape(err),
                html_escape(&desc)
            );
            let _ = write_http_response(&mut socket, "400 Bad Request", &html).await;
            bail!("Browser OAuth authentication failed ({err}): {desc}");
        }

        let state = params.get("state").map(String::as_str).unwrap_or("");
        if !verify_oauth_state(expected_state, state) {
            let html = format!(
                "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{escaped_title} - State Mismatch</title></head>\
                 <body style=\"font-family:sans-serif;padding:2rem\"><h2>State mismatch</h2><p>Security verification (state) did not match.</p></body></html>"
            );
            let _ = write_http_response(&mut socket, "400 Bad Request", &html).await;
            continue;
        }

        let code = match params.get("code").filter(|s| !s.is_empty()) {
            Some(c) => c.clone(),
            None => {
                let html = format!(
                    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{escaped_title} - Missing Code</title></head>\
                     <body style=\"font-family:sans-serif;padding:2rem\"><h2>Missing authorization code</h2><p>No authorization code was received.</p></body></html>"
                );
                let _ = write_http_response(&mut socket, "400 Bad Request", &html).await;
                continue;
            }
        };

        let success_html = format!(
            "<!doctype html>\
            <html lang=\"en\">\
            <head><meta charset=\"utf-8\"><title>{escaped_title} Login</title></head>\
            <body style=\"font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#f5f5f7;color:#1d1d1f\">\
              <div style=\"background:#fff;padding:2.5rem 3rem;border-radius:12px;box-shadow:0 4px 20px rgba(0,0,0,.08);text-align:center\">\
                <h1 style=\"margin:0 0 .5rem;color:#0078d4\">{escaped_title} Login Complete</h1>\
                <p style=\"margin:0;color:#555\">Authentication succeeded. You can close this window and return to the terminal.</p>\
              </div>\
            </body>\
            </html>"
        );
        let _ = write_http_response(&mut socket, "200 OK", &success_html).await;
        return Ok(LoopbackCallbackResult {
            code,
            state: state.to_string(),
        });
    }
}

async fn write_http_response(socket: &mut TcpStream, status: &str, body_html: &str) -> Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_html}",
        body_html.len()
    );
    socket.write_all(resp.as_bytes()).await?;
    socket.flush().await?;
    let _ = socket.shutdown().await;
    Ok(())
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_browser_targets_never_reach_the_opener() {
        for url in [
            "file:///note",
            r"\\server\share",
            "javascript:void(0)",
            "ms-msdt:test",
            "https://example.com\n",
        ] {
            assert!(!open_if_safe(url, |_| panic!("opener called for {url:?}")));
            assert!(!open_browser_if_allowed(url, None));
        }
        assert!(open_if_safe("https://example.com", |_| true));
    }

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b_vector() {
        // RFC 7636 Appendix B official test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        let pkce = PkceChallenge::from_verifier(verifier);
        assert_eq!(pkce.challenge, expected_challenge);
        assert_eq!(pkce.method(), "S256");

        let generated = PkceChallenge::generate();
        assert_eq!(generated.verifier.len(), 43);
        assert_eq!(generated.challenge, compute_pkce_s256(&generated.verifier));
        assert!(format!("{generated:?}").contains("[REDACTED]"));
    }

    #[test]
    fn oauth_state_verification_is_strict() {
        let state = generate_oauth_state();
        assert_eq!(state.len(), 32);
        assert!(verify_oauth_state(&state, &state));
        assert!(!verify_oauth_state(&state, "wrong-state"));
        assert!(!verify_oauth_state("", ""));
        assert!(!verify_oauth_state("abc", "ab"));
    }

    #[test]
    fn should_open_browser_respects_headless_ssh_and_opt_out() {
        assert!(!should_open_browser_with_env(
            false,
            Some("1"),
            None,
            None,
            None,
            None
        ));
        assert!(!should_open_browser_with_env(
            false,
            None,
            Some("10.0.0.1 1234 10.0.0.2 22"),
            Some(":0"),
            None,
            None
        ));
        assert!(should_open_browser_with_env(
            false, None, None, None, None, None
        ));
        // Linux without display/wayland/wsl -> headless.
        assert!(!should_open_browser_with_env(
            true, None, None, None, None, None
        ));
        assert!(should_open_browser_with_env(
            true,
            None,
            None,
            Some(":0"),
            None,
            None
        ));
        assert!(should_open_browser_with_env(
            true,
            None,
            None,
            None,
            Some("wayland-0"),
            None
        ));
        assert!(should_open_browser_with_env(
            true,
            None,
            None,
            None,
            None,
            Some("Ubuntu")
        ));
    }

    async fn send_raw_http(addr: std::net::SocketAddr, path: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        resp
    }

    #[tokio::test]
    async fn loopback_callback_handles_noise_bad_state_and_success() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = generate_oauth_state();
        let expected_state = state.clone();

        let server = tokio::spawn(async move {
            await_loopback_callback(
                listener,
                &expected_state,
                Duration::from_secs(5),
                "Test App",
            )
            .await
        });

        // 1. Browser favicon probe gets 404 and server continues listening.
        let fav = send_raw_http(addr, "/favicon.ico").await;
        assert!(fav.starts_with("HTTP/1.1 404 Not Found"), "{fav}");

        // 2. Mismatched state gets 400 and server continues listening.
        let bad = send_raw_http(addr, "/callback?code=evil&state=wrong").await;
        assert!(bad.starts_with("HTTP/1.1 400 Bad Request"), "{bad}");

        // 3. Valid state & code succeeds with 200 OK and app title.
        let ok = send_raw_http(addr, &format!("/callback?code=auth-code-42&state={state}")).await;
        assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok}");
        assert!(ok.contains("Test App Login Complete"), "{ok}");

        let result = server.await.unwrap().unwrap();
        assert_eq!(result.code, "auth-code-42");
        assert_eq!(result.state, state);
    }

    #[tokio::test]
    async fn loopback_callback_surfaces_provider_error() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            await_loopback_callback(listener, "state-1", Duration::from_secs(5), "Test <App>").await
        });

        let resp = send_raw_http(
            addr,
            "/?error=access_denied&error_description=User%20cancelled",
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 400 Bad Request"), "{resp}");
        assert!(resp.contains("Test &lt;App&gt;"), "{resp}");

        let err = server.await.unwrap().unwrap_err().to_string();
        assert!(err.contains("access_denied"), "{err}");
    }
}
