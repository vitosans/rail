use crate::error::ErrorClass;
use crate::splits::{
    ConfigRevision, DefinitionHash, RuleDecision, RulesRevision, RuntimeGeneration, SplitId,
    SplitScope, SplitViewRevision,
};
use serde::{Deserialize, Serialize};

/// Stable, content-free repository errors. SQLite error text can contain mail and is discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SplitStoreError {
    #[error("split storage failed")]
    Storage(ErrorClass),
    #[error("split storage was created by a newer Rail version")]
    SchemaTooNew,
    #[error("split storage is damaged")]
    DamagedSchema,
    #[error("another database object depends on split storage")]
    SchemaInUse,
    #[error("split state changed")]
    Conflict,
    #[error("split routing is not ready")]
    NotReady,
    #[error("selected conversation has more than 100 messages")]
    InputLimited,
    #[error("selected conversation exceeds the local limit for routing headers or associations")]
    RelatedInputLimited,
    #[error("split configuration history exceeds the local inspection limit during reconciliation")]
    CheckpointLimited,
    #[error("split target was not found")]
    NotFound,
    #[error("invalid split request")]
    InvalidInput,
    #[error("split choices changed after this action")]
    UndoConflict,
    #[error("split undo expired")]
    UndoExpired,
    #[error("split request limit reached")]
    BudgetPaused,
    #[error("split lease has already reserved a request")]
    AlreadyReserved,
    #[error("split lease is no longer current")]
    StaleLease,
}

impl SplitStoreError {
    #[must_use]
    pub const fn class(self) -> ErrorClass {
        match self {
            Self::Storage(class) => class,
            _ => ErrorClass::Permanent,
        }
    }
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Storage(_) => "storage_failed",
            Self::SchemaTooNew => "schema_too_new",
            Self::DamagedSchema => "damaged_schema",
            Self::SchemaInUse => "schema_in_use",
            Self::Conflict | Self::StaleLease | Self::AlreadyReserved => "conflict",
            Self::NotReady => "setup_required",
            Self::InputLimited | Self::RelatedInputLimited | Self::CheckpointLimited => {
                "input_limited"
            }
            Self::NotFound => "not_found",
            Self::InvalidInput => "invalid_definition",
            Self::UndoConflict => "undo_conflict",
            Self::UndoExpired => "undo_expired",
            Self::BudgetPaused => "budget_paused",
        }
    }
}

impl From<rusqlite::Error> for SplitStoreError {
    fn from(error: rusqlite::Error) -> Self {
        let transient = matches!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        );
        Self::Storage(if transient {
            ErrorClass::Transient
        } else {
            ErrorClass::Permanent
        })
    }
}

impl From<serde_json::Error> for SplitStoreError {
    fn from(_: serde_json::Error) -> Self {
        Self::Storage(ErrorClass::Permanent)
    }
}

impl From<crate::store::StoreError> for SplitStoreError {
    fn from(error: crate::store::StoreError) -> Self {
        use crate::store::StoreError;
        match error {
            StoreError::TooNew { .. } | StoreError::SplitSchemaTooNew { .. } => Self::SchemaTooNew,
            StoreError::DamagedSplitSchema { .. } => Self::DamagedSchema,
            StoreError::SplitSchemaInUse => Self::SchemaInUse,
            StoreError::Split(error) => error,
            other => Self::Storage(other.class()),
        }
    }
}

/// No account addresses, questions, or credentials are exposed in runtime status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeState {
    pub revision: ConfigRevision,
    pub generation: RuntimeGeneration,
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
    pub enabled: bool,
    pub ready: bool,
    pub daily_request_limit: u32,
}

impl RuntimeState {
    pub(crate) fn daily_limit_reached(&self, started: u32) -> bool {
        self.daily_request_limit != crate::config::splits::UNLIMITED_DAILY_REQUESTS
            && started >= self.daily_request_limit
    }
}

/// An exact logical rule key and its simulated/replacement value. None is a clear tombstone.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleChange {
    pub account_id: i64,
    pub split_id: SplitId,
    pub scope: SplitScope,
    pub subject: String,
    pub thread_id: Option<i64>,
    pub decision: Option<RuleDecision>,
}

impl std::fmt::Debug for RuleChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RuleChange { <redacted> }")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirtyReason {
    Semantic,
    LocalFilter,
    Eligibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Transient,
    RateLimited,
    AuthFailed,
    InvalidResponse,
    Permanent,
    InputLimited,
}

impl FailureKind {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::Transient => "service_unavailable",
            Self::RateLimited => "rate_limited",
            Self::AuthFailed => "auth_failed",
            Self::InvalidResponse => "invalid_response",
            Self::Permanent => "evaluation_failed",
            Self::InputLimited => "input_limited",
        }
    }
    pub(crate) const fn retryable(self) -> bool {
        matches!(self, Self::Transient | Self::RateLimited)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetReservation {
    pub utc_day: String,
    pub requests_started: u32,
}

/// Only Reserved authorizes one transport request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestReservation {
    Reserved(BudgetReservation),
    BudgetPaused { retry_at: i64 },
    ProviderDeferred { retry_at: i64 },
}

#[derive(Clone, PartialEq, Eq)]
pub struct ReconcileToken {
    pub rebuild_id: uuid::Uuid,
    pub revision: ConfigRevision,
    pub generation: RuntimeGeneration,
}

impl std::fmt::Debug for ReconcileToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReconcileToken { <redacted> }")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcilePhase {
    Rules,
    Predictions,
    Memberships,
    Jobs,
    Threads,
    Definitions,
    Scan,
    Dirty,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileProgress {
    pub token: ReconcileToken,
    pub phase: ReconcilePhase,
    /// Work in this command: at most 100 child rows or 100 conversation identities.
    pub processed: usize,
    pub ready_to_finish: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchPause {
    AuthFailed,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RepairContext {
    pub revision: ConfigRevision,
    pub generation: RuntimeGeneration,
    /// Hash of the nonsecret credential reference and backend.
    pub credential_binding_hash: DefinitionHash,
    pub pause_epoch: i64,
}

impl std::fmt::Debug for RepairContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RepairContext { <redacted> }")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRecoveryStatus {
    pub deadline: i64,
    pub checking: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchStatus {
    pub runtime: RuntimeState,
    pub pause: Option<DispatchPause>,
    /// Active Retry-After for this daemon's shared provider endpoint.
    pub provider_retry_after: Option<i64>,
    pub recovery: Option<ProviderRecoveryStatus>,
    pub pending: u64,
    pub errors: u64,
    pub inflight: u64,
    pub next_wake_at: Option<i64>,
    /// The clock reading this status was computed at.
    pub computed_at: i64,
    pub utc_day: String,
    pub requests_started: u32,
    pub budget_reset_at: i64,
}

impl DispatchStatus {
    pub(crate) fn public_retry_at(&self) -> Option<i64> {
        if self.provider_retry_after.is_none() && self.recovery.as_ref().is_some_and(|r| r.checking)
        {
            None
        } else {
            self.next_wake_at
        }
    }

    /// The retry time shown to clients: only a time still ahead. Work that is already due,
    /// for example waiting for a free request slot, has no retry time to show.
    pub(crate) fn client_retry_at(&self) -> Option<i64> {
        self.public_retry_at().filter(|at| *at > self.computed_at)
    }
}

pub(super) type StoreResult<T> = Result<T, SplitStoreError>;
