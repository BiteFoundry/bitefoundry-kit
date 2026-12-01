//! Microsoft Graph HTTP 403 / insufficient-privileges diagnostics using unverified JWT claims.

use crate::jwt::decode_jwt_claims_unverified;

/// Canonical prefix emitted by [`explain_graph_403`] so CLI/MCP error handlers can recognize
/// scope/permission errors consistently across all BiteFoundry M365 apps.
pub const INSUFFICIENT_PERMISSIONS_PREFIX: &str = "Insufficient Graph permissions (403):";

/// Returns `true` when `err_msg` resembles an HTTP 403 / insufficient-privileges Graph error.
pub fn looks_like_graph_403(err_msg: &str) -> bool {
    let detail = err_msg.split_once("): ").map(|(_, d)| d).unwrap_or(err_msg);
    let lower = detail.to_ascii_lowercase();
    contains_http_403_token(&lower)
        || lower.contains("forbidden")
        || lower.contains("authorization_requestdenied")
        || lower.contains("erroraccessdenied")
        || lower.contains("accessdenied")
        || lower.contains("insufficient privileges")
        || lower.contains("missing scope")
        || lower.contains("aclcheckfailed")
}

/// Produces an actionable explanation for a Microsoft Graph HTTP 403 error by inspecting the
/// token's `scp` / `roles` claims against `required_scopes`.
pub fn explain_graph_403(token: &str, required_scopes: &[&str], app_name: &str) -> String {
    let formatted_required = format_scope_list(required_scopes);

    if let Some(claims) = decode_jwt_claims_unverified(token) {
        let has_scope_claims = !claims.scp.is_empty() || !claims.roles.is_empty();
        if has_scope_claims {
            let missing = claims.missing_scopes(required_scopes);
            if !missing.is_empty() {
                let missing_list = format_scope_list(&missing);
                return format!(
                    "{INSUFFICIENT_PERMISSIONS_PREFIX} current {app_name} token is missing required scope(s) {missing_list}. Re-authenticate with `{app_name} login` or ask a tenant admin to grant consent."
                );
            }
            if !required_scopes.is_empty() {
                return format!(
                    "{INSUFFICIENT_PERMISSIONS_PREFIX} current {app_name} token carries the required scope(s) ({formatted_required}); access to this resource is restricted by item, site, or tenant policy."
                );
            }
        }
    }

    if required_scopes.is_empty() {
        format!(
            "{INSUFFICIENT_PERMISSIONS_PREFIX} current {app_name} token lacks sufficient Microsoft Graph permissions or access to this resource is restricted. Run `{app_name} login` to refresh consent."
        )
    } else {
        format!(
            "{INSUFFICIENT_PERMISSIONS_PREFIX} current {app_name} token may lack required scope(s) ({formatted_required}) or access to this resource is restricted. Run `{app_name} login` to refresh consent."
        )
    }
}

fn format_scope_list(scopes: &[&str]) -> String {
    scopes
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn contains_http_403_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if &bytes[i..i + 3] == b"403" {
            let prev_ok = if i == 0 {
                true
            } else {
                let p = bytes[i - 1];
                !p.is_ascii_alphanumeric() && p != b':' && p != b'/'
            };
            let next_ok = if i + 3 == bytes.len() {
                true
            } else {
                !bytes[i + 3].is_ascii_alphanumeric()
            };
            if prev_ok && next_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    use super::*;

    fn jwt_with_claims(claims: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn explains_missing_and_present_scopes_and_opaque_tokens() {
        let missing_tok = jwt_with_claims(serde_json::json!({
            "scp": "User.Read Mail.Read"
        }));
        let msg = explain_graph_403(&missing_tok, &["Mail.Read", "Mail.Send"], "outlook");
        assert!(msg.starts_with(INSUFFICIENT_PERMISSIONS_PREFIX), "{msg}");
        assert!(msg.contains("`Mail.Send`"), "{msg}");
        assert!(!msg.contains("`Mail.Read`"), "{msg}");
        assert!(msg.contains("outlook login"), "{msg}");

        let ok_tok = jwt_with_claims(serde_json::json!({
            "scp": "User.Read Sites.Read.All",
            "roles": ["Files.ReadWrite.All"]
        }));
        let ok_msg = explain_graph_403(
            &ok_tok,
            &["Sites.Read.All", "files.readwrite.all"],
            "sharepoint",
        );
        assert!(ok_msg.contains("carries the required scope(s)"), "{ok_msg}");

        let opaque_msg = explain_graph_403("not-a-jwt", &["Chat.ReadWrite"], "teams");
        assert!(opaque_msg.contains("`Chat.ReadWrite`"), "{opaque_msg}");
        assert!(opaque_msg.contains("teams login"), "{opaque_msg}");
    }

    #[test]
    fn detects_graph_403_patterns_without_false_positives() {
        assert!(looks_like_graph_403("HTTP 403 Forbidden"));
        assert!(looks_like_graph_403(
            "Graph error: Authorization_RequestDenied"
        ));
        assert!(looks_like_graph_403("AclCheckFailed for resource"));
        assert!(!looks_like_graph_403("HTTP 200 OK item/403/details"));
        assert!(!looks_like_graph_403("HTTP 404 Not Found"));
    }
}
