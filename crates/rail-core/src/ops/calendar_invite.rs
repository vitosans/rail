//! Invitations in mail, as the daemon reports them: what an invitation's answer is now, the
//! hints a front end prints before an answer, and `calendar.invitations`, the read that names
//! an invitation to a front end other than the reader. Every text in them came from an email.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Untrusted, WriteMark, cut_line};
use crate::calendar::invitation::InviteStart;
use crate::calendar::model::{Answer, EventTime};

/// At most this many invitations in one `calendar.invitations` reply.
pub const MAX_INVITATIONS: usize = 100;

/// How an answer recorded on an invitation was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnsweredBy {
    /// Through the account's calendar.
    Calendar,
    /// By a reply in mail.
    Mail,
}

impl AnsweredBy {
    /// Its name in the store.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Calendar => "calendar",
            Self::Mail => "mail",
        }
    }

    /// The way a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "calendar" => Some(Self::Calendar),
            "mail" => Some(Self::Mail),
            _ => None,
        }
    }
}

/// What an invitation's answer is now, as far as Rail knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InvitationAnswer {
    /// Rail holds no answer and no stored event that waits for one: the user may have answered
    /// elsewhere.
    NotRecorded,
    /// The stored event the invitation is for waits for an answer.
    NeedsReply,
    /// The newest answer queued from this message, whatever its state; a failed one is marked
    /// as failed.
    Outbox { answer: Answer, write: WriteMark },
    /// The answer recorded on the invitation, or the one its stored event holds.
    Answered { answer: Answer, by: AnsweredBy },
}

/// Why an answer to an invitation with no stored event may not reach its organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InvitationWarning {
    /// Google: the invitation does not list the account's address as a guest.
    NotListed,
    /// Microsoft 365: no stored event is the one the request points to.
    NoEvent,
}

/// `calendar.invitations`: the meeting invitations in the mail Rail holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarInvitationsRequest {
    /// One account's invitations (its name or address, matched without regard to case); every
    /// account's with the calendar on when absent.
    #[serde(default)]
    pub account: Option<String>,
    /// Only the invitation in this message, whatever its age or start: an empty list when it
    /// carries no request.
    #[serde(default)]
    pub message: Option<i64>,
}

/// Requests received in the last 31 days, or for an event still to come, newest first; a named
/// message's request whatever its age.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarInvitationsResponse {
    pub invitations: Vec<InvitationSummary>,
    /// More invitations than `MAX_INVITATIONS`, or than the reply holds, were left out.
    pub truncated: bool,
    /// At least one account the request covers has its calendar on, so an empty list means
    /// no invitations rather than no calendar.
    #[serde(default)]
    pub calendar_on: bool,
}

/// When an invited event takes place.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InvitationStart {
    /// From `starts_at` to `ends_at`, Unix seconds.
    Timed { starts_at: i64, ends_at: i64 },
    /// The days from `start_date` (`YYYY-MM-DD`) to `end_date`, as the invitation wrote them.
    AllDay {
        start_date: String,
        end_date: String,
    },
    /// A wall clock Rail cannot place in time, as the invitation wrote it.
    Text { text: Untrusted<String> },
}

/// One invitation in mail.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationSummary {
    /// The message's store id, which `RespondTarget::Invitation` names.
    pub message: i64,
    /// The account's name in `config.toml`.
    pub account: String,
    /// The invitation's summary, else the message's subject.
    pub summary: Untrusted<String>,
    pub organizer: Option<Untrusted<String>>,
    pub starts: Option<InvitationStart>,
    pub recurring: bool,
    /// A newer invitation for the same event replaces it: on Gmail, one whose organizer the
    /// receiving server vouched for, or any when it did not vouch for this one's.
    pub outdated: bool,
    /// The stored event the invitation is for, when Rail holds it: an `EventSummary` id.
    pub event: Option<i64>,
    pub answer: InvitationAnswer,
    /// The address an answer goes to by mail, when it would go so.
    pub email_to: Option<Untrusted<String>>,
    pub warning: Option<InvitationWarning>,
    /// The stored event's own summary, as a read shows it, when Rail holds the event: what
    /// an answer goes to, which a forged email may not describe truly.
    #[serde(default)]
    pub event_summary: Option<Untrusted<String>>,
    /// The stored event's own time, as a read shows it, when Rail holds the event.
    #[serde(default)]
    pub event_starts: Option<InvitationStart>,
    /// Gmail: the invitation names an organizer whose domain the receiving server did not
    /// vouch for, so anyone may have written it. Always false for Microsoft 365, which links
    /// the message to its event itself, and when no organizer is named.
    #[serde(default)]
    pub organizer_unverified: bool,
}

impl fmt::Debug for InvitationStart {
    /// The times; the text's length only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timed { starts_at, ends_at } => f
                .debug_struct("Timed")
                .field("starts_at", starts_at)
                .field("ends_at", ends_at)
                .finish(),
            Self::AllDay {
                start_date,
                end_date,
            } => f
                .debug_struct("AllDay")
                .field("start_date", start_date)
                .field("end_date", end_date)
                .finish(),
            Self::Text { text } => f
                .debug_struct("Text")
                .field("text_len", &text.get().len())
                .finish(),
        }
    }
}

impl fmt::Debug for InvitationSummary {
    /// Ids, flags and states; the summary's length, and whether there is an organizer, an
    /// address to answer by mail, or a stored event's summary and time.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InvitationSummary")
            .field("message", &self.message)
            .field("account", &self.account)
            .field("summary_len", &self.summary.get().len())
            .field("has_organizer", &self.organizer.is_some())
            .field("starts", &self.starts)
            .field("recurring", &self.recurring)
            .field("outdated", &self.outdated)
            .field("event", &self.event)
            .field("answer", &self.answer)
            .field("has_email_to", &self.email_to.is_some())
            .field("warning", &self.warning)
            .field("has_event_summary", &self.event_summary.is_some())
            .field("has_event_starts", &self.event_starts.is_some())
            .field("organizer_unverified", &self.organizer_unverified)
            .finish()
    }
}

/// An email's text cut to one line and marked as outside text.
pub(crate) fn untrusted_line(text: String) -> Untrusted<String> {
    Untrusted::new(cut_line(text))
}

/// An invitation's start as the store keeps it, written for a front end.
pub(crate) fn invitation_start(start: InviteStart) -> InvitationStart {
    match start {
        InviteStart::Instant { start, end } => InvitationStart::Timed {
            starts_at: start.as_second(),
            ends_at: end.as_second(),
        },
        InviteStart::Date { start, end } => InvitationStart::AllDay {
            start_date: start.to_string(),
            end_date: end.to_string(),
        },
        InviteStart::Text { text } => InvitationStart::Text {
            text: untrusted_line(text),
        },
    }
}

/// A stored event's time as an invitation's start is written.
pub(crate) fn stored_start(time: &EventTime) -> InvitationStart {
    match time {
        EventTime::Timed { start, end, .. } => InvitationStart::Timed {
            starts_at: start.as_second(),
            ends_at: end.as_second(),
        },
        EventTime::AllDay { start, end } => InvitationStart::AllDay {
            start_date: start.to_string(),
            end_date: end.to_string(),
        },
    }
}
