//! Semver parsing, GitHub repository/host validation, platform asset selection, and SHA-256
//! checksum verification for the self-updater.

use std::path::Path;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::util::hex_encode;

use super::{GitHubAsset, UpdaterConfig};

/// Validates a GitHub repository slug (`<owner>/<name>`) to block path traversal or injection.
pub fn validate_github_repo(repo: &str) -> Result<&str> {
    let trimmed = repo.trim();
    let Some((owner, name)) = trimmed.split_once('/') else {
        bail!("Invalid GitHub repository '{repo}': expected '<owner>/<name>'");
    };
    if name.contains('/') {
        bail!("Invalid GitHub repository '{repo}': expected '<owner>/<name>'");
    }
    let valid_part = |part: &str| -> bool {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains("..")
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid_part(owner) || !valid_part(name) {
        bail!("Invalid GitHub repository '{repo}': contains unsupported characters");
    }
    Ok(trimmed)
}

/// Returns `true` only when `target_url` targets the configured `api_base` origin or GitHub's
/// HTTPS hosts (`api.github.com`, `github.com`), preventing token leakage to third-party CDNs.
pub fn should_attach_github_auth(api_base: &str, target_url: &str) -> bool {
    let Ok(target) = url::Url::parse(target_url.trim()) else {
        return false;
    };
    let Some(target_host) = target.host_str() else {
        return false;
    };
    if let Ok(base) = url::Url::parse(api_base.trim()) {
        if let Some(base_host) = base.host_str() {
            if target.scheme() == base.scheme()
                && target.port_or_known_default() == base.port_or_known_default()
                && target_host.eq_ignore_ascii_case(base_host)
            {
                return true;
            }
        }
    }
    target.scheme() == "https"
        && (target_host.eq_ignore_ascii_case("api.github.com")
            || target_host.eq_ignore_ascii_case("github.com"))
}

/// Parses a semver version string (ignoring leading `v`/`V` and pre-release/build metadata)
/// into `(major, minor, patch)`.
pub fn parse_semver(version: &str) -> Result<(u64, u64, u64)> {
    let stripped = strip_tag_v(version.trim());
    let core = stripped.split(['-', '+']).next().unwrap_or(stripped).trim();
    let mut parts = core.split('.');
    let major: u64 = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing major version: {version}"))?
        .parse()
        .with_context(|| format!("Invalid major version: {version}"))?;
    let minor: u64 = parts
        .next()
        .unwrap_or("0")
        .parse()
        .with_context(|| format!("Invalid minor version: {version}"))?;
    let patch: u64 = parts
        .next()
        .unwrap_or("0")
        .parse()
        .with_context(|| format!("Invalid patch version: {version}"))?;
    if parts.next().is_some() {
        bail!("Invalid semver format: {version}");
    }
    Ok((major, minor, patch))
}

/// Strips a leading `v` or `V` prefix from a release tag.
pub fn strip_tag_v(tag: &str) -> &str {
    tag.trim().trim_start_matches(['v', 'V'])
}

/// Selects the best matching release asset for the current OS/architecture.
pub fn select_platform_asset<'a>(
    config: &UpdaterConfig,
    assets: &'a [GitHubAsset],
    latest: &str,
) -> Option<&'a GitHubAsset> {
    select_platform_asset_for(
        config,
        assets,
        latest,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// Selects the best matching release asset for an explicit `(os, arch)` pair.
pub fn select_platform_asset_for<'a>(
    config: &UpdaterConfig,
    assets: &'a [GitHubAsset],
    latest: &str,
    os: &str,
    arch: &str,
) -> Option<&'a GitHubAsset> {
    let bin = config.binary_name.as_str();
    let mut candidates: Vec<String> = match (os, arch) {
        ("windows", "x86_64") if config.prefer_archive_on_win_x86_64 => vec![
            format!("{bin}-{latest}-x86_64-pc-windows-msvc.zip"),
            format!("{bin}-x86_64-pc-windows-msvc.zip"),
            format!("{bin}.exe"),
        ],
        ("windows", "x86_64") => vec![
            format!("{bin}.exe"),
            format!("{bin}-{latest}-x86_64-pc-windows-msvc.zip"),
            format!("{bin}-x86_64-pc-windows-msvc.zip"),
        ],
        ("windows", "aarch64") => vec![
            format!("{bin}-{latest}-aarch64-pc-windows-msvc.zip"),
            format!("{bin}-aarch64-pc-windows-msvc.zip"),
            format!("{bin}.exe"),
        ],
        ("macos", "x86_64") => vec![
            format!("{bin}-{latest}-x86_64-apple-darwin.tar.gz"),
            format!("{bin}-x86_64-apple-darwin.tar.gz"),
            bin.to_string(),
        ],
        ("macos", "aarch64") => vec![
            format!("{bin}-{latest}-aarch64-apple-darwin.tar.gz"),
            format!("{bin}-aarch64-apple-darwin.tar.gz"),
            bin.to_string(),
        ],
        ("linux", "x86_64") => vec![
            format!("{bin}-{latest}-x86_64-unknown-linux-gnu.tar.gz"),
            format!("{bin}-{latest}-x86_64-unknown-linux-musl.tar.gz"),
            format!("{bin}-x86_64-unknown-linux-gnu.tar.gz"),
            bin.to_string(),
        ],
        ("linux", "aarch64") => vec![
            format!("{bin}-{latest}-aarch64-unknown-linux-gnu.tar.gz"),
            format!("{bin}-{latest}-aarch64-unknown-linux-musl.tar.gz"),
            format!("{bin}-aarch64-unknown-linux-gnu.tar.gz"),
            bin.to_string(),
        ],
        _ => vec![if os == "windows" {
            format!("{bin}.exe")
        } else {
            bin.to_string()
        }],
    };

    for fb in &config.fallback_binary_names {
        candidates.push(if os == "windows" {
            format!("{fb}.exe")
        } else {
            fb.clone()
        });
    }

    for candidate in &candidates {
        if let Some(found) = assets.iter().find(|a| a.name == *candidate) {
            return Some(found);
        }
    }
    for candidate in &candidates {
        if let Some(found) = assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(candidate))
        {
            return Some(found);
        }
    }
    None
}

/// Verifies `asset_bytes` against the matching SHA-256 entry in `SHA256SUMS.txt`.
pub fn verify_sha256_sums(sums_text: &str, asset_name: &str, asset_bytes: &[u8]) -> Result<()> {
    let mut expected_hex: Option<String> = None;
    for raw_line in sums_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(file_part) = parts.next().map(str::trim) else {
            continue;
        };
        let clean_name = file_part.trim_start_matches(['*', '.', '/']);
        if clean_name == asset_name
            || Path::new(clean_name).file_name().and_then(|n| n.to_str()) == Some(asset_name)
        {
            expected_hex = Some(hash.to_ascii_lowercase());
            break;
        }
    }

    let Some(expected) = expected_hex else {
        bail!("Checksum entry for '{asset_name}' not found in SHA256SUMS.txt");
    };

    let actual = hex_encode(Sha256::digest(asset_bytes));
    if !actual.eq_ignore_ascii_case(&expected) {
        bail!("SHA-256 verification failed ({asset_name}): expected {expected}, actual {actual}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("0.2.0").unwrap(), (0, 2, 0));
        assert_eq!(parse_semver("v1.10.3").unwrap(), (1, 10, 3));
        assert_eq!(parse_semver("V2.0.1-rc1+build4").unwrap(), (2, 0, 1));
        assert!(parse_semver("v0.3.0").unwrap() > parse_semver("0.2.9").unwrap());
        assert_eq!(
            parse_semver("0.2.0").unwrap(),
            parse_semver("v0.2.0").unwrap()
        );
        assert!(parse_semver("bad").is_err());
    }

    #[test]
    fn sha256_verification_success_and_mismatch() {
        let payload = b"teams-binary-content-v0.9.0";
        let digest = hex_encode(Sha256::digest(payload));
        let sums = format!(
            "{digest}  teams.exe\n0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz\n"
        );
        verify_sha256_sums(&sums, "teams.exe", payload).unwrap();

        let err = verify_sha256_sums(&sums, "teams.exe", b"tampered-bytes").unwrap_err();
        assert!(err.to_string().contains("SHA-256 verification failed"));

        let missing = verify_sha256_sums(&sums, "missing.zip", payload).unwrap_err();
        assert!(missing.to_string().contains("not found in SHA256SUMS.txt"));
    }

    #[test]
    fn platform_asset_selection_respects_config_and_fallbacks() {
        let cfg = UpdaterConfig::new(
            "teams",
            "teams-cli",
            "0.2.0",
            "BiteFoundry/teams",
            ["TEAMS_GITHUB_TOKEN"],
        );
        let assets = vec![
            GitHubAsset {
                name: "teams-9.9.9-x86_64-pc-windows-msvc.zip".into(),
                size: 100,
                url: String::new(),
                browser_download_url: String::new(),
            },
            GitHubAsset {
                name: "teams.exe".into(),
                size: 200,
                url: String::new(),
                browser_download_url: String::new(),
            },
            GitHubAsset {
                name: "teams-9.9.9-aarch64-apple-darwin.tar.gz".into(),
                size: 300,
                url: String::new(),
                browser_download_url: String::new(),
            },
        ];
        assert_eq!(
            select_platform_asset_for(&cfg, &assets, "9.9.9", "windows", "x86_64")
                .unwrap()
                .name,
            "teams.exe"
        );
        assert_eq!(
            select_platform_asset_for(&cfg, &assets, "9.9.9", "macos", "aarch64")
                .unwrap()
                .name,
            "teams-9.9.9-aarch64-apple-darwin.tar.gz"
        );

        let atlassian_cfg = UpdaterConfig::new(
            "atlassian",
            "atlassian-cli",
            "0.1.0",
            "BiteFoundry/atlassian",
            ["ATLASSIAN_GITHUB_TOKEN"],
        )
        .with_prefer_archive_on_win_x86_64(true)
        .with_fallback_binary_names(["jira"]);
        let atlassian_assets = vec![
            GitHubAsset {
                name: "atlassian-9.9.9-x86_64-pc-windows-msvc.zip".into(),
                size: 100,
                url: String::new(),
                browser_download_url: String::new(),
            },
            GitHubAsset {
                name: "jira.exe".into(),
                size: 200,
                url: String::new(),
                browser_download_url: String::new(),
            },
        ];
        assert_eq!(
            select_platform_asset_for(
                &atlassian_cfg,
                &atlassian_assets,
                "9.9.9",
                "windows",
                "x86_64"
            )
            .unwrap()
            .name,
            "atlassian-9.9.9-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            select_platform_asset_for(
                &atlassian_cfg,
                &atlassian_assets[1..],
                "9.9.9",
                "windows",
                "x86_64"
            )
            .unwrap()
            .name,
            "jira.exe"
        );
    }

    #[test]
    fn validate_github_repo_and_auth_host_check() {
        assert_eq!(
            validate_github_repo("BiteFoundry/teams").unwrap(),
            "BiteFoundry/teams"
        );
        assert!(validate_github_repo("../evil/teams").is_err());
        assert!(validate_github_repo("owner/repo/extra").is_err());
        assert!(validate_github_repo("owner").is_err());
        assert!(validate_github_repo("owner/..").is_err());
        assert!(validate_github_repo("owner/bad repo").is_err());

        assert!(should_attach_github_auth(
            "https://api.github.com",
            "https://api.github.com/repos/a/b/releases/assets/1"
        ));
        assert!(should_attach_github_auth(
            "https://api.github.com",
            "https://github.com/a/b/releases/download/v1/teams"
        ));
        assert!(!should_attach_github_auth(
            "https://api.github.com",
            "https://objects.githubusercontent.com/github-production-release-asset/1"
        ));
        assert!(!should_attach_github_auth(
            "http://127.0.0.1:8080",
            "http://127.0.0.1:9090/assets/binary"
        ));
    }
}
