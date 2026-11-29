//! Pure response-adapter checks. No daemon, key store, HTTP server or IPC is used here.

use rail_core::error::ErrorClass;
use rail_core::ops::{ErrorCode, OpError};
use rail_core::splits::setup::{SetupEvent, SetupFailure, SetupReply};

use super::setup_response;

const PRIVATE_TEXT: &str = "synthetic-private-error-marker";

fn failure(event: SetupEvent, id: u64) -> SetupFailure {
    assert!(!format!("{event:?}").contains(PRIVATE_TEXT));
    match event {
        SetupEvent::Response {
            id: actual,
            reply: SetupReply::Failed(value),
        } => {
            assert_eq!(actual, id);
            value
        }
        _ => panic!("expected a correlated setup failure"),
    }
}

fn error(code: ErrorCode, detail: &str) -> OpError {
    OpError::new(code, ErrorClass::Permanent, PRIVATE_TEXT)
        .with_detail(detail)
        .with_hint(PRIVATE_TEXT)
}

#[test]
fn split_setup_effects_pure_machine_codes_have_safe_actionable_failures() {
    for (detail, expected) in [
        ("conflict", SetupFailure::Conflict),
        (
            "credential_unavailable",
            SetupFailure::CredentialUnavailable,
        ),
        ("auth_failed", SetupFailure::AuthFailed),
        ("storage_failed", SetupFailure::StorageFailed),
        ("schema_too_new", SetupFailure::SchemaTooNew),
        ("damaged_schema", SetupFailure::DamagedSchema),
        ("rate_limited", SetupFailure::Unavailable),
        ("budget_paused", SetupFailure::Unavailable),
        ("not_found", SetupFailure::SessionExpired),
    ] {
        let event = setup_response(17, Err(error(ErrorCode::InvalidInput, detail)));
        assert_eq!(failure(event, 17), expected, "detail code {detail}");
    }
}

#[test]
fn split_setup_effects_pure_transport_errors_keep_the_request_identity() {
    for code in [ErrorCode::Daemon, ErrorCode::Timeout, ErrorCode::Internal] {
        // Even text resembling an ordinary refusal must not hide an unknown outcome.
        let event = setup_response(29, Err(error(code, "conflict")));
        assert_eq!(failure(event, 29), SetupFailure::Disconnected);
    }
}

#[test]
fn split_setup_effects_pure_error_details_are_exact_codes_never_display_text() {
    for detail in [
        PRIVATE_TEXT,
        "conflict: synthetic-private-error-marker",
        " AUTH_FAILED ",
    ] {
        let event = setup_response(43, Err(error(ErrorCode::InvalidInput, detail)));
        assert_eq!(failure(event, 43), SetupFailure::StorageFailed);
    }
    for (code, expected) in [
        (ErrorCode::Auth, SetupFailure::AuthFailed),
        (ErrorCode::Secrets, SetupFailure::CredentialUnavailable),
        (ErrorCode::Network, SetupFailure::Unavailable),
        (ErrorCode::Provider, SetupFailure::Unavailable),
        (ErrorCode::Store, SetupFailure::StorageFailed),
        (ErrorCode::Config, SetupFailure::StorageFailed),
        (ErrorCode::Unsupported, SetupFailure::UnsupportedSetup),
        (ErrorCode::NotFound, SetupFailure::SessionExpired),
    ] {
        let event = setup_response(59, Err(error(code, PRIVATE_TEXT)));
        assert_eq!(failure(event, 59), expected, "outer code {code:?}");
    }
}
