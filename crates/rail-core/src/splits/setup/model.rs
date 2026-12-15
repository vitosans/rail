//! User input, daemon effects, and replies for the split setup wizard.

use std::fmt;

use crate::config::SecretsBackend;
use crate::ops::confirm::ConfirmPlan;
use crate::ops::splits::*;
use crate::splits::{ConfigRevision, SplitAccount};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStep {
    Loading,
    Consent,
    Connect,
    Review,
    Done,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupBusy {
    Starting,
    Consenting,
    /// A consent request that confirms the plan the daemon showed.
    Confirming,
    Verifying,
    Saving,
    Cancelling,
    Reloading,
}

/// Safe, actionable failures. Raw daemon or upstream error text never enters this model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupFailure {
    NoAccounts,
    InvalidKey,
    InvalidLimit,
    AuthFailed,
    Unavailable,
    CredentialUnavailable,
    ReviewRequired,
    Conflict,
    StorageFailed,
    SchemaTooNew,
    DamagedSchema,
    SessionExpired,
    Disconnected,
    CommitUnknown,
    UnsupportedSetup,
    CleanupUnconfirmed,
}

impl SetupFailure {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NoAccounts => "Select at least one account to continue.",
            Self::InvalidKey => "Enter a valid API key.",
            Self::InvalidLimit => "Enter 1 to 10000, or type Unlimited for no daily cap.",
            Self::AuthFailed => "The hosted classifier did not accept this key.",
            Self::Unavailable => "The hosted classifier is unavailable. Retry when connected.",
            Self::CredentialUnavailable => "Unlock the key store or choose a backend and key.",
            Self::ReviewRequired => "Settings saved. Reload to review setup before continuing.",
            Self::Conflict => "Settings changed. Reload and review your selections again.",
            Self::StorageFailed => "Setup could not be saved. Your selections are kept.",
            Self::SchemaTooNew => "Upgrade Rail to open this split inbox database.",
            Self::DamagedSchema => "Rail found a damaged split inbox database.",
            Self::SessionExpired => "Setup session expired. Reload before continuing.",
            Self::Disconnected => "Connection lost. Reconnect and review before saving.",
            Self::CommitUnknown => "Save outcome unknown. Reload before trying again.",
            Self::UnsupportedSetup => {
                "This setup version is not supported. Saved settings are unchanged."
            }
            Self::CleanupUnconfirmed => {
                "Setup closed. Temporary key cleanup could not be confirmed."
            }
        }
    }

    #[must_use]
    pub const fn class(self) -> crate::error::ErrorClass {
        match self {
            Self::Unavailable | Self::Disconnected | Self::CommitUnknown => {
                crate::error::ErrorClass::Transient
            }
            _ => crate::error::ErrorClass::Permanent,
        }
    }
}

/// Nonsecret draft; addresses and configuration are nevertheless redacted in diagnostics.
pub struct SetupDraft {
    pub available_accounts: Vec<SplitAccount>,
    pub accounts: Vec<String>,
    pub backend: SecretsBackend,
    pub daily_limit: String,
}

impl fmt::Debug for SetupDraft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SetupDraft { <redacted> }")
    }
}

/// The consent text and plan digest the daemon showed, held until the next Continue. The text
/// names the selected accounts, so diagnostics never print it.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedPlan(pub ConfirmPlan);

impl fmt::Debug for RedactedPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RedactedPlan { <redacted> }")
    }
}

pub enum SetupInput {
    Start,
    Continue,
    Back,
    Cancel,
    Retry,
    ToggleAccount(usize),
    Backend(SecretsBackend),
    KeyEdited,
    DailyLimit(String),
    Verify(Option<String>),
}

impl fmt::Debug for SetupInput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SetupInput { <redacted> }")
    }
}

#[derive(Debug)]
pub enum SetupRequest {
    Begin(SplitSetupBeginRequest),
    Verify(SplitSetupVerifyRequest),
    Commit(SplitSetupCommitRequest),
    Cancel(SplitSetupCancelRequest),
    Consent(SplitSetupConsentRequest),
    Reload(SplitListRequest),
}

#[derive(Debug)]
pub struct SetupEffect {
    pub id: u64,
    pub request: SetupRequest,
}

#[derive(Debug)]
pub enum SetupReply {
    Begun(SplitSetupBeginResponse),
    Verified(SplitSetupVerifyResponse),
    Committed(SplitSetupCommitResponse),
    Cancelled(SplitSetupCancelResponse),
    ConsentPlan(RedactedPlan),
    Consented(SplitSetupConsentResponse),
    Revision(ConfigRevision),
    Failed(SetupFailure),
}

#[derive(Debug)]
pub enum SetupEvent {
    /// Includes request-specific failures, so a retired operation cannot affect a new form.
    Response { id: u64, reply: SetupReply },
    /// The caller observed the current connection closing, independently of any operation.
    Disconnected,
}
