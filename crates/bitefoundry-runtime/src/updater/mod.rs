//! Verified GitHub Releases self-updater with SHA-256 verification and safe atomic binary
//! replacement for BiteFoundry CLI apps.

pub mod extract;
pub mod verify;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{bail, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::{Deserialize, Serialize};

pub use extract::{
    append_ext_suffix, cleanup_stale_old_binary, extract_binary_from_asset, replace_executable_at,
    resolve_target_executable,
};
pub use verify::{
    parse_semver, select_platform_asset, select_platform_asset_for, should_attach_github_auth,
    strip_tag_v, validate_github_repo, verify_sha256_sums,
};

/// Default GitHub REST API base URL.
pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

/// Per-application configuration for [`check_or_apply_update`].
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// Primary binary name without `.exe` (e.g. `"teams"`, `"bitefoundry-obsidian"`).
    pub binary_name: String,
    /// Optional legacy/fallback binary names without `.exe` (e.g. `["jira"]` for `atlassian`).
    pub fallback_binary_names: Vec<String>,
    /// Product prefix used in the HTTP `User-Agent` header (e.g. `"teams-cli"`).
    pub user_agent_prefix: String,
    /// Current compiled binary version (typically `env!("CARGO_PKG_VERSION")`).
    pub current_version: String,
    /// Default GitHub repository slug `"<owner>/<name>"` used when `repo` is empty.
    pub default_repo: String,
    /// Environment variable names checked in order for a GitHub token before falling back to
    /// `gh auth token`.
    pub token_env_vars: Vec<String>,
    /// When `true`, prefer the versioned `.zip` archive over raw `<bin>.exe` on Windows x86_64.
    pub prefer_archive_on_win_x86_64: bool,
    /// When `true` (default), refuse to apply an update if `SHA256SUMS.txt` is absent.
    pub require_sha256sums: bool,
}

impl UpdaterConfig {
    /// Creates a new [`UpdaterConfig`] with secure defaults (`require_sha256sums = true`,
    /// `prefer_archive_on_win_x86_64 = false`, no fallback binary names).
    pub fn new(
        binary_name: impl Into<String>,
        user_agent_prefix: impl Into<String>,
        current_version: impl Into<String>,
        default_repo: impl Into<String>,
        token_env_vars: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            binary_name: binary_name.into(),
            fallback_binary_names: Vec::new(),
            user_agent_prefix: user_agent_prefix.into(),
            current_version: current_version.into(),
            default_repo: default_repo.into(),
            token_env_vars: token_env_vars.into_iter().map(Into::into).collect(),
            prefer_archive_on_win_x86_64: false,
            require_sha256sums: true,
        }
    }

    /// Configures optional legacy fallback binary names (without `.exe`).
    pub fn with_fallback_binary_names(
        mut self,
        names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.fallback_binary_names = names.into_iter().map(Into::into).collect();
        self
    }

    /// Configures whether Windows x86_64 prefers the versioned `.zip` archive over raw `.exe`.
    pub fn with_prefer_archive_on_win_x86_64(mut self, prefer: bool) -> Self {
        self.prefer_archive_on_win_x86_64 = prefer;
        self
    }

    /// Configures whether `SHA256SUMS.txt` is strictly required before replacing the binary.
    pub fn with_require_sha256sums(mut self, require: bool) -> Self {
        self.require_sha256sums = require;
        self
    }

    fn token_hint(&self) -> String {
        if self.token_env_vars.is_empty() {
            "GH_TOKEN / GITHUB_TOKEN".to_string()
        } else {
            self.token_env_vars.join(" / ")
        }
    }
}

/// Outcome returned by [`check_or_apply_update`] and its variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub asset_size: Option<u64>,
    pub updated: bool,
    pub binary_path: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

/// Release asset metadata parsed from the GitHub Releases API.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub browser_download_url: String,
}

/// Checks GitHub Releases for a newer version and optionally downloads, verifies, and replaces
/// the current executable using a default `reqwest::Client`.
pub async fn check_or_apply_update(
    config: &UpdaterConfig,
    repo: &str,
    check_only: bool,
    force: bool,
) -> Result<UpdateCheckResult> {
    check_or_apply_update_with_api_base(
        config,
        None,
        DEFAULT_GITHUB_API_BASE,
        repo,
        check_only,
        force,
    )
    .await
}

/// Same as [`check_or_apply_update`], using a caller-configured `reqwest::Client` (for example,
/// one configured with corporate CA TLS roots).
pub async fn check_or_apply_update_with_client(
    config: &UpdaterConfig,
    client: &reqwest::Client,
    repo: &str,
    check_only: bool,
    force: bool,
) -> Result<UpdateCheckResult> {
    check_or_apply_update_with_api_base(
        config,
        Some(client),
        DEFAULT_GITHUB_API_BASE,
        repo,
        check_only,
        force,
    )
    .await
}

/// Same as [`check_or_apply_update`], building an HTTP client with corporate/custom CA roots
/// loaded via [`crate::tls::ExtraCaConfig`].
#[cfg(feature = "tls")]
pub async fn check_or_apply_update_with_tls(
    config: &UpdaterConfig,
    tls: &crate::tls::ExtraCaConfig,
    repo: &str,
    check_only: bool,
    force: bool,
) -> Result<UpdateCheckResult> {
    let client = crate::tls::client_builder(tls)?
        .timeout(Duration::from_secs(60))
        .build()
        .context("Failed to create TLS-configured HTTP client")?;
    check_or_apply_update_with_client(config, &client, repo, check_only, force).await
}

/// Testable entry point allowing an overridden GitHub API base URL and optional HTTP client.
pub async fn check_or_apply_update_with_api_base(
    config: &UpdaterConfig,
    client: Option<&reqwest::Client>,
    api_base_url: &str,
    repo: &str,
    check_only: bool,
    force: bool,
) -> Result<UpdateCheckResult> {
    let current_exe =
        std::env::current_exe().context("Unable to determine current executable path")?;
    let binary_path = resolve_target_executable(&current_exe);
    let token = discover_github_token(api_base_url, &config.token_env_vars).await;
    check_or_apply_update_at(
        config,
        client,
        api_base_url,
        repo,
        check_only,
        force,
        &binary_path,
        token,
    )
    .await
}

/// Fully parameterized self-update routine operating against an explicit executable path, API base
/// URL, and optional GitHub token.
#[allow(clippy::too_many_arguments)]
pub async fn check_or_apply_update_at(
    config: &UpdaterConfig,
    client: Option<&reqwest::Client>,
    api_base_url: &str,
    repo: &str,
    check_only: bool,
    force: bool,
    binary_path: &Path,
    token: Option<String>,
) -> Result<UpdateCheckResult> {
    let effective_repo = if repo.trim().is_empty() {
        config.default_repo.as_str()
    } else {
        repo
    };
    let repo = validate_github_repo(effective_repo)?;

    let owned_client;
    let client = match client {
        Some(c) => c,
        None => {
            owned_client = reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .context("Failed to create HTTP client")?;
            &owned_client
        }
    };

    let current_version = config.current_version.clone();
    let ua = format!("{}/{current_version}", config.user_agent_prefix);
    let api_base = api_base_url.trim_end_matches('/');
    let release_api_url = format!("{api_base}/repos/{repo}/releases/latest");

    let mut req = client
        .get(&release_api_url)
        .header(USER_AGENT, &ua)
        .header(ACCEPT, "application/vnd.github+json");
    if let Some(tok) = token.as_deref() {
        req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("GitHub Release lookup request failed: {release_api_url}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!(
            "GitHub Release lookup failed (HTTP {status}): {}. For private repositories, {} or `gh auth login` is required.",
            body.trim(),
            config.token_hint()
        );
    }

    let release: GitHubRelease = resp
        .json()
        .await
        .context("Failed to parse GitHub Release JSON")?;

    let latest_version = strip_tag_v(&release.tag_name).to_string();
    let current_semver = parse_semver(&current_version)
        .with_context(|| format!("Failed to parse current version: {current_version}"))?;
    let latest_semver = parse_semver(&latest_version)
        .with_context(|| format!("Failed to parse latest release tag: {}", release.tag_name))?;
    let update_available = latest_semver > current_semver;

    let selected_asset = select_platform_asset(config, &release.assets, &latest_version);
    let asset_name = selected_asset.map(|a| a.name.clone());
    let asset_size = selected_asset.map(|a| a.size);

    if check_only || (!update_available && !force) {
        return Ok(UpdateCheckResult {
            current_version,
            latest_version,
            update_available,
            release_url: release.html_url,
            asset_name,
            asset_size,
            updated: false,
            binary_path: binary_path.to_path_buf(),
        });
    }

    let Some(asset) = selected_asset else {
        bail!(
            "No release asset found for current platform ({}/{}) in release v{latest_version}.",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    };

    let sums_asset = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"));
    if config.require_sha256sums && sums_asset.is_none() {
        bail!(
            "Release {} is missing SHA256SUMS.txt; refusing unverified binary update",
            release.tag_name
        );
    }

    let asset_bytes = download_asset_bytes(client, asset, &ua, token.as_deref(), api_base).await?;
    if let Some(sums_asset) = sums_asset {
        let sums_bytes =
            download_asset_bytes(client, sums_asset, &ua, token.as_deref(), api_base).await?;
        let sums_text =
            String::from_utf8(sums_bytes).context("SHA256SUMS.txt is not valid UTF-8 text")?;
        verify_sha256_sums(&sums_text, &asset.name, &asset_bytes)?;
    }

    let extracted_bytes = extract_binary_from_asset(
        &config.binary_name,
        &config.fallback_binary_names,
        &asset.name,
        &asset_bytes,
    )?;
    replace_executable_at(binary_path, &extracted_bytes)?;

    Ok(UpdateCheckResult {
        current_version,
        latest_version,
        update_available,
        release_url: release.html_url,
        asset_name: Some(asset.name.clone()),
        asset_size: Some(asset.size),
        updated: true,
        binary_path: binary_path.to_path_buf(),
    })
}

/// Discovers a GitHub authentication token from `env_vars` (checked in order) or falls back to
/// `gh auth token` when querying `https://api.github.com`.
pub async fn discover_github_token(api_base_url: &str, env_vars: &[String]) -> Option<String> {
    for var in env_vars {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    if api_base_url.trim_end_matches('/') == DEFAULT_GITHUB_API_BASE {
        let fut = tokio::process::Command::new("gh")
            .args(["auth", "token"])
            .output();
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(3), fut).await {
            if output.status.success() {
                let tok = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !tok.is_empty() {
                    return Some(tok);
                }
            }
        }
    }

    None
}

async fn download_asset_bytes(
    client: &reqwest::Client,
    asset: &GitHubAsset,
    ua: &str,
    token: Option<&str>,
    api_base: &str,
) -> Result<Vec<u8>> {
    if let Some(tok) = token {
        let asset_url = asset.url.trim();
        if !asset_url.is_empty() && should_attach_github_auth(api_base, asset_url) {
            let resp = client
                .get(asset_url)
                .header(USER_AGENT, ua)
                .header(ACCEPT, "application/octet-stream")
                .header(AUTHORIZATION, format!("Bearer {tok}"))
                .send()
                .await;
            if let Ok(r) = resp {
                if r.status().is_success() {
                    return r
                        .bytes()
                        .await
                        .map(|b| b.to_vec())
                        .with_context(|| format!("Failed to download asset body: {}", asset.name));
                }
            }
        }
    }

    let browser_url = asset.browser_download_url.trim();
    if !browser_url.is_empty() {
        let mut req = client.get(browser_url).header(USER_AGENT, ua);
        if let Some(tok) = token {
            if should_attach_github_auth(api_base, browser_url) {
                req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
            }
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("Asset download request failed: {}", asset.name))?;
        if resp.status().is_success() {
            return resp
                .bytes()
                .await
                .map(|b| b.to_vec())
                .with_context(|| format!("Failed to download asset body: {}", asset.name));
        }
        let status = resp.status();
        bail!("Failed to download asset '{}' (HTTP {status})", asset.name);
    }

    let asset_url = asset.url.trim();
    if !asset_url.is_empty() {
        let mut req = client
            .get(asset_url)
            .header(USER_AGENT, ua)
            .header(ACCEPT, "application/octet-stream");
        if let Some(tok) = token {
            if should_attach_github_auth(api_base, asset_url) {
                req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
            }
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("Asset API download request failed: {}", asset.name))?;
        if resp.status().is_success() {
            return resp
                .bytes()
                .await
                .map(|b| b.to_vec())
                .with_context(|| format!("Failed to download asset body: {}", asset.name));
        }
        let status = resp.status();
        bail!(
            "Failed to download asset '{}' via API (HTTP {status})",
            asset.name
        );
    }

    bail!("Asset '{}' has no download URL", asset.name);
}
