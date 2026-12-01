//! Safe unverified JWT payload decoding for diagnostics, scope checks, and expiry inspection.
//!
//! This module intentionally does **not** verify cryptographic signatures; it is designed for
//! client-side inspection of access tokens already obtained from a trusted identity provider.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

/// Unverified claims extracted from a JWT access token payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwtClaims {
    /// Object ID (`oid` claim, Microsoft Entra ID).
    #[serde(default)]
    pub oid: Option<String>,
    /// Tenant ID (`tid` claim, Microsoft Entra ID).
    #[serde(default)]
    pub tid: Option<String>,
    /// Subject identifier (`sub` claim).
    #[serde(default)]
    pub sub: Option<String>,
    /// User principal name (`upn` claim).
    #[serde(default)]
    pub upn: Option<String>,
    /// Preferred username (`preferred_username` claim).
    #[serde(default)]
    pub preferred_username: Option<String>,
    /// Delegated scopes (`scp` claim, normalized from space-delimited string or string array).
    #[serde(default)]
    pub scp: Vec<String>,
    /// Application / directory roles (`roles` claim).
    #[serde(default)]
    pub roles: Vec<String>,
    /// Audience (`aud` claim).
    #[serde(default)]
    pub aud: Option<String>,
    /// Expiration time as Unix epoch seconds (`exp` claim).
    #[serde(default)]
    pub exp: Option<i64>,
    /// Optional display name (`name` claim).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional email address (`email` claim).
    #[serde(default)]
    pub email: Option<String>,
    /// Optional client/application ID (`appid` or `azp` claim).
    #[serde(default)]
    pub appid: Option<String>,
}

impl JwtClaims {
    /// Returns `true` if `scope` appears (case-insensitively) in either `scp` or `roles`.
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scp
            .iter()
            .chain(self.roles.iter())
            .any(|s| s.eq_ignore_ascii_case(scope))
    }

    /// Returns `true` if any of `scopes` appears (case-insensitively) in `scp` or `roles`.
    pub fn has_any_scope(&self, scopes: &[&str]) -> bool {
        scopes.iter().any(|candidate| self.has_scope(candidate))
    }

    /// Returns the subset of `required` scopes that are missing from both `scp` and `roles`.
    pub fn missing_scopes<'a>(&self, required: &[&'a str]) -> Vec<&'a str> {
        required
            .iter()
            .copied()
            .filter(|req| !self.has_scope(req))
            .collect()
    }

    /// Best-effort human-readable account hint (`upn` -> `preferred_username` -> `email` -> `oid` -> `sub`).
    pub fn account_hint(&self) -> Option<&str> {
        self.upn
            .as_deref()
            .or(self.preferred_username.as_deref())
            .or(self.email.as_deref())
            .or(self.oid.as_deref())
            .or(self.sub.as_deref())
    }

    /// Checks whether the token is expired at `now_unix` with the given `leeway_secs`.
    /// Returns `None` when the `exp` claim is absent.
    pub fn is_expired_at(&self, now_unix: i64, leeway_secs: i64) -> Option<bool> {
        self.exp
            .map(|exp| exp <= now_unix.saturating_add(leeway_secs))
    }
}

/// Trims surrounding whitespace and strips a leading case-insensitive `"Bearer "` prefix.
pub fn strip_bearer_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
        trimmed[7..].trim()
    } else {
        trimmed
    }
}

/// Decodes the JSON payload segment of a JWT without cryptographic verification.
///
/// Accepts optional leading `"Bearer "` prefix and handles both standard Base64 and Base64URL
/// payloads with or without `=` padding. Returns `None` for opaque or malformed tokens.
pub fn decode_jwt_claims_unverified(token: &str) -> Option<JwtClaims> {
    let token = strip_bearer_prefix(token);
    let mut parts = token.split('.');
    let _header = parts.next()?.trim();
    let payload_b64 = parts.next()?.trim();
    let _sig = parts.next();
    if parts.next().is_some() || payload_b64.is_empty() {
        return None;
    }

    let normalized: String = payload_b64
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            _ => c,
        })
        .collect();
    let decoded = URL_SAFE_NO_PAD.decode(&normalized).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    if !val.is_object() {
        return None;
    }

    let claim_str = |key: &str| -> Option<String> {
        val.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let aud = claim_str("aud").or_else(|| {
        val.get("aud")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.iter().find_map(|item| item.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });

    let exp = val
        .get("exp")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));

    Some(JwtClaims {
        oid: claim_str("oid"),
        tid: claim_str("tid"),
        sub: claim_str("sub"),
        upn: claim_str("upn"),
        preferred_username: claim_str("preferred_username"),
        scp: parse_string_list(val.get("scp")),
        roles: parse_string_list(val.get("roles")),
        aud,
        exp,
        name: claim_str("name"),
        email: claim_str("email"),
        appid: claim_str("appid").or_else(|| claim_str("azp")),
    })
}

fn parse_string_list(val: Option<&serde_json::Value>) -> Vec<String> {
    match val {
        Some(serde_json::Value::String(s)) => s
            .split_whitespace()
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jwt(payload: &serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(payload).unwrap());
        format!("{header}.{body}.signature")
    }

    #[test]
    fn decodes_entra_id_claims_and_bearer_prefix() {
        let token = make_jwt(&serde_json::json!({
            "oid": "00000000-0000-0000-0000-000000000001",
            "tid": "tenant-123",
            "sub": "sub-abc",
            "upn": "alice@contoso.com",
            "preferred_username": "alice@contoso.com",
            "name": "Alice Smith",
            "appid": "client-xyz",
            "aud": "https://graph.microsoft.com",
            "scp": "User.Read Mail.ReadWrite Sites.Read.All",
            "roles": ["Files.Read.All"],
            "exp": 1_900_000_000_i64
        }));

        let claims = decode_jwt_claims_unverified(&format!("  Bearer {token}  ")).unwrap();
        assert_eq!(
            claims.oid.as_deref(),
            Some("00000000-0000-0000-0000-000000000001")
        );
        assert_eq!(claims.tid.as_deref(), Some("tenant-123"));
        assert_eq!(claims.sub.as_deref(), Some("sub-abc"));
        assert_eq!(claims.upn.as_deref(), Some("alice@contoso.com"));
        assert_eq!(
            claims.preferred_username.as_deref(),
            Some("alice@contoso.com")
        );
        assert_eq!(claims.aud.as_deref(), Some("https://graph.microsoft.com"));
        assert_eq!(claims.exp, Some(1_900_000_000));
        assert_eq!(claims.appid.as_deref(), Some("client-xyz"));
        assert_eq!(claims.account_hint(), Some("alice@contoso.com"));
        assert!(claims.has_scope("mail.readwrite"));
        assert!(claims.has_scope("files.read.all"));
        assert_eq!(
            claims.missing_scopes(&["User.Read", "Mail.Send", "Files.Read.All"]),
            vec!["Mail.Send"]
        );
        assert_eq!(claims.is_expired_at(1_899_999_900, 60), Some(false));
        assert_eq!(claims.is_expired_at(1_899_999_950, 60), Some(true));
    }

    #[test]
    fn handles_array_scp_and_aud_and_rejects_malformed() {
        let token = make_jwt(&serde_json::json!({
            "scp": ["Chat.Read", "Team.ReadBasic.All"],
            "aud": ["00000003-0000-0000-c000-000000000000"]
        }));
        let claims = decode_jwt_claims_unverified(&token).unwrap();
        assert_eq!(claims.scp, vec!["Chat.Read", "Team.ReadBasic.All"]);
        assert_eq!(
            claims.aud.as_deref(),
            Some("00000003-0000-0000-c000-000000000000")
        );

        assert!(decode_jwt_claims_unverified("opaque-token").is_none());
        assert!(decode_jwt_claims_unverified("a.b.c.d").is_none());
        assert!(decode_jwt_claims_unverified("a.!!!.c").is_none());
        // Non-object JSON payload (e.g. `[1,2]`) is rejected.
        let non_obj = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(b"[1,2]"));
        assert!(decode_jwt_claims_unverified(&non_obj).is_none());
    }
}
