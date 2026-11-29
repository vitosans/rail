//! Shared split identity, policy, and cross-lane payloads.
//!
//! All mail-bearing values have deliberately redacted `Debug`. Serde is the explicit
//! storage/IPC boundary; serializing these values is not appropriate for routine logging.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::config::SecretsBackend;

macro_rules! redacted_debug {
    ($($name:ty),+ $(,)?) => {
        $(impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), " { <redacted> }"))
            }
        })+
    };
}

/// Invalid persisted or wire identity. The rejected value is never carried in an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("invalid split identity")]
    InvalidUuid,
    #[error("invalid split revision or hash")]
    InvalidHash,
}

impl IdentityError {
    #[must_use]
    pub const fn class(self) -> crate::error::ErrorClass {
        crate::error::ErrorClass::Permanent
    }
}

macro_rules! uuid_id {
    ($name:ident) => {
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        #[serde(try_from = "String", into = "String")]
        #[schemars(with = "String")]
        pub struct $name(Uuid);

        impl $name {
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }
            #[must_use]
            pub const fn from_uuid(value: Uuid) -> Self {
                Self(value)
            }
            #[must_use]
            pub const fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl FromStr for $name {
            type Err = IdentityError;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(value)
                    .map(Self)
                    .map_err(|_| IdentityError::InvalidUuid)
            }
        }
        impl TryFrom<String> for $name {
            type Error = IdentityError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                value.parse()
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.to_string()
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.hyphenated().fmt(formatter)
            }
        }
    };
}

uuid_id!(SplitId);
uuid_id!(CredentialRef);
uuid_id!(UndoToken);
uuid_id!(SetupSessionId);

impl SplitId {
    /// Jev map key; display names never determine answer identity.
    #[must_use]
    pub fn question_id(self) -> String {
        format!("split_{}", self.0.simple())
    }
}

macro_rules! hash_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(try_from = "String", into = "String")]
        #[schemars(with = "String")]
        pub struct $name(String);

        impl $name {
            /// Hash the complete bytes. Canonical semantic encoding is the input compiler's job.
            #[must_use]
            pub fn from_bytes(bytes: &[u8]) -> Self {
                Self(
                    Sha256::digest(bytes)
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                )
            }
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl FromStr for $name {
            type Err = IdentityError;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                if value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    Ok(Self(value.to_owned()))
                } else {
                    Err(IdentityError::InvalidHash)
                }
            }
        }
        impl TryFrom<String> for $name {
            type Error = IdentityError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                value.parse()
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

hash_id!(ConfigRevision);
hash_id!(QuestionHash);
hash_id!(InputHash);
hash_id!(DefinitionHash);

macro_rules! revision {
    ($name:ident) => {
        #[derive(
            Debug,
            Clone,
            Copy,
            Default,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub i64);
    };
}

revision!(RuntimeGeneration);
revision!(RuleRevision);
revision!(RulesRevision);
revision!(SplitViewRevision);

/// An opaque reference after lookup; every field must be checked before a mutation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThreadRef {
    pub account_id: i64,
    pub account_address: String,
    pub thread_id: i64,
    pub remote_thread_id: String,
    #[serde(with = "uuid_string")]
    #[schemars(with = "String")]
    pub incarnation: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitScope {
    Conversation,
    Sender,
    Domain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleDecision {
    Include,
    Exclude,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionKind {
    Included,
    Excluded,
    Uncertain,
    Pending,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionSource {
    Conversation,
    Sender,
    Domain,
    Filter,
    Personal,
    Jev,
    None,
}

impl ResolutionSource {
    #[must_use]
    pub const fn is_manual(self) -> bool {
        matches!(self, Self::Conversation | Self::Sender | Self::Domain)
    }
}

/// Variant order is intentionally the lexicographic order of the wire reason codes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PartialReason {
    BodyMissing,
    BodyTruncated,
    HeadersTruncated,
    OlderMessagesOmitted,
    StateLimited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "CompletenessWire", into = "CompletenessWire")]
#[schemars(with = "CompletenessWire")]
pub enum InputCompleteness {
    Complete,
    Partial { reasons: BTreeSet<PartialReason> },
}

impl InputCompleteness {
    #[must_use]
    pub fn partial(reasons: impl IntoIterator<Item = PartialReason>) -> Self {
        let reasons: BTreeSet<_> = reasons.into_iter().collect();
        if reasons.is_empty() {
            Self::Complete
        } else {
            Self::Partial { reasons }
        }
    }
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum CompletenessStatus {
    Complete,
    Partial,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CompletenessWire {
    status: CompletenessStatus,
    reasons: BTreeSet<PartialReason>,
}

impl From<InputCompleteness> for CompletenessWire {
    fn from(value: InputCompleteness) -> Self {
        match value {
            InputCompleteness::Complete => Self {
                status: CompletenessStatus::Complete,
                reasons: BTreeSet::new(),
            },
            InputCompleteness::Partial { reasons } => Self {
                status: CompletenessStatus::Partial,
                reasons,
            },
        }
    }
}

impl TryFrom<CompletenessWire> for InputCompleteness {
    type Error = &'static str;
    fn try_from(value: CompletenessWire) -> Result<Self, Self::Error> {
        match (value.status, value.reasons.is_empty()) {
            (CompletenessStatus::Complete, true) => Ok(Self::Complete),
            (CompletenessStatus::Partial, false) => Ok(Self::Partial {
                reasons: value.reasons,
            }),
            _ => Err("inconsistent input completeness"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitResolution {
    pub kind: ResolutionKind,
    pub source: ResolutionSource,
    pub probability: Option<f64>,
    pub removal_safe: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveInput {
    /// Current provider inbox/snooze scope AND account consent.
    pub eligible: bool,
    pub split_enabled: bool,
    pub conversation: Option<RuleDecision>,
    pub sender: Option<RuleDecision>,
    pub domain: Option<RuleDecision>,
    pub filter_matches: bool,
    /// Only a current validated probability belongs here; the resolver also rejects invalid numbers.
    pub probability: Option<f64>,
    /// Used when no current valid probability is available.
    pub error: bool,
    pub completeness: InputCompleteness,
    pub lower: f64,
    pub upper: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitDecision {
    pub enabled: bool,
    pub remove_from_unsorted: bool,
    pub resolution: SplitResolution,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutingSender {
    pub address: String,
    pub domain: String,
}

/// The one definition shape shared by TOML, domain snapshots, and local RPCs.
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitDefinition {
    pub id: SplitId,
    pub name: String,
    pub question: String,
    #[serde(default)]
    pub filter: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub hide_empty: bool,
    #[serde(default)]
    pub remove_from_unsorted: bool,
    #[serde(
        default = "default_lower",
        deserialize_with = "read_legacy_lower",
        skip_serializing
    )]
    #[schemars(skip)]
    pub lower: f64,
    #[serde(
        default = "default_upper",
        deserialize_with = "read_legacy_upper",
        skip_serializing
    )]
    #[schemars(skip)]
    pub upper: f64,
}

impl SplitDefinition {
    /// A validated split with no semantic question is decided by its local Rail filter.
    #[must_use]
    pub fn is_filter_only(&self) -> bool {
        self.question.trim().is_empty()
    }
}

const fn default_true() -> bool {
    true
}
pub const LOWER_THRESHOLD: f64 = 0.3;
pub const UPPER_THRESHOLD: f64 = 0.7;

const fn default_lower() -> f64 {
    LOWER_THRESHOLD
}
const fn default_upper() -> f64 {
    UPPER_THRESHOLD
}

// Earlier development builds wrote thresholds to TOML. Keep those configurations
// readable while applying the same routing policy to every split.
fn read_legacy_lower<'de, D: serde::Deserializer<'de>>(value: D) -> Result<f64, D::Error> {
    f64::deserialize(value).map(|_| LOWER_THRESHOLD)
}

fn read_legacy_upper<'de, D: serde::Deserializer<'de>>(value: D) -> Result<f64, D::Error> {
    f64::deserialize(value).map(|_| UPPER_THRESHOLD)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSetupRecord {
    pub setup_version: u32,
    pub consent_version: u32,
    pub credential_backend: SecretsBackend,
    pub credential_ref: CredentialRef,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitAccount {
    pub account_id: i64,
    pub address: String,
}

/// Immutable validated reconciliation input. Account removal and revoked consent differ.
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitSnapshot {
    pub revision: ConfigRevision,
    pub enabled: bool,
    /// Every currently configured account, including unconsented accounts.
    pub active_accounts: Vec<SplitAccount>,
    /// Resolved subset of `active_accounts` allowed to send semantic input.
    pub consented_accounts: Vec<i64>,
    pub model: String,
    pub daily_request_limit: u32,
    pub setup: Option<SplitSetupRecord>,
    pub definitions: Vec<SplitDefinition>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawConversation {
    pub thread: ThreadRef,
    pub dirty_revision: i64,
    pub owner: String,
    pub anchor: Option<RoutingSender>,
    pub messages: Vec<RawMessage>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawMessage {
    pub remote_id: String,
    pub local_id: i64,
    pub from_raw: String,
    pub to_raw: String,
    pub cc_raw: String,
    pub subject: String,
    pub date: Option<i64>,
    pub internal_date: i64,
    pub snippet: Option<String>,
    pub body_text: Option<String>,
    pub body_fetched: bool,
    pub is_draft: bool,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanonicalInput {
    pub hash: InputHash,
    pub state: serde_json::Value,
    pub completeness: InputCompleteness,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparedInput {
    pub thread: ThreadRef,
    pub expected_dirty_revision: i64,
    pub canonical: CanonicalInput,
    pub anchor: Option<RoutingSender>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoulQuestionKind {
    Noul,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoulInstructions {
    pub task: String,
    pub criterion: String,
    pub context_rule: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoulQuestion {
    #[serde(rename = "type")]
    pub kind: NoulQuestionKind,
    pub instructions: NoulInstructions,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvaluationRequest {
    /// Internal dispatch hint. The transport adds the typed question only if it fits.
    #[serde(skip)]
    pub(crate) collect_mail_evidence: bool,
    pub model: String,
    pub state: serde_json::Value,
    pub questions: BTreeMap<String, NoulQuestion>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeaseToken {
    pub thread: ThreadRef,
    #[serde(with = "uuid_string")]
    #[schemars(with = "String")]
    pub lease_id: Uuid,
    pub generation: RuntimeGeneration,
    pub dirty_revision: i64,
    pub input_hash: InputHash,
    pub model: String,
    /// Local metadata captured when the store verifies the compiled questions.
    #[serde(
        default = "baseline_question_version",
        skip_serializing_if = "is_baseline_question_version"
    )]
    pub question_template_version: u32,
    pub question_hashes: BTreeMap<SplitId, QuestionHash>,
}

fn baseline_question_version() -> u32 {
    super::input::BASELINE_QUESTION_TEMPLATE.version()
}

fn is_baseline_question_version(version: &u32) -> bool {
    *version == baseline_question_version()
}

impl LeaseToken {
    /// Bind the verified wording to the durable reservation. Legacy v1 leases already store
    /// the bare UUID. The additional bytes for other versions disappear when the lease ends.
    pub(crate) fn storage_id(&self) -> String {
        if self.question_template_version == baseline_question_version() {
            self.lease_id.to_string()
        } else {
            format!("v{}:{}", self.question_template_version, self.lease_id)
        }
    }
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimedEvaluation {
    pub lease: LeaseToken,
    pub request: EvaluationRequest,
    pub lease_until: i64,
    pub attempt: u32,
}

/// Created by the response validator only after whole-batch validation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValidatedBatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_evidence: Option<super::MailEvidence>,
    pub model: String,
    pub answers: BTreeMap<SplitId, f64>,
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteOutcome {
    pub thread: ThreadRef,
    pub source_resolution: Option<SplitResolution>,
    pub destination_resolution: Option<SplitResolution>,
    pub requested_effect_applied: bool,
}

/// Only active rules appear in RPCs; cleared tombstones belong to the repository.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicableRule {
    pub split_id: SplitId,
    pub scope: SplitScope,
    pub subject: String,
    pub decision: RuleDecision,
    pub revision: RuleRevision,
}

redacted_debug!(
    ThreadRef,
    RoutingSender,
    SplitDefinition,
    SplitAccount,
    SplitSnapshot,
    RawConversation,
    RawMessage,
    CanonicalInput,
    PreparedInput,
    NoulInstructions,
    NoulQuestion,
    EvaluationRequest,
    LeaseToken,
    ClaimedEvaluation,
    ApplicableRule
);

/// UUID fields keep their exact Rust type without changing workspace dependency features.
pub(crate) mod uuid_string {
    use serde::{Deserialize, Deserializer, Serializer};
    use uuid::Uuid;

    pub fn serialize<S: Serializer>(value: &Uuid, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&value.hyphenated())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
        let value = String::deserialize(deserializer)?;
        Uuid::parse_str(&value).map_err(|_| serde::de::Error::custom("invalid split identity"))
    }
}
