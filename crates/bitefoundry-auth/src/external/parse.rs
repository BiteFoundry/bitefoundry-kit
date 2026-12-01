//! External token payload parsing (raw JWT, JSON, RFC 3339 timestamps) and shell execution.

use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{anyhow, bail, Context, Result};

use crate::jwt::{decode_jwt_claims_unverified, strip_bearer_prefix};

use super::{ExternalTokenSource, ResolvedExternalToken};

/// Parses an external token payload from a raw JWT/bearer line or JSON object
/// (supporting Azure CLI / `StoredTokens` field conventions, UTF-8 BOM, and `Bearer ` prefix).
pub fn parse_external_token_payload(
    raw: &str,
    source: ExternalTokenSource,
) -> Result<ResolvedExternalToken> {
    let cleaned = raw.trim_start_matches('\u{feff}').trim();
    if cleaned.is_empty() {
        bail!("External token payload is empty");
    }

    if cleaned.starts_with('{') {
        let val: serde_json::Value =
            serde_json::from_str(cleaned).context("Failed to parse external token JSON")?;
        let raw_token = json_non_empty_str(&val, &["access_token", "accessToken", "token"])
            .ok_or_else(|| {
                anyhow!("External token JSON is missing access_token/accessToken/token field")
            })?;
        let access_token = strip_bearer_prefix(&raw_token).to_string();
        if access_token.is_empty() {
            bail!("External token JSON contained an empty access_token");
        }
        let refresh_token = json_non_empty_str(&val, &["refresh_token", "refreshToken"]);
        let claims = decode_jwt_claims_unverified(&access_token);
        let expires_at_unix = ["expires_at", "expires_at_unix", "expires_on", "expiresOn"]
            .iter()
            .find_map(|k| val.get(*k).and_then(parse_expiry_json_value))
            .or_else(|| claims.as_ref().and_then(|c| c.exp))
            .or_else(|| {
                val.get("expires_in")
                    .and_then(|v| v.as_i64())
                    .map(|secs| now_unix_secs().saturating_add(secs))
            });
        let client_id = json_non_empty_str(&val, &["client_id", "clientId"])
            .or_else(|| claims.as_ref().and_then(|c| c.appid.clone()));
        let tenant_id = json_non_empty_str(&val, &["tenant_id", "tenantId", "tenant"])
            .or_else(|| claims.as_ref().and_then(|c| c.tid.clone()));

        return Ok(ResolvedExternalToken {
            access_token,
            refresh_token,
            expires_at_unix,
            client_id,
            tenant_id,
            source,
        });
    }

    let first_line = cleaned
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| anyhow!("External token payload is empty"))?;
    let access_token = strip_bearer_prefix(first_line).to_string();
    if access_token.is_empty() {
        bail!("External token payload is empty");
    }
    let claims = decode_jwt_claims_unverified(&access_token);
    Ok(ResolvedExternalToken {
        access_token,
        refresh_token: None,
        expires_at_unix: claims.as_ref().and_then(|c| c.exp),
        client_id: claims.as_ref().and_then(|c| c.appid.clone()),
        tenant_id: claims.as_ref().and_then(|c| c.tid.clone()),
        source,
    })
}

fn json_non_empty_str(val: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        val.get(*k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

fn parse_expiry_json_value(val: &serde_json::Value) -> Option<i64> {
    if let Some(ts) = val.as_i64() {
        return Some(ts);
    }
    if let Some(f) = val.as_f64() {
        return Some(f as i64);
    }
    let s = val.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ts) = s.parse::<i64>() {
        return Some(ts);
    }
    parse_iso8601_utc(s)
}

/// Minimal zero-dependency parser for RFC 3339 / ISO-8601 timestamps with explicit offset.
fn parse_iso8601_utc(input: &str) -> Option<i64> {
    let b = input.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = input[0..4].parse().ok()?;
    let month: u32 = input[5..7].parse().ok()?;
    let day: u32 = input[8..10].parse().ok()?;
    let hour: i64 = input[11..13].parse().ok()?;
    let min: i64 = input[14..16].parse().ok()?;
    let sec: i64 = input[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }

    let mut rest = &input[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        rest = &after_dot[digits..];
    }
    let rest = rest.trim();
    let offset_secs: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else if rest.starts_with('+') || rest.starts_with('-') {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let tz = &rest[1..];
        let (oh, om): (i64, i64) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (tz[0..2].parse().ok()?, tz[3..5].parse().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse().ok()?, tz[2..4].parse().ok()?)
        } else {
            return None;
        };
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(super) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(super) async fn execute_refresh_shell(
    cmd_str: &str,
    token_file_env: &str,
    token_file: Option<&Path>,
    timeout: Duration,
) -> Result<String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut std_cmd = std::process::Command::new("cmd");
        std_cmd.raw_arg(format!("/S /C \"{cmd_str}\""));
        tokio::process::Command::from(std_cmd)
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(cmd_str);
        c
    };

    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    if let Some(path) = token_file {
        cmd.env(token_file_env, path);
    }

    let child = cmd
        .spawn()
        .with_context(|| format!("Failed to execute external token refresh command: {cmd_str}"))?;
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            anyhow!(
                "External token refresh command timed out ({}s)",
                timeout.as_secs()
            )
        })??;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            stdout.trim().to_string()
        } else {
            stderr
        };
        let code_str = output
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        if detail.is_empty() {
            bail!("exit code {code_str}");
        }
        bail!("exit code {code_str}: {detail}");
    }
    Ok(stdout)
}
