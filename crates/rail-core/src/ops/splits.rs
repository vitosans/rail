//! Local split-inbox RPC request and response contracts.
//!
//! Mutation inputs deny unknown fields. These operations are local daemon APIs;
//! their presence here does not expose them through the public MCP surface.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::SecretsBackend;
use crate::ops::Secret;
use crate::splits::{
    ApplicableRule, ConfigRevision, CredentialRef, RouteOutcome, RoutingSender, RuleDecision,
    RulesRevision, RuntimeGeneration, SetupSessionId, SplitAccount, SplitDefinition, SplitId,
    SplitResolution, SplitScope, SplitSetupRecord, SplitViewRevision, ThreadRef, UndoToken,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitFeatureState {
    Disabled,
    SetupRequired,
    Ready,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitApplyState {
    Applied,
    SetupRequired,
    RepairRequired,
    SavedPendingReconcile,
}

/// Stable detail codes carried by the existing operation error envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitErrorCode {
    InvalidDefinition,
    Conflict,
    NotFound,
    SetupRequired,
    CredentialUnavailable,
    AuthFailed,
    RateLimited,
    BudgetPaused,
    InvalidResponse,
    InputLimited,
    UndoConflict,
    UndoExpired,
    StorageFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitPauseReason {
    SetupRequired,
    CredentialUnavailable,
    AuthFailed,
    RateLimited,
    ProviderUnavailable,
    BudgetPaused,
    InvalidResponse,
    StorageFailed,
    InvalidConfig,
    UnsupportedSetup,
    ReconcilePending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitSetupMode {
    Initial,
    Repair,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitAuthStatus {
    Authenticated,
    AuthFailed,
    Unavailable,
    Reused,
}

/// Availability of an existing reference, not proof of fresh authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitCredentialState {
    Missing,
    Ready,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitCounts {
    /// Null means unavailable; zero is a known empty view.
    pub unsorted: Option<u64>,
    pub splits: BTreeMap<SplitId, Option<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitServiceStatus {
    pub pause_reason: Option<SplitPauseReason>,
    pub pending_count: u64,
    pub error_count: u64,
    pub requests_started_today: u32,
    pub daily_request_limit: u32,
    pub next_retry_at: Option<i64>,
    pub budget_reset_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitListRequest {
    /// None means all configured accounts; Some([]) means an empty view.
    #[serde(default)]
    pub accounts: Option<Vec<i64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitListResponse {
    /// Accounts authorized for hosted sorting, across all splits and list filters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosted_accounts: Vec<String>,
    pub revision: ConfigRevision,
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
    pub feature_state: SplitFeatureState,
    pub definitions: Vec<SplitDefinition>,
    pub counts: SplitCounts,
    pub service_status: SplitServiceStatus,
}

impl SplitListResponse {
    /// Provider recovery delays remote evaluations while local routes remain writable.
    #[must_use]
    pub fn local_routing_ready(&self) -> bool {
        self.feature_state == SplitFeatureState::Ready
            || (self.feature_state == SplitFeatureState::Paused
                && self.service_status.pause_reason == Some(SplitPauseReason::ProviderUnavailable))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitEnableRequest {
    pub enabled: bool,
    pub expected_revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitEnableResponse {
    pub revision: ConfigRevision,
    pub state: SplitApplyState,
}

/// Remove the selected items after the user has disabled hosted sorting and confirmed.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitCleanupRequest {
    pub expected_revision: ConfigRevision,
    #[serde(default)]
    pub delete_key: bool,
    #[serde(default)]
    pub delete_data: bool,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitCleanupResponse {
    pub revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitPutRequest {
    pub create: bool,
    #[serde(deserialize_with = "deserialize_full_definition")]
    #[schemars(with = "FullSplitDefinition")]
    pub definition: SplitDefinition,
    pub expected_revision: ConfigRevision,
}

/// Private wire adapter: TOML may omit defaults, while RPC edits replace a full definition.
/// It does not create a second public domain type for consumers.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FullSplitDefinition {
    id: SplitId,
    name: String,
    question: String,
    filter: String,
    enabled: bool,
    hide_empty: bool,
    remove_from_unsorted: bool,
}

impl From<FullSplitDefinition> for SplitDefinition {
    fn from(value: FullSplitDefinition) -> Self {
        Self {
            id: value.id,
            name: value.name,
            question: value.question,
            filter: value.filter,
            enabled: value.enabled,
            hide_empty: value.hide_empty,
            remove_from_unsorted: value.remove_from_unsorted,
        }
    }
}

fn deserialize_full_definition<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SplitDefinition, D::Error> {
    FullSplitDefinition::deserialize(deserializer).map(Into::into)
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitPutResponse {
    pub revision: ConfigRevision,
    pub definition: SplitDefinition,
    pub state: SplitApplyState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitDeleteRequest {
    pub split_id: SplitId,
    pub expected_revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitDeleteResponse {
    pub revision: ConfigRevision,
    pub state: SplitApplyState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitReorderRequest {
    pub split_ids: Vec<SplitId>,
    pub expected_revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitReorderResponse {
    pub revision: ConfigRevision,
    pub state: SplitApplyState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRouteRequest {
    pub threads: Vec<ThreadRef>,
    #[serde(default)]
    pub source_split_id: Option<SplitId>,
    #[serde(default)]
    pub destination_split_id: Option<SplitId>,
    pub scope: SplitScope,
    pub expected_rules_revision: RulesRevision,
    pub expected_revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRouteResponse {
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
    pub undo_token: UndoToken,
    pub affected_conversations: u64,
    pub selected_outcomes: Vec<RouteOutcome>,
}

/// Read-only preview shares the route validation/CAS inputs, never its side effects.
pub type SplitRoutePreviewRequest = SplitRouteRequest;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRoutePreviewResponse {
    pub revision: ConfigRevision,
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
    pub affected_conversations: u64,
    pub selected_outcomes: Vec<RouteOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRulesListRequest {
    pub thread: ThreadRef,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_question_versions: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRulesListResponse {
    pub revision: ConfigRevision,
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
    pub routing_sender: Option<RoutingSender>,
    pub applicable_rules: Vec<ApplicableRule>,
    pub resolutions: BTreeMap<SplitId, SplitResolution>,
    /// Returned only to clients that requested producer details.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub question_versions: BTreeMap<SplitId, u32>,
}

/// One reconciled configuration can span many pages. Publication preserves this identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachEpoch {
    pub generation: RuntimeGeneration,
    #[serde(with = "crate::splits::uuid_string")]
    #[schemars(with = "String")]
    pub rebuild_id: uuid::Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachReadRequest {
    pub thread: ThreadRef,
    pub expected_revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachReadResponse {
    pub thread: ThreadRef,
    pub epoch: SplitTeachEpoch,
    pub rules: SplitRulesListResponse,
    /// Retained, opted-in examples for this conversation under the current criteria.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lessons: BTreeMap<SplitId, RuleDecision>,
    /// Cached local suggestions. The token binds the action to this exact selected read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub proposals: BTreeMap<SplitId, SplitTeachProposal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitTeachAction {
    Include,
    Exclude,
    Abstain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachProposal {
    pub action: SplitTeachAction,
    pub source: SplitTeachProposalSource,
    pub token: ConfigRevision,
    /// Version of the on-device learner that made this proposal for the account and split.
    /// It names no hosted model: the hosted classifier has no version setting.
    pub learner_version: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitTeachProposalSource {
    Learned,
    CurrentFiling,
    Practice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitTeachFeedback {
    Accept,
    Reject,
    CorrectInclude,
    CorrectExclude,
}

impl SplitTeachFeedback {
    #[must_use]
    pub const fn filing(self, action: SplitTeachAction) -> Option<RuleDecision> {
        let included = match action {
            SplitTeachAction::Include => true,
            SplitTeachAction::Exclude => false,
            SplitTeachAction::Abstain => return None,
        };
        let include = match self {
            Self::Accept => included,
            Self::Reject => !included,
            Self::CorrectInclude => true,
            Self::CorrectExclude => false,
        };
        Some(if include {
            RuleDecision::Include
        } else {
            RuleDecision::Exclude
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachFeedbackRequest {
    pub thread: ThreadRef,
    pub split_id: SplitId,
    pub expected_revision: ConfigRevision,
    pub expected_rules_revision: RulesRevision,
    pub expected_epoch: SplitTeachEpoch,
    pub proposal: SplitTeachProposal,
    pub feedback: SplitTeachFeedback,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachApplyRequest {
    pub thread: ThreadRef,
    pub split_id: SplitId,
    pub decision: RuleDecision,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub learn_similar: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forget_example: bool,
    pub expected_revision: ConfigRevision,
    pub expected_rules_revision: RulesRevision,
    pub expected_epoch: SplitTeachEpoch,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachUndoRequest {
    pub thread: ThreadRef,
    pub split_id: SplitId,
    pub undo_token: UndoToken,
    pub expected_revision: ConfigRevision,
    pub expected_rules_revision: RulesRevision,
    pub expected_epoch: SplitTeachEpoch,
}

/// Bound the work of reviewing and committing a group in one writer transaction.
pub const MAX_TEACH_BULK_THREADS: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachBulkReadRequest {
    pub threads: Vec<ThreadRef>,
    pub split_id: SplitId,
    pub expected_revision: ConfigRevision,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachBulkRow {
    pub thread: ThreadRef,
    pub subject: String,
    pub review_token: ConfigRevision,
    pub proposal: Option<SplitTeachProposal>,
    /// The local learner has usable evidence for this conversation and split.
    pub can_learn: bool,
}

impl fmt::Debug for SplitTeachBulkRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SplitTeachBulkRow")
            .field("thread", &self.thread)
            .field("proposal", &self.proposal)
            .field("can_learn", &self.can_learn)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachBulkReadResponse {
    pub split_id: SplitId,
    pub revision: ConfigRevision,
    pub rules_revision: RulesRevision,
    pub epoch: SplitTeachEpoch,
    pub rows: Vec<SplitTeachBulkRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachBulkItem {
    pub thread: ThreadRef,
    /// Binds even an unsigned example to exactly the local evidence the user reviewed.
    pub review_token: ConfigRevision,
    /// The binary suggestion actually shown and judged, if any.
    pub proposal: Option<SplitTeachProposal>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachBulkApplyRequest {
    pub split_id: SplitId,
    pub decision: RuleDecision,
    pub expected_revision: ConfigRevision,
    pub expected_rules_revision: RulesRevision,
    pub expected_epoch: SplitTeachEpoch,
    pub items: Vec<SplitTeachBulkItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTeachBulkUndoRequest {
    pub threads: Vec<ThreadRef>,
    pub split_id: SplitId,
    pub undo_token: UndoToken,
    pub expected_revision: ConfigRevision,
    pub expected_rules_revision: RulesRevision,
    pub expected_epoch: SplitTeachEpoch,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRulesResetRequest {
    pub thread: ThreadRef,
    #[serde(default)]
    pub split_id: Option<SplitId>,
    pub scope: SplitScope,
    pub expected_rules_revision: RulesRevision,
    pub expected_revision: ConfigRevision,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRulesResetResponse {
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
    pub undo_token: UndoToken,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitUndoRequest {
    pub undo_token: UndoToken,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitUndoResponse {
    pub view_revision: SplitViewRevision,
    pub rules_revision: RulesRevision,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRetryRequest {
    #[serde(default)]
    pub thread: Option<ThreadRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitRetryResponse {
    pub queued: u64,
    pub paused_reason: Option<SplitPauseReason>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupBeginRequest {
    pub expected_revision: ConfigRevision,
    pub mode: SplitSetupMode,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupSettings {
    pub enabled: bool,
    pub accounts: Vec<String>,
    pub available_accounts: Vec<SplitAccount>,
    pub default_backend: SecretsBackend,
    pub credential_state: SplitCredentialState,
    pub daily_request_limit: u32,
    pub setup: Option<SplitSetupRecord>,
}

impl fmt::Debug for SplitSetupSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SplitSetupSettings { <redacted> }")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupBeginResponse {
    pub session_id: SetupSessionId,
    pub current_nonsecret_settings: SplitSetupSettings,
}

/// Secret-bearing IPC request: explicitly exclude it from tracing at the handler boundary.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupVerifyRequest {
    pub session_id: SetupSessionId,
    pub backend: SecretsBackend,
    /// Omitted only when deliberately reusing an existing valid credential in repair/settings.
    #[serde(default)]
    pub api_key: Option<Secret>,
}

impl fmt::Debug for SplitSetupVerifyRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SplitSetupVerifyRequest { <redacted> }")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupVerifyResponse {
    pub key_ready: bool,
    pub auth_status: SplitAuthStatus,
}

/// Saves the nonsecret settings chosen in a setup session.
///
/// A commit never grants consent, also with `enable: true` and a list of `accounts`. The
/// daemon records consent only from the disclosure step that it drives itself in the setup
/// session. An account without consent recorded by the daemon sends no mail content.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupCommitRequest {
    pub session_id: SetupSessionId,
    pub accounts: Vec<String>,
    pub daily_request_limit: u32,
    pub enable: bool,
    pub expected_revision: ConfigRevision,
}

impl fmt::Debug for SplitSetupCommitRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SplitSetupCommitRequest { <redacted> }")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupCommitResponse {
    pub revision: ConfigRevision,
    pub state: SplitApplyState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupCancelRequest {
    pub session_id: SetupSessionId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitCleanupWarningCode {
    CredentialCleanupFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitCleanupWarning {
    pub code: SplitCleanupWarningCode,
    pub credential_ref: CredentialRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupCancelResponse {
    pub cancelled: bool,
    pub cleanup_warning: Option<SplitCleanupWarning>,
}

/// The setup wizard's request to record hosted-sorting consent for the session's accounts. The
/// first request carries no `confirm`; the second carries `confirm: true` and the `plan` digest
/// that the daemon showed with its consent text.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupConsentRequest {
    pub session_id: SetupSessionId,
    pub accounts: Vec<String>,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub plan: Option<String>,
}

impl fmt::Debug for SplitSetupConsentRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SplitSetupConsentRequest { <redacted> }")
    }
}

/// The normalised account addresses for which the daemon recorded consent.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupConsentResponse {
    pub accounts: Vec<String>,
}

impl fmt::Debug for SplitSetupConsentResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SplitSetupConsentResponse { <redacted> }")
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitChangedNotice {
    pub view_revision: SplitViewRevision,
}

/// Content-free live activity of the local feedback trainer.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitTrainingNotice {
    pub active: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitStatusNotice {
    pub state: SplitFeatureState,
    pub pending_count: u64,
    pub error_count: u64,
    pub next_retry_at: Option<i64>,
}

#[cfg(test)]
#[path = "splits_tests.rs"]
mod tests;
