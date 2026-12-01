//! Microsoft 365 / Entra ID OAuth2 authentication, Graph 403 scope diagnostics,
//! and shared M365 session discovery.

pub mod diagnostics;
mod http;
pub mod oauth;
pub mod shared;

#[cfg(test)]
mod tests;

use std::{fmt, path::PathBuf, time::Duration};

use bitefoundry_runtime::tls::ExtraCaConfig;
use serde::{Deserialize, Serialize};

use crate::{external::ExternalTokenConfig, store::KeyringStoreConfig};

pub use diagnostics::{explain_graph_403, looks_like_graph_403, INSUFFICIENT_PERMISSIONS_PREFIX};
pub use oauth::{M365AuthManager, M365LoginOptions};
pub use shared::{discover_shared_m365_token_file, discover_shared_m365_tokens};

/// Default Microsoft Entra ID OAuth2 authority base URL.
pub const DEFAULT_ENTRA_AUTH_BASE_URL: &str = "https://login.microsoftonline.com";

/// Default Microsoft Graph scope used for client-credentials flows.
pub const DEFAULT_GRAPH_CLIENT_SCOPE: &str = "https://graph.microsoft.com/.default";

/// Application-specific Microsoft 365 authentication specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M365AppSpec {
    /// Human-readable application name (shown in browser callback pages and diagnostics).
    pub app_name: String,
    /// Default Entra ID application (client) ID.
    pub default_client_id: String,
    /// Default Entra ID tenant ID (`"common"`, `"organizations"`, domain, or tenant GUID).
    pub default_tenant_id: String,
    /// Default delegated OAuth2 scopes requested during login and refresh.
    pub scopes: Vec<String>,
    /// OS keyring service namespace (e.g. `"teams-cli"`, `"sharepoint-cli"`).
    pub keyring_service: String,
    /// Path to the `0600` JSON credential fallback file.
    pub fallback_path: PathBuf,
    /// App-specific extra CA PEM environment variable (e.g. `"TEAMS_EXTRA_CA_PEM"`).
    pub extra_ca_env: String,
    /// Environment variable prefix for external token brokers and runtime flags
    /// (e.g. `"TEAMS"` -> `TEAMS_ACCESS_TOKEN`, `TEAMS_TOKEN_FILE`, `TEAMS_TOKEN_REFRESH_CMD`,
    /// `TEAMS_NO_BROWSER`, `TEAMS_DISABLE_KEYRING`).
    pub external_env_prefix: String,
}

impl M365AppSpec {
    /// Joins [`Self::scopes`] with single spaces for OAuth2 form/query parameters.
    pub fn scopes_string(&self) -> String {
        self.scopes.join(" ")
    }

    /// Returns `{PREFIX}_DISABLE_KEYRING`.
    pub fn disable_keyring_env(&self) -> String {
        format!(
            "{}_DISABLE_KEYRING",
            self.external_env_prefix.trim().to_ascii_uppercase()
        )
    }

    /// Returns `{PREFIX}_NO_BROWSER`.
    pub fn no_browser_env(&self) -> String {
        format!(
            "{}_NO_BROWSER",
            self.external_env_prefix.trim().to_ascii_uppercase()
        )
    }

    /// Returns `{PREFIX}_TOKEN_ORIGIN`.
    pub fn token_origin_env(&self) -> String {
        format!(
            "{}_TOKEN_ORIGIN",
            self.external_env_prefix.trim().to_ascii_uppercase()
        )
    }

    /// Builds an [`ExternalTokenConfig`] derived from [`Self::external_env_prefix`].
    pub fn external_token_config(&self) -> ExternalTokenConfig {
        ExternalTokenConfig::from_prefix(&self.external_env_prefix)
    }

    /// Builds a [`KeyringStoreConfig`] wired to this app's keyring service, fallback path,
    /// and `{PREFIX}_DISABLE_KEYRING`.
    pub fn keyring_store_config(&self) -> KeyringStoreConfig {
        KeyringStoreConfig::new(&self.keyring_service, &self.fallback_path)
            .with_disable_keyring_env(self.disable_keyring_env())
    }

    /// Builds a [`bitefoundry_runtime::tls::ExtraCaConfig`] for outbound Entra ID HTTPS calls.
    pub fn extra_ca_config(&self) -> ExtraCaConfig {
        ExtraCaConfig::new(&self.extra_ca_env).with_user_agent(format!(
            "{}/{}",
            self.keyring_service,
            env!("CARGO_PKG_VERSION")
        ))
    }
}

/// Persisted Microsoft 365 OAuth2 token bundle.
///
/// Field aliases (`expires_at`, `user_email`) maintain backwards compatibility with existing
/// BiteFoundry `credentials.json` files (such as `teams-cli` sessions).
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct M365Tokens {
    /// OAuth2 bearer access token.
    pub access_token: String,
    /// Optional OAuth2 refresh token (rotated automatically on refresh).
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Expiration timestamp in Unix epoch seconds.
    #[serde(alias = "expires_at")]
    pub expires_at_unix: i64,
    /// Space-delimited scopes granted by Entra ID, if reported.
    #[serde(default)]
    pub scope: Option<String>,
    /// Entra ID tenant ID associated with this session.
    #[serde(default)]
    pub tenant_id: String,
    /// Entra ID application (client) ID associated with this session.
    #[serde(default)]
    pub client_id: String,
    /// Optional human-readable account hint (UPN, email, or object ID).
    #[serde(default, alias = "user_email")]
    pub account_hint: Option<String>,
}

impl fmt::Debug for M365Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("M365Tokens")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at_unix", &self.expires_at_unix)
            .field("scope", &self.scope)
            .field("tenant_id", &self.tenant_id)
            .field("client_id", &self.client_id)
            .field("account_hint", &self.account_hint)
            .finish()
    }
}

impl M365Tokens {
    /// Returns `true` if the access token is already expired or expires within `leeway` of now.
    pub fn is_expired_within(&self, leeway: Duration) -> bool {
        self.is_expired_within_at(chrono::Utc::now().timestamp(), leeway)
    }

    /// Deterministic variant of [`Self::is_expired_within`] evaluated at `now_unix`.
    pub fn is_expired_within_at(&self, now_unix: i64, leeway: Duration) -> bool {
        let leeway_secs = i64::try_from(leeway.as_secs()).unwrap_or(i64::MAX);
        self.expires_at_unix <= now_unix.saturating_add(leeway_secs)
    }

    /// Returns `true` if a non-empty refresh token is present.
    pub fn has_refresh_token(&self) -> bool {
        self.refresh_token
            .as_deref()
            .is_some_and(|rt| !rt.trim().is_empty())
    }
}

/// Interactive prompt details returned by Entra ID `/oauth2/v2.0/devicecode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCodePrompt {
    /// Short code the user enters at [`Self::verification_uri`].
    pub user_code: String,
    /// Browser URL where the user completes device authorization.
    pub verification_uri: String,
    /// Optional provider-supplied guidance message.
    pub message: Option<String>,
    /// Lifetime of the device code in seconds.
    pub expires_in_secs: u64,
    /// Recommended polling interval in seconds.
    pub interval_secs: u64,
}
