//! Every provider failure, classified. `message` and `hint` are Rail's own text; `detail` is
//! text from outside Rail (Gmail's error message, a transport error stripped of its URL).

use std::time::Duration;

use crate::error::ErrorClass;
use crate::ops::{ErrorCode, OpError};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Network trouble, 5xx, 429, a rate-limit 403: retrying later can succeed.
    #[error("{message}")]
    Transient {
        message: String,
        detail: Option<String>,
        retry_after: Option<Duration>,
        hint: Option<&'static str>,
    },
    /// Any other refusal, or an answer Rail could not read.
    #[error("{message}")]
    Permanent {
        message: String,
        detail: Option<String>,
        hint: Option<&'static str>,
    },
    /// The message, or what was asked for, is gone (Gmail: HTTP 404).
    #[error("the mail provider no longer has it")]
    NotFound,
    /// The delta cursor is too old; the engine resyncs in full. An expected path.
    #[error("the sync cursor expired; a full resync is needed")]
    CursorExpired,
    /// A listing's page token was refused (Gmail: HTTP 400 to a request carrying one); the
    /// backfill lists the window again from the top. Defensive: Gmail answered a made-up
    /// token with a page in the live test.
    #[error("the mail provider refused the listing's page token")]
    PageTokenRejected,
    /// The refresh token was refused or the API keeps refusing the access token.
    #[error("the account needs a new login")]
    NeedsAuth { detail: Option<String> },
    /// The account's configuration cannot work with this server; `message` says what to
    /// change. Trying again changes nothing until `config.toml` does.
    #[error("{message}")]
    NeedsConfig { message: &'static str },
}

impl ProviderError {
    pub fn transient(message: &str) -> Self {
        Self::Transient {
            message: message.to_string(),
            detail: None,
            retry_after: None,
            hint: None,
        }
    }

    pub fn permanent(message: &str) -> Self {
        Self::Permanent {
            message: message.to_string(),
            detail: None,
            hint: None,
        }
    }

    pub fn needs_config(message: &'static str) -> Self {
        Self::NeedsConfig { message }
    }

    /// Attach Rail's own advice on what to change. A no-op for the variants that carry none.
    pub fn with_hint(mut self, advice: &'static str) -> Self {
        if let Self::Transient { hint, .. } | Self::Permanent { hint, .. } = &mut self {
            *hint = Some(advice);
        }
        self
    }

    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Transient { hint, .. } | Self::Permanent { hint, .. } => *hint,
            _ => None,
        }
    }

    /// Attach outside text. A no-op for the variants that carry none.
    pub fn with_detail(mut self, text: String) -> Self {
        match &mut self {
            Self::Transient { detail, .. }
            | Self::Permanent { detail, .. }
            | Self::NeedsAuth { detail } => *detail = Some(text),
            Self::NotFound
            | Self::CursorExpired
            | Self::PageTokenRejected
            | Self::NeedsConfig { .. } => {}
        }
        self
    }

    pub fn class(&self) -> ErrorClass {
        match self {
            Self::Transient { .. } => ErrorClass::Transient,
            _ => ErrorClass::Permanent,
        }
    }

    /// The stable code the status and `accounts.last_error_code` record.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Transient { .. } => "transient",
            Self::Permanent { .. } => "permanent",
            Self::NotFound => "not_found",
            Self::CursorExpired => "cursor_expired",
            Self::PageTokenRejected => "page_token_rejected",
            Self::NeedsAuth { .. } => "needs_auth",
            Self::NeedsConfig { .. } => crate::ops::NEEDS_CONFIG,
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Transient { detail, .. }
            | Self::Permanent { detail, .. }
            | Self::NeedsAuth { detail } => detail.as_deref(),
            Self::NotFound
            | Self::CursorExpired
            | Self::PageTokenRejected
            | Self::NeedsConfig { .. } => None,
        }
    }
}

impl From<ProviderError> for OpError {
    fn from(error: ProviderError) -> Self {
        let code = match &error {
            ProviderError::Transient { .. } => ErrorCode::Network,
            ProviderError::NotFound => ErrorCode::NotFound,
            ProviderError::NeedsAuth { .. } => ErrorCode::Auth,
            ProviderError::Permanent { .. }
            | ProviderError::NeedsConfig { .. }
            | ProviderError::CursorExpired
            | ProviderError::PageTokenRejected => ErrorCode::Provider,
        };
        let mut op = OpError::new(code, error.class(), error.to_string());
        if let Some(detail) = error.detail() {
            op = op.with_detail(detail);
        }
        if let Some(hint) = error.hint() {
            op = op.with_hint(hint);
        }
        if matches!(error, ProviderError::NeedsAuth { .. }) {
            op = op.with_hint(
                "log in again with `rail account login <name>` or the rail_account_login tool",
            );
        }
        op
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hint is Rail's own advice and reaches the operation error as its hint.
    #[test]
    fn a_hint_reaches_the_operation_error() {
        for error in [ProviderError::transient("x"), ProviderError::permanent("x")] {
            let hinted = error.with_hint("try y").with_detail("outside".into());
            assert_eq!(hinted.hint(), Some("try y"));
            let op: OpError = hinted.into();
            assert_eq!(op.hint.as_deref(), Some("try y"));
        }
        assert_eq!(ProviderError::NotFound.with_hint("y").hint(), None);
    }

    #[test]
    fn every_variant_is_classified_and_coded() {
        let cases = [
            (
                ProviderError::transient("x"),
                ErrorClass::Transient,
                "transient",
            ),
            (
                ProviderError::permanent("x"),
                ErrorClass::Permanent,
                "permanent",
            ),
            (ProviderError::NotFound, ErrorClass::Permanent, "not_found"),
            (
                ProviderError::CursorExpired,
                ErrorClass::Permanent,
                "cursor_expired",
            ),
            (
                ProviderError::PageTokenRejected,
                ErrorClass::Permanent,
                "page_token_rejected",
            ),
            (
                ProviderError::NeedsAuth { detail: None },
                ErrorClass::Permanent,
                "needs_auth",
            ),
            (
                ProviderError::needs_config("set x"),
                ErrorClass::Permanent,
                "needs_config",
            ),
        ];
        for (error, class, code) in cases {
            assert_eq!(error.class(), class, "{error:?}");
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn outside_text_only_ever_becomes_detail() {
        let error = ProviderError::permanent("Gmail refused the request (HTTP 400)")
            .with_detail("<script>evil</script>".to_string());
        let op = OpError::from(error);
        assert_eq!(op.message, "Gmail refused the request (HTTP 400)");
        assert_eq!(op.detail.unwrap().get(), "<script>evil</script>");
        let auth = OpError::from(ProviderError::NeedsAuth {
            detail: Some("Token has been expired or revoked.".into()),
        });
        assert_eq!(auth.code, ErrorCode::Auth);
        assert!(auth.hint.unwrap().contains("rail account login"));
    }
}
