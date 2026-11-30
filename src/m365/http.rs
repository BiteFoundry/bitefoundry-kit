//! Internal Entra ID OAuth2 wire payloads and HTTP form exchange helpers.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use bitefoundry_runtime::tls::annotate_tls_error;
use serde::Deserialize;

use crate::jwt::decode_jwt_claims_unverified;

use super::{M365AppSpec, M365Tokens};

#[derive(Debug, Deserialize)]
pub(super) struct EntraTokenResponse {
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: Option<String>,
    #[serde(default)]
    pub(super) expires_in: Option<i64>,
    #[serde(default)]
    pub(super) scope: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct EntraDeviceCodeResponse {
    pub(super) device_code: String,
    pub(super) user_code: String,
    #[serde(alias = "verification_url")]
    pub(super) verification_uri: String,
    pub(super) expires_in: i64,
    #[serde(default)]
    pub(super) interval: Option<u64>,
    #[serde(default)]
    pub(super) message: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct EntraErrorResponse {
    pub(super) error: String,
    #[serde(default)]
    pub(super) error_description: Option<String>,
}

pub(super) async fn request_device_code(
    http: &reqwest::Client,
    spec: &M365AppSpec,
    device_url: &str,
    client_id: &str,
    scope: &str,
) -> Result<EntraDeviceCodeResponse> {
    let res = http
        .post(device_url)
        .form(&[("client_id", client_id), ("scope", scope)])
        .send()
        .await
        .context("Failed to send Entra ID Device Code request")
        .map_err(|err| annotate_tls_error(err, &spec.extra_ca_env))?;

    let status = res.status();
    let body_text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("Failed to start Device Code flow ({status}): {body_text}");
    }
    serde_json::from_str(&body_text).context("Failed to parse Device Code response")
}

pub(super) async fn poll_device_code_token(
    http: &reqwest::Client,
    spec: &M365AppSpec,
    token_url: &str,
    client_id: &str,
    device_code: &str,
    mut interval_secs: u64,
    expires_in_secs: u64,
) -> Result<EntraTokenResponse> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(expires_in_secs);
    loop {
        if tokio::time::Instant::now() >= deadline {
            bail!("Device Code authentication timed out. Please try again.");
        }
        tokio::time::sleep(Duration::from_secs(interval_secs)).await;

        let poll_res = http
            .post(token_url)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id),
                ("device_code", device_code),
            ])
            .send()
            .await
            .context("Failed to poll Device Code token")
            .map_err(|err| annotate_tls_error(err, &spec.extra_ca_env))?;

        let poll_status = poll_res.status();
        let poll_text = poll_res.text().await.unwrap_or_default();
        if poll_status.is_success() {
            return serde_json::from_str(&poll_text).context("Failed to parse token response");
        }

        let err_body: EntraErrorResponse =
            serde_json::from_str(&poll_text).unwrap_or(EntraErrorResponse {
                error: format!("http_{}", poll_status.as_u16()),
                error_description: Some(poll_text.clone()),
            });
        match err_body.error.as_str() {
            "authorization_pending" => continue,
            "slow_down" => {
                interval_secs = interval_secs.saturating_add(5);
                continue;
            }
            "expired_token" => bail!("Device Code has expired. Please try again."),
            "authorization_declined" | "access_denied" => {
                bail!("Authentication was declined by the user.");
            }
            other => {
                let desc = err_body.error_description.unwrap_or_default();
                bail!("Device Code authentication error ({other}): {desc}");
            }
        }
    }
}

pub(super) async fn post_token_form(
    http: &reqwest::Client,
    spec: &M365AppSpec,
    url: &str,
    params: &[(&str, &str)],
) -> Result<EntraTokenResponse> {
    let mut req = http.post(url).form(params);
    if let Ok(origin) = std::env::var(spec.token_origin_env()) {
        let trimmed = origin.trim();
        if !trimmed.is_empty() {
            req = req.header("Origin", trimmed);
        }
    }
    let res = req
        .send()
        .await
        .context("Failed to send OAuth2 token request")
        .map_err(|err| annotate_tls_error(err, &spec.extra_ca_env))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        if let Ok(err) = serde_json::from_str::<EntraErrorResponse>(&text) {
            let desc = err.error_description.unwrap_or_default();
            bail!("OAuth2 token error ({status} - {}): {desc}", err.error);
        }
        bail!("OAuth2 token error ({status}): {text}");
    }
    serde_json::from_str::<EntraTokenResponse>(&text).context("Failed to parse OAuth2 JSON")
}

pub(super) fn build_m365_tokens(
    resp: EntraTokenResponse,
    client_id: &str,
    tenant_id: &str,
    fallback_scope: Option<&str>,
    previous: Option<&M365Tokens>,
) -> M365Tokens {
    let expires_in = resp.expires_in.unwrap_or(3600).max(60);
    let claims = decode_jwt_claims_unverified(&resp.access_token);
    let account_hint = claims
        .as_ref()
        .and_then(|c| c.account_hint().map(str::to_string))
        .or_else(|| previous.and_then(|p| p.account_hint.clone()));
    let scope = resp
        .scope
        .or_else(|| {
            claims
                .as_ref()
                .filter(|c| !c.scp.is_empty())
                .map(|c| c.scp.join(" "))
        })
        .or_else(|| fallback_scope.map(str::to_string));

    M365Tokens {
        access_token: resp.access_token,
        refresh_token: resp
            .refresh_token
            .or_else(|| previous.and_then(|p| p.refresh_token.clone())),
        expires_at_unix: chrono::Utc::now().timestamp() + expires_in,
        scope,
        tenant_id: tenant_id.to_string(),
        client_id: client_id.to_string(),
        account_hint,
    }
}
