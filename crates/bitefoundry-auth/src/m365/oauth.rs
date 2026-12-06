//! Microsoft Entra ID `/oauth2/v2.0/{authorize,token,devicecode}` flows and single-flight refresh.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use bitefoundry_runtime::tls::{load_extra_cas, LoadedExtraCas};
use tokio::{net::TcpListener, sync::RwLock};
use url::Url;

use crate::{
    external::{ExternalTokenBroker, ResolvedExternalToken},
    jwt::decode_jwt_claims_unverified,
    pkce::{await_loopback_callback, generate_oauth_state, open_browser_if_allowed, PkceChallenge},
    store::{KeyringTokenStore, TokenStore},
};

use super::{
    http::{build_m365_tokens, poll_device_code_token, post_token_form, request_device_code},
    DeviceCodePrompt, M365AppSpec, M365Tokens, DEFAULT_ENTRA_AUTH_BASE_URL,
    DEFAULT_GRAPH_CLIENT_SCOPE,
};

const DEFAULT_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_REFRESH_LEEWAY: Duration = Duration::from_secs(90);

/// Optional overrides for interactive Microsoft 365 login flows.
#[derive(Debug, Clone, Default)]
pub struct M365LoginOptions {
    /// Override Entra ID application (client) ID.
    pub client_id: Option<String>,
    /// Override Entra ID tenant ID.
    pub tenant_id: Option<String>,
    /// Override delegated OAuth2 scopes.
    pub scopes: Option<Vec<String>>,
    /// Preferred loopback TCP port for PKCE callback (`None` selects an ephemeral port).
    pub loopback_port: Option<u16>,
    /// Timeout waiting for loopback redirect (defaults to 300 seconds).
    pub callback_timeout: Option<Duration>,
}

/// Microsoft 365 Entra ID authentication manager supporting PKCE loopback, Device Code,
/// Client Credentials, external token brokers, and single-flight 401 refresh-token rotation.
#[derive(Clone)]
pub struct M365AuthManager {
    spec: M365AppSpec,
    auth_base_url: String,
    /// Built on first network use so token reads never pay for TLS client setup.
    pub(super) http: Arc<OnceLock<reqwest::Client>>,
    extra_cas: LoadedExtraCas,
    store: Arc<dyn TokenStore<M365Tokens>>,
    external: ExternalTokenBroker,
    tokens: Arc<RwLock<Option<M365Tokens>>>,
    refresh_mutex: Arc<tokio::sync::Mutex<()>>,
}

impl M365AuthManager {
    /// Creates an [`M365AuthManager`] backed by [`KeyringTokenStore`] and extra-CA TLS roots.
    pub fn new(spec: M365AppSpec) -> Result<Self> {
        let store: Arc<dyn TokenStore<M365Tokens>> = Arc::new(
            KeyringTokenStore::<M365Tokens>::new(spec.keyring_store_config()),
        );
        Self::with_store(spec, store)
    }

    /// Creates an [`M365AuthManager`] backed by a custom [`TokenStore`] (e.g. `MemoryTokenStore`).
    pub fn with_store(spec: M365AppSpec, store: Arc<dyn TokenStore<M365Tokens>>) -> Result<Self> {
        let external = ExternalTokenBroker::new(spec.external_token_config());
        let loaded = if external.has_external_source() {
            None
        } else {
            store.load()?
        };
        let extra_cas = load_extra_cas(&spec.extra_ca_config())?;
        Ok(Self {
            spec,
            auth_base_url: DEFAULT_ENTRA_AUTH_BASE_URL.to_string(),
            http: Arc::new(OnceLock::new()),
            extra_cas,
            store,
            external,
            tokens: Arc::new(RwLock::new(loaded)),
            refresh_mutex: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// Overrides the Entra ID authority base URL (e.g. sovereign cloud or local test server).
    pub fn with_auth_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.auth_base_url = base_url.into();
        self
    }

    /// Replaces the [`ExternalTokenBroker`] (e.g. to inject config-file overrides).
    pub fn with_external_broker(mut self, external: ExternalTokenBroker) -> Self {
        self.external = external;
        self
    }

    /// Returns the application's [`M365AppSpec`].
    pub fn spec(&self) -> &M365AppSpec {
        &self.spec
    }

    /// Returns the Entra ID `/oauth2/v2.0/authorize` endpoint for `tenant_id`.
    pub fn authorize_endpoint(&self, tenant_id: &str) -> String {
        format!(
            "{}/{}/oauth2/v2.0/authorize",
            self.auth_base_url.trim_end_matches('/'),
            tenant_id
        )
    }

    /// Returns the Entra ID `/oauth2/v2.0/token` endpoint for `tenant_id`.
    pub fn token_endpoint(&self, tenant_id: &str) -> String {
        format!(
            "{}/{}/oauth2/v2.0/token",
            self.auth_base_url.trim_end_matches('/'),
            tenant_id
        )
    }

    /// Returns the Entra ID `/oauth2/v2.0/devicecode` endpoint for `tenant_id`.
    pub fn devicecode_endpoint(&self, tenant_id: &str) -> String {
        format!(
            "{}/{}/oauth2/v2.0/devicecode",
            self.auth_base_url.trim_end_matches('/'),
            tenant_id
        )
    }

    /// Returns the currently cached or stored tokens (without performing network refresh).
    pub async fn current_tokens(&self) -> Result<Option<M365Tokens>> {
        if let Some(ext) = self.external.load_configured()? {
            return Ok(Some(self.external_to_m365_tokens(ext)));
        }
        if let Some(tok) = self.tokens.read().await.clone() {
            return Ok(Some(tok));
        }
        if let Some(disk) = self.store.load()? {
            *self.tokens.write().await = Some(disk.clone());
            return Ok(Some(disk));
        }
        Ok(None)
    }

    /// Persists `tokens` to the backing store and updates the in-memory cache.
    pub async fn store_tokens(&self, tokens: M365Tokens) -> Result<M365Tokens> {
        let mut guard = self.tokens.write().await;
        self.store.save(&tokens)?;
        *guard = Some(tokens.clone());
        Ok(tokens)
    }

    /// Clears both the in-memory cache and backing token store.
    pub async fn logout(&self) -> Result<()> {
        let mut guard = self.tokens.write().await;
        *guard = None;
        self.store.clear()
    }

    /// Runs interactive OAuth2 Authorization Code + PKCE (`S256`) loopback flow.
    pub async fn login_pkce_loopback(&self, opts: &M365LoginOptions) -> Result<M365Tokens> {
        let client_id = self.resolve_client_id(opts.client_id.as_deref());
        let tenant_id = self.resolve_tenant_id(opts.tenant_id.as_deref());
        let scope = self.resolve_scopes_string(opts.scopes.as_deref());

        let pkce = PkceChallenge::generate();
        let state = generate_oauth_state();

        let bind_port = opts.loopback_port.unwrap_or(0);
        let listener = TcpListener::bind(("127.0.0.1", bind_port))
            .await
            .with_context(|| {
                format!("Failed to bind local callback port (127.0.0.1:{bind_port})")
            })?;
        let actual_port = listener.local_addr()?.port();
        let redirect_uri = format!("http://localhost:{actual_port}");

        let mut auth_url = Url::parse(&self.authorize_endpoint(&tenant_id))
            .context("Failed to build Entra ID authorize URL")?;
        auth_url
            .query_pairs_mut()
            .append_pair("client_id", &client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_mode", "query")
            .append_pair("scope", &scope)
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", pkce.method());

        let no_browser_env = self.spec.no_browser_env();
        let opened = open_browser_if_allowed(auth_url.as_str(), Some(&no_browser_env));
        eprintln!("{}", format_pkce_browser_notice(auth_url.as_str(), opened));

        let callback = await_loopback_callback(
            listener,
            &state,
            opts.callback_timeout.unwrap_or(DEFAULT_CALLBACK_TIMEOUT),
            &self.spec.app_name,
        )
        .await?;

        let token_url = self.token_endpoint(&tenant_id);
        let params = [
            ("client_id", client_id.as_str()),
            ("grant_type", "authorization_code"),
            ("code", callback.code.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", pkce.verifier.as_str()),
            ("scope", scope.as_str()),
        ];
        let resp = post_token_form(self.http()?, &self.spec, &token_url, &params).await?;
        let tokens = build_m365_tokens(resp, &client_id, &tenant_id, Some(&scope), None);
        self.store_tokens(tokens).await
    }

    /// Runs OAuth2 Device Code Flow, invoking `on_prompt` once with the user code and URL, then
    /// polling `/oauth2/v2.0/token` until authorization succeeds, expires, or is declined.
    pub async fn login_device_code<F>(
        &self,
        opts: &M365LoginOptions,
        on_prompt: F,
    ) -> Result<M365Tokens>
    where
        F: FnOnce(&DeviceCodePrompt),
    {
        let client_id = self.resolve_client_id(opts.client_id.as_deref());
        let tenant_id = self.resolve_tenant_id(opts.tenant_id.as_deref());
        let scope = self.resolve_scopes_string(opts.scopes.as_deref());
        let device_url = self.devicecode_endpoint(&tenant_id);
        let token_url = self.token_endpoint(&tenant_id);

        let dc =
            request_device_code(self.http()?, &self.spec, &device_url, &client_id, &scope).await?;
        let interval_secs = dc.interval.unwrap_or(5).max(1);
        let expires_in_secs = dc.expires_in.max(30) as u64;
        let prompt = DeviceCodePrompt {
            user_code: dc.user_code,
            verification_uri: dc.verification_uri.clone(),
            message: dc.message,
            expires_in_secs,
            interval_secs,
        };
        on_prompt(&prompt);

        let no_browser_env = self.spec.no_browser_env();
        let _ = open_browser_if_allowed(&dc.verification_uri, Some(&no_browser_env));

        let resp = poll_device_code_token(
            self.http()?,
            &self.spec,
            &token_url,
            &client_id,
            &dc.device_code,
            interval_secs,
            expires_in_secs,
        )
        .await?;
        let tokens = build_m365_tokens(resp, &client_id, &tenant_id, Some(&scope), None);
        self.store_tokens(tokens).await
    }

    /// Runs OAuth2 Client Credentials flow (`grant_type=client_credentials`) against Microsoft Graph.
    pub async fn login_client_credentials(
        &self,
        client_id: Option<&str>,
        tenant_id: Option<&str>,
        client_secret: &str,
    ) -> Result<M365Tokens> {
        let client_id = self.resolve_client_id(client_id);
        let tenant_id = self.resolve_tenant_id(tenant_id);
        let token_url = self.token_endpoint(&tenant_id);
        let params = [
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret),
            ("grant_type", "client_credentials"),
            ("scope", DEFAULT_GRAPH_CLIENT_SCOPE),
        ];
        let resp = post_token_form(self.http()?, &self.spec, &token_url, &params).await?;
        let tokens = build_m365_tokens(
            resp,
            &client_id,
            &tenant_id,
            Some(DEFAULT_GRAPH_CLIENT_SCOPE),
            None,
        );
        self.store_tokens(tokens).await
    }

    /// Returns a valid Bearer access token, refreshing automatically when within 90 seconds of expiry.
    pub async fn valid_access_token(&self) -> Result<String> {
        if let Some(ext) = self.external.load_configured()? {
            if !ext.is_expired_within(DEFAULT_REFRESH_LEEWAY) {
                return Ok(ext.access_token);
            }
            if self.external.has_refresh_cmd() {
                let refreshed = self.external.refresh_via_command(Some(&ext), true).await?;
                return Ok(refreshed.access_token);
            }
            if !ext.is_expired_within(Duration::ZERO) {
                return Ok(ext.access_token);
            }
            bail!(
                "External access token expired. Refresh it or configure {}.",
                self.external.config().refresh_cmd_env
            );
        }

        if self.external.has_refresh_cmd() {
            let refreshed = self.external.refresh_via_command(None, true).await?;
            return Ok(refreshed.access_token);
        }

        if let Some(tok) = self.current_tokens().await? {
            if !tok.is_expired_within(DEFAULT_REFRESH_LEEWAY) {
                return Ok(tok.access_token);
            }
            if tok.has_refresh_token() {
                let refreshed = self
                    .refresh_oauth_serialized(None, Some(DEFAULT_REFRESH_LEEWAY), None)
                    .await?;
                return Ok(refreshed.access_token);
            }
            if !tok.is_expired_within(Duration::ZERO) {
                return Ok(tok.access_token);
            }
            bail!(
                "Stored {} session expired without a refresh token. Run login again.",
                self.spec.app_name
            );
        }

        bail!("Not logged in to {}.", self.spec.app_name)
    }

    /// Forces an OAuth2 refresh-token exchange under [`Self::refresh_mutex`].
    pub async fn refresh_tokens(&self, scopes_override: Option<&[String]>) -> Result<M365Tokens> {
        self.refresh_oauth_serialized(None, None, scopes_override)
            .await
    }

    /// Single-flight 401 refresh: serializes concurrent callers behind `tokio::sync::Mutex` and
    /// skips redundant network calls if another task or external store already rotated away from
    /// `failed_access_token`.
    pub async fn refresh_on_401(&self, failed_access_token: &str) -> Result<M365Tokens> {
        if self.external.has_refresh_cmd() {
            let current = self.external.load_configured().ok().flatten();
            if let Some(ref cur) = current {
                if cur.access_token != failed_access_token
                    && !cur.is_expired_within(Duration::from_secs(30))
                {
                    return Ok(self.external_to_m365_tokens(cur.clone()));
                }
            }
            let refreshed = self
                .external
                .refresh_via_command(current.as_ref(), false)
                .await?;
            if refreshed.access_token == failed_access_token {
                bail!("External token refresh returned the same rejected token.");
            }
            return Ok(self.external_to_m365_tokens(refreshed));
        }

        self.refresh_oauth_serialized(Some(failed_access_token), None, None)
            .await
    }

    async fn refresh_oauth_serialized(
        &self,
        expected_failed_token: Option<&str>,
        min_valid_leeway: Option<Duration>,
        scopes_override: Option<&[String]>,
    ) -> Result<M365Tokens> {
        let _refresh_guard = self.refresh_mutex.lock().await;

        let current_opt = self.tokens.read().await.clone();
        if let Some(failed_tok) = expected_failed_token {
            if let Some(ref cur) = current_opt {
                if cur.access_token != failed_tok && !cur.is_expired_within(Duration::from_secs(30))
                {
                    return Ok(cur.clone());
                }
            }
            if let Ok(Some(disk_tok)) = self.store.load() {
                if disk_tok.access_token != failed_tok
                    && !disk_tok.is_expired_within(Duration::from_secs(10))
                {
                    *self.tokens.write().await = Some(disk_tok.clone());
                    return Ok(disk_tok);
                }
            }
        } else if let Some(leeway) = min_valid_leeway {
            if let Some(ref cur) = current_opt {
                if !cur.is_expired_within(leeway) {
                    return Ok(cur.clone());
                }
            }
        }

        let current = match current_opt {
            Some(tok) => tok,
            None => self.store.load()?.ok_or_else(|| {
                anyhow!("No stored {} tokens found to refresh.", self.spec.app_name)
            })?,
        };

        let rt = current
            .refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "Cannot refresh {} token (no refresh_token stored).",
                    self.spec.app_name
                )
            })?;

        let tenant_id = if current.tenant_id.trim().is_empty() {
            self.spec.default_tenant_id.as_str()
        } else {
            current.tenant_id.as_str()
        };
        let client_id = if current.client_id.trim().is_empty() {
            self.spec.default_client_id.as_str()
        } else {
            current.client_id.as_str()
        };
        let scope = self.resolve_scopes_string(scopes_override);
        let token_url = self.token_endpoint(tenant_id);
        let params = [
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", rt),
            ("scope", scope.as_str()),
        ];

        let resp = post_token_form(self.http()?, &self.spec, &token_url, &params).await?;
        let updated = build_m365_tokens(resp, client_id, tenant_id, Some(&scope), Some(&current));
        let mut guard = self.tokens.write().await;
        self.store.save(&updated)?;
        *guard = Some(updated.clone());
        Ok(updated)
    }

    fn http(&self) -> Result<&reqwest::Client> {
        if let Some(client) = self.http.get() {
            return Ok(client);
        }
        let mut builder = reqwest::Client::builder().timeout(DEFAULT_HTTP_TIMEOUT);
        if let Some(user_agent) = self.spec.extra_ca_config().user_agent {
            builder = builder.user_agent(user_agent);
        }
        let built = self
            .extra_cas
            .apply_to_builder(builder)?
            .build()
            .context("Failed to initialize Entra ID HTTP client")?;
        Ok(self.http.get_or_init(|| built))
    }

    fn resolve_client_id(&self, override_id: Option<&str>) -> String {
        override_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.spec.default_client_id)
            .to_string()
    }

    fn resolve_tenant_id(&self, override_id: Option<&str>) -> String {
        override_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.spec.default_tenant_id)
            .to_string()
    }

    fn resolve_scopes_string(&self, override_scopes: Option<&[String]>) -> String {
        match override_scopes {
            Some(scopes) if !scopes.is_empty() => scopes.join(" "),
            _ => self.spec.scopes_string(),
        }
    }

    fn external_to_m365_tokens(&self, ext: ResolvedExternalToken) -> M365Tokens {
        let claims = decode_jwt_claims_unverified(&ext.access_token);
        M365Tokens {
            access_token: ext.access_token,
            refresh_token: ext.refresh_token,
            expires_at_unix: ext
                .expires_at_unix
                .unwrap_or_else(|| chrono::Utc::now().timestamp() + 3600),
            scope: claims
                .as_ref()
                .filter(|c| !c.scp.is_empty())
                .map(|c| c.scp.join(" ")),
            tenant_id: ext
                .tenant_id
                .unwrap_or_else(|| self.spec.default_tenant_id.clone()),
            client_id: ext
                .client_id
                .unwrap_or_else(|| self.spec.default_client_id.clone()),
            account_hint: claims
                .as_ref()
                .and_then(|c| c.account_hint().map(str::to_string)),
        }
    }
}

/// Sign-in notice for the PKCE loopback flow: always shows `auth_url` (the browser may be
/// suppressed or fail to open) with the cancel and `--device-code` alternatives.
fn format_pkce_browser_notice(auth_url: &str, opened: bool) -> String {
    if opened {
        format!(
            "Opened browser for sign-in. If it did not open, visit:\n  {auth_url}\nPress Ctrl+C to cancel (over SSH/headless, run login with --device-code)."
        )
    } else {
        format!(
            "Could not open a browser automatically. Open this URL in a browser, or press Ctrl+C and run login with --device-code:\n  {auth_url}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::format_pkce_browser_notice;

    #[test]
    fn pkce_notice_shows_url_cancel_and_device_code_whether_or_not_browser_opened() {
        let url =
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id=x&state=y";
        for opened in [true, false] {
            let notice = format_pkce_browser_notice(url, opened);
            assert!(notice.contains(&format!("\n  {url}")), "{notice}");
            assert!(notice.contains("Ctrl+C"), "{notice}");
            assert!(notice.contains("--device-code"), "{notice}");
        }
        assert!(format_pkce_browser_notice(url, true).starts_with("Opened browser"));
        assert!(format_pkce_browser_notice(url, false).starts_with("Could not open a browser"));
    }
}
