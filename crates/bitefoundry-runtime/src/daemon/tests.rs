//! Unit tests for internal daemon protocol, timestamp, and scope-matching helpers.

use super::protocol::{
    format_unix_rfc3339, AuthenticatedRequest, DaemonRequest, DaemonResponse, DaemonStatus,
    ScopeMatchPolicy,
};

#[test]
fn rfc3339_formatting_handles_epoch_leap_years_and_modern_dates() {
    assert_eq!(format_unix_rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(format_unix_rfc3339(951_868_799), "2000-02-29T23:59:59Z");
    assert_eq!(format_unix_rfc3339(1_709_210_096), "2024-02-29T12:34:56Z");
    assert_eq!(format_unix_rfc3339(1_767_225_600), "2026-01-01T00:00:00Z");
}

#[test]
fn scope_match_policy_permissive_vs_strict() {
    assert!(ScopeMatchPolicy::Permissive.matches(Some("user-a"), Some("user-a")));
    assert!(!ScopeMatchPolicy::Permissive.matches(Some("user-a"), Some("user-b")));
    assert!(ScopeMatchPolicy::Permissive.matches(Some("user-a"), None));
    assert!(ScopeMatchPolicy::Permissive.matches(None, Some("user-a")));

    let strict = ScopeMatchPolicy::RequireDaemonScopeWhenExpected;
    assert!(strict.matches(Some("user-a"), Some("user-a")));
    assert!(!strict.matches(Some("user-a"), Some("user-b")));
    assert!(!strict.matches(Some("user-a"), None));
    assert!(!strict.matches(Some("user-a"), Some("   ")));
    assert!(strict.matches(None, Some("user-a")));
    assert!(strict.matches(None, None));
}

#[test]
fn authenticated_request_supports_op_alias_and_nudge_omitted_fields() {
    let legacy = r#"{"secret":"abc","op":{"type":"nudge"}}"#;
    let parsed: AuthenticatedRequest<String, String> = serde_json::from_str(legacy).unwrap();
    assert_eq!(parsed.secret, "abc");
    assert_eq!(
        parsed.request,
        DaemonRequest::Nudge {
            cmd: None,
            focus: None,
        }
    );

    let status_resp = DaemonResponse::<String>::Status(DaemonStatus {
        running: true,
        pid: Some(42),
        ..Default::default()
    });
    let encoded = serde_json::to_string(&status_resp).unwrap();
    let decoded: DaemonResponse<String> = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, status_resp);
}
