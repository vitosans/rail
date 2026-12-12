//! Microsoft Graph's refusals, classified by HTTP status first and the envelope's
//! `error.code` second: Graph documents its statuses, not its mail codes. Graph's code and
//! message are outside text and only ever become `detail`.

use std::time::Duration;

use serde::Deserialize;

use crate::provider::ProviderError;
use crate::provider::calendar::changed_or_gone;
use crate::provider::limits::MAX_ERROR_TEXT;

/// A 403 that names access or consent.
pub const CONSENT_MESSAGE: &str = "Microsoft 365 refused access: an administrator may need to grant consent (see \"Work or school accounts and admin consent\" in docs/accounts.md)";
/// A 403 on a particular message may concern the message or the account's permissions.
pub const MESSAGE_REFUSED: &str = "Microsoft 365 refused access to this message. It may no longer be available, or your account may lack permission for this request (see \"Microsoft 365\" in docs/troubleshooting.md)";
/// A mailbox Graph cannot serve.
pub const MAILBOX_MESSAGE: &str =
    "this mailbox cannot be reached through Microsoft Graph (on-premises, unlicensed or inactive)";

const MAILBOX_CODES: [&str; 2] = [
    "MailboxNotEnabledForRESTAPI",
    "MailboxNotHostedInExchangeOnline",
];
const ACCESS_DENIED_CODES: [&str; 2] = ["ErrorAccessDenied", "AccessDenied"];
const CONSENT_CODES: [&str; 2] = ["Authorization_RequestDenied", "ConsentRequired"];
const EXPIRED_CODES: [&str; 2] = ["syncStateNotFound", "resyncRequired"];
/// HTTP 408 Request Timeout, and 400 Bad Request.
const REQUEST_TIMEOUT: u16 = 408;
const BAD_REQUEST: u16 = 400;
/// Graph refused to move one occurrence onto or past the day of another.
pub const OCCURRENCE_CROSSING: &str = "Microsoft 365 cannot move one occurrence onto or past \
    the day of the occurrence before or after it.";
const CROSSING_BOUNDARY: &str = "ErrorOccurrenceCrossingBoundary";

/// How an answer that was not a 2xx reads.
pub(crate) enum Refusal {
    /// A 401: the client refreshes the token once, then the account needs a login.
    Unauthorized(Option<String>),
    Failed(ProviderError),
}

#[derive(Deserialize, Default)]
struct Envelope {
    #[serde(default)]
    error: GraphError,
}

#[derive(Deserialize, Default)]
struct GraphError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

fn capped(text: String) -> String {
    text.chars().take(MAX_ERROR_TEXT).collect()
}

/// Graph's code (to match on) and what it said (code and message, for the detail).
fn read(body: &[u8]) -> (Option<String>, Option<String>) {
    let error = serde_json::from_slice::<Envelope>(body)
        .unwrap_or_default()
        .error;
    let code = error.code.map(capped);
    let detail = match (&code, error.message.map(capped)) {
        (Some(code), Some(message)) => Some(format!("{code}: {message}")),
        (Some(code), None) => Some(code.clone()),
        (None, message) => message,
    };
    (code, detail)
}

fn named(code: Option<&str>, names: &[&str]) -> bool {
    code.is_some_and(|code| names.iter().any(|name| code.eq_ignore_ascii_case(name)))
}

/// Rail's words for a refusal with this HTTP status.
pub(crate) fn refused_message(status: u16) -> String {
    format!("Microsoft 365 refused the request (HTTP {status})")
}

/// An answer with `status` (not a 2xx) and `body`, as Rail reads it.
pub(crate) fn refusal(status: u16, retry_after: Option<Duration>, body: &[u8]) -> Refusal {
    let (code, detail) = read(body);
    let code = code.as_deref();
    let error = match status {
        _ if named(code, &MAILBOX_CODES) => ProviderError::Permanent {
            message: MAILBOX_MESSAGE.to_string(),
            detail,
        },
        401 => return Refusal::Unauthorized(detail),
        403 if named(code, &ACCESS_DENIED_CODES) || named(code, &CONSENT_CODES) => {
            ProviderError::Permanent {
                message: CONSENT_MESSAGE.to_string(),
                detail,
            }
        }
        // A sync-state code on a 404 is no gone message: it stays a refusal for `on_delta`.
        404 if named(code, &EXPIRED_CODES) => ProviderError::Permanent {
            message: refused_message(status),
            detail,
        },
        404 => ProviderError::NotFound,
        429 | 500..=599 => busy(status, retry_after, detail),
        _ => ProviderError::Permanent {
            message: refused_message(status),
            detail,
        },
    };
    Refusal::Failed(error)
}

/// Graph busy or out of reach: worth trying again later.
fn busy(status: u16, retry_after: Option<Duration>, detail: Option<String>) -> ProviderError {
    ProviderError::Transient {
        message: format!("Microsoft 365 is busy or unavailable (HTTP {status})"),
        detail,
        retry_after,
    }
}

/// `refusal` for Graph's calendar, which reads a changed or gone event as `changed_or_gone`
/// does, a request that timed out (408) as busy, and a move of one occurrence past its
/// neighbour in Rail's words; every other answer reads as Graph's.
pub(crate) fn calendar_refusal(status: u16, retry_after: Option<Duration>, body: &[u8]) -> Refusal {
    if status == REQUEST_TIMEOUT {
        return Refusal::Failed(busy(status, retry_after, read(body).1));
    }
    if status == BAD_REQUEST
        && let (code, detail) = read(body)
        && named(code.as_deref(), &[CROSSING_BOUNDARY])
    {
        let message = OCCURRENCE_CROSSING.to_string();
        return Refusal::Failed(ProviderError::Permanent { message, detail });
    }
    changed_or_gone(status).map_or_else(|| refusal(status, retry_after, body), Refusal::Failed)
}

/// An error of a delta request: there a 410, or one of Graph's sync-state codes, means Graph
/// forgot the delta's place, so the account resyncs. Elsewhere those stay the refusals they
/// are (#31): `refusal` keeps the code in the detail for this to read.
pub(crate) fn on_delta(error: ProviderError) -> ProviderError {
    let expired = is_refusal(&error, 410)
        || matches!(&error, ProviderError::Permanent { detail: Some(detail), .. }
            if named(detail.split(':').next(), &EXPIRED_CODES));
    if expired {
        ProviderError::CursorExpired
    } else {
        error
    }
}

/// Whether `error` is Rail's refusal with HTTP `status` (a 405 to `$value`: a reference
/// attachment).
pub(crate) fn is_refusal(error: &ProviderError, status: u16) -> bool {
    matches!(error, ProviderError::Permanent { message, .. } if *message == refused_message(status))
}

/// Interpret a refusal at a single-message endpoint. Only a classified access 403 carries
/// both Rail's consent wording and an access/consent code at the start of its detail.
pub(crate) fn for_one_message(mut error: ProviderError) -> ProviderError {
    if let ProviderError::Permanent {
        message,
        detail: Some(detail),
    } = &mut error
        && message == CONSENT_MESSAGE
        && named(detail.split(':').next(), &ACCESS_DENIED_CODES)
    {
        MESSAGE_REFUSED.clone_into(message);
    }
    error
}

/// A denial specific to a message request. It leaves the message's existence unknown.
pub(crate) fn is_message_refused(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Permanent { message, .. } if message == MESSAGE_REFUSED)
}
