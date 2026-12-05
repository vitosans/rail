//! Google's refusals, classified by HTTP status and the reasons in Google's error envelope
//! (`{"error":{"message","errors":[{"reason"}]}}`). Google's message is outside text and only
//! ever becomes `detail`. Gmail reads its reasons from `errors[]` only, as it always has; Google
//! Calendar also reads `details[]` (AIP-193's `ErrorInfo`), where Google may name a disabled API
//! or a missing scope.

use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;

use super::ProviderError;
use super::calendar::changed_or_gone;
use super::graph::errors::Refusal;
use super::http::Dialect;
use super::limits::MAX_ERROR_TEXT;

/// Google Calendar refused because the API is off in Rail's Google Cloud project.
pub const GCAL_DISABLED: &str = "the Google Calendar API is turned off in Rail's Google Cloud project (see \"Turning it on\" in docs/calendar.md)";
/// Google Calendar refused because the account's grant lacks the calendar scopes.
pub const GCAL_SCOPE: &str = "Google has not given Rail calendar access for this account; run rail calendar enable again with the calendar boxes ticked";

const RATE_LIMITED: [&str; 2] = ["rateLimitExceeded", "userRateLimitExceeded"];
const API_DISABLED: [&str; 2] = ["accessNotConfigured", "SERVICE_DISABLED"];
const SCOPE_MISSING: [&str; 2] = ["insufficientPermissions", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"];
/// Google Calendar refused a change from a guest of the event.
pub const GCAL_ORGANIZER_ONLY: &str = "Google Calendar lets only the organizer change this event.";
const NOT_ORGANIZER: [&str; 1] = ["forbiddenForNonOrganizer"];
const BATCH_CONFLICT: [&str; 1] = ["conflict"];
const DUPLICATE: [&str; 1] = ["duplicate"];

#[derive(Deserialize, Default)]
struct GoogleErrorBody {
    #[serde(default)]
    error: GoogleError,
}

#[derive(Deserialize, Default)]
struct GoogleError {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    errors: Vec<GoogleReason>,
    #[serde(default)]
    details: Vec<GoogleReason>,
}

#[derive(Deserialize)]
struct GoogleReason {
    #[serde(default)]
    reason: Option<String>,
}

/// What Google said: its message, cut to `MAX_ERROR_TEXT`, and the reasons `dialect` reads.
struct Said {
    message: Option<String>,
    reasons: Vec<String>,
}

impl Said {
    fn read(dialect: Dialect, body: &[u8]) -> Self {
        let parsed: GoogleErrorBody = serde_json::from_slice(body).unwrap_or_default();
        let details: &[GoogleReason] = match dialect {
            Dialect::GoogleCalendar => &parsed.error.details,
            Dialect::Google | Dialect::Graph | Dialect::GraphCalendar => &[],
        };
        let reasons = parsed
            .error
            .errors
            .iter()
            .chain(details)
            .filter_map(|e| e.reason.clone())
            .collect();
        let message = parsed
            .error
            .message
            .map(|m| m.chars().take(MAX_ERROR_TEXT).collect());
        Self { message, reasons }
    }

    fn names(&self, reasons: &[&str]) -> bool {
        self.reasons.iter().any(|r| reasons.contains(&r.as_str()))
    }
}

/// An answer with `status` (not a 2xx) and `body`, as Rail reads it in `dialect`.
pub(crate) fn google_refusal(
    dialect: Dialect,
    status: StatusCode,
    retry_after: Option<Duration>,
    body: &[u8],
) -> Refusal {
    let said = Said::read(dialect, body);
    let code = status.as_u16();
    let calendar = dialect == Dialect::GoogleCalendar;
    // A batch's 409 says nothing about the request's id or copy: it may pass when tried again.
    if calendar && code == 409 && said.names(&BATCH_CONFLICT) && !said.names(&DUPLICATE) {
        return Refusal::Failed(busy(dialect, code, retry_after, said.message));
    }
    if calendar && let Some(error) = changed_or_gone(code) {
        return Refusal::Failed(error);
    }
    let error = match code {
        401 => return Refusal::Unauthorized(said.message),
        404 => ProviderError::NotFound,
        429 | 500..=599 => busy(dialect, code, retry_after, said.message),
        408 if calendar => busy(dialect, code, retry_after, said.message),
        403 if said.names(&RATE_LIMITED) => busy(dialect, code, retry_after, said.message),
        403 => forbidden(dialect, &said).map_or_else(
            || refused(dialect, code, said.message.clone()),
            |words| ProviderError::Permanent {
                message: words.to_string(),
                detail: said.message.clone(),
            },
        ),
        _ => refused(dialect, code, said.message),
    };
    Refusal::Failed(error)
}

/// Rail's own words for a 403 whose reason the calendar knows.
fn forbidden(dialect: Dialect, said: &Said) -> Option<&'static str> {
    if dialect != Dialect::GoogleCalendar {
        return None;
    }
    if said.names(&API_DISABLED) {
        Some(GCAL_DISABLED)
    } else if said.names(&SCOPE_MISSING) {
        Some(GCAL_SCOPE)
    } else if said.names(&NOT_ORGANIZER) {
        Some(GCAL_ORGANIZER_ONLY)
    } else {
        None
    }
}

/// `dialect`'s service refusing a request with HTTP `code`, in Rail's words.
pub(crate) fn refused(dialect: Dialect, code: u16, detail: Option<String>) -> ProviderError {
    ProviderError::Permanent {
        message: refused_message(dialect, code),
        detail,
    }
}

/// Rail's words for a refusal with this HTTP status.
fn refused_message(dialect: Dialect, code: u16) -> String {
    format!("{} refused the request (HTTP {code})", dialect.name())
}

/// Whether `error` is Gmail's refusal with HTTP 400 (Bad Request).
pub(crate) fn is_bad_request(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Permanent { message, .. }
        if *message == refused_message(Dialect::Google, 400))
}

fn busy(
    dialect: Dialect,
    code: u16,
    retry_after: Option<Duration>,
    detail: Option<String>,
) -> ProviderError {
    ProviderError::Transient {
        message: format!("{} is busy or rate limiting (HTTP {code})", dialect.name()),
        detail,
        retry_after,
    }
}
