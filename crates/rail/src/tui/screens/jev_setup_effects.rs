//! Setup effects use the existing typed daemon client and the same live connection.
//!
//! The caller owns task lifetime and applies the returned event to the current modal.
//! Do not retry writes, reconnect within an effect, log requests, or abort a save and
//! present it as cancelled. A response retains its wizard request ID even on failure.

use rail_core::daemon::DaemonClient;
use rail_core::ops::{ErrorCode, OpError, op};
use rail_core::splits::setup::{SetupEffect, SetupEvent, SetupFailure, SetupReply, SetupRequest};

/// Run one effect through the supplied connection without reconnecting or retrying.
pub(crate) async fn execute_setup_effect(client: &DaemonClient, effect: SetupEffect) -> SetupEvent {
    let SetupEffect { id, request } = effect;
    let result = match request {
        SetupRequest::Begin(request) => client
            .call::<op::SplitSetupBegin>(&request)
            .await
            .map(SetupReply::Begun),
        SetupRequest::Verify(request) => client
            .call::<op::SplitSetupVerify>(&request)
            .await
            .map(SetupReply::Verified),
        SetupRequest::Commit(request) => client
            .call::<op::SplitSetupCommit>(&request)
            .await
            .map(SetupReply::Committed),
        SetupRequest::Cancel(request) => client
            .call::<op::SplitSetupCancel>(&request)
            .await
            .map(SetupReply::Cancelled),
        SetupRequest::Reload(request) => client
            .call::<op::SplitList>(&request)
            .await
            .map(|response| SetupReply::Revision(response.revision)),
    };
    setup_response(id, result)
}

fn setup_response(id: u64, result: Result<SetupReply, OpError>) -> SetupEvent {
    SetupEvent::Response {
        id,
        reply: result.unwrap_or_else(|error| SetupReply::Failed(safe_failure(&error))),
    }
}

/// Only frozen machine codes cross this boundary. All diagnostic strings are discarded.
fn safe_failure(error: &OpError) -> SetupFailure {
    if matches!(
        error.code,
        ErrorCode::Daemon | ErrorCode::Timeout | ErrorCode::Internal
    ) {
        return SetupFailure::Disconnected;
    }
    match error.detail.as_ref().map(|detail| detail.get().as_str()) {
        Some("conflict" | "setup_required") => SetupFailure::Conflict,
        Some("credential_unavailable") => SetupFailure::CredentialUnavailable,
        Some("auth_failed") => SetupFailure::AuthFailed,
        Some("storage_failed") => SetupFailure::StorageFailed,
        Some("schema_too_new") => SetupFailure::SchemaTooNew,
        Some("damaged_schema") => SetupFailure::DamagedSchema,
        Some("rate_limited" | "budget_paused") => SetupFailure::Unavailable,
        Some("not_found") => SetupFailure::SessionExpired,
        Some("invalid_response") => SetupFailure::Disconnected,
        _ => match error.code {
            ErrorCode::Auth => SetupFailure::AuthFailed,
            ErrorCode::Secrets => SetupFailure::CredentialUnavailable,
            ErrorCode::Network | ErrorCode::Provider => SetupFailure::Unavailable,
            ErrorCode::Unsupported => SetupFailure::UnsupportedSetup,
            ErrorCode::NotFound => SetupFailure::SessionExpired,
            ErrorCode::Cancelled => SetupFailure::Disconnected,
            _ => SetupFailure::StorageFailed,
        },
    }
}

#[cfg(test)]
#[path = "jev_setup_effects_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "jev_setup_ipc_tests.rs"]
mod ipc_tests;
