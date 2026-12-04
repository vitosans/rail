//! A change the user makes to a calendar, as the calendar outbox queues it until the account's
//! calendar task sends it. The change is stored as its JSON, so its serde form is the outbox's
//! `payload` column.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::model::Answer;

/// A new Google event whose id Google says is taken, while a read of that id finds no event: an
/// earlier try may have made it, and a lagging read or lost access may hide it.
pub const TAKEN_UNSEEN: &str = "Google Calendar holds the id Rail chose but does not show the \
    event; look for it after the next sync.";

/// One queued change. Its JSON names the kind in a `kind` field, as the outbox's `kind` column
/// does.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CalendarChange {
    /// Answer an invitation.
    Respond {
        answer: Answer,
        /// The note sent with the answer, as the user wrote it.
        comment: Option<String>,
        /// Tell the organizer.
        notify: bool,
        /// The invitation in mail the answer replies to, when it was given from one. A payload
        /// stored without it reads as `None`, and `None` is not written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invitation: Option<InvitationReply>,
    },
}

impl fmt::Debug for CalendarChange {
    /// Every field as written but the user's note, which shows only as there being one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Respond {
                answer,
                comment,
                notify,
                invitation,
            } => f
                .debug_struct("Respond")
                .field("answer", answer)
                .field("has_comment", &comment.is_some())
                .field("notify", notify)
                .field("invitation", invitation)
                .finish(),
        }
    }
}

/// The invitation an answer from mail replies to, as it was when the answer was queued: what
/// a reply by mail needs, and the message's remote id, which tells a later reader whether the
/// message the row names is still the one answered. Every value but `reply_id` came from an
/// email or its provider.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvitationReply {
    pub message_remote: String,
    pub thread_remote: Option<String>,
    /// The invitation's Message-ID header.
    pub invitation_id: Option<String>,
    /// The event's iCalendar UID.
    pub uid: Option<String>,
    pub sequence: i32,
    /// The occurrence, as written after its name.
    pub recurrence_id: Option<String>,
    pub organizer: Option<String>,
    /// The account's own address as the invitation lists it.
    pub attendee: Option<String>,
    pub summary: Option<String>,
    /// Microsoft 365: the event the request points to.
    pub event_remote: Option<String>,
    /// The Message-ID a reply by mail goes out with, minted when the answer is queued.
    pub reply_id: String,
}

impl fmt::Debug for InvitationReply {
    /// Provider ids and the sequence; whether each value from the email is there, and the
    /// summary's length. No address, UID, Message-ID or summary.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InvitationReply")
            .field("message_remote", &self.message_remote)
            .field("thread_remote", &self.thread_remote)
            .field("event_remote", &self.event_remote)
            .field("sequence", &self.sequence)
            .field("has_invitation_id", &self.invitation_id.is_some())
            .field("has_uid", &self.uid.is_some())
            .field("has_recurrence_id", &self.recurrence_id.is_some())
            .field("has_organizer", &self.organizer.is_some())
            .field("has_attendee", &self.attendee.is_some())
            .field("summary_len", &self.summary.as_ref().map(String::len))
            .finish_non_exhaustive()
    }
}

/// What a change covers: the one occurrence acted on, or every occurrence of its series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeScope {
    One,
    Series,
}

impl ChangeScope {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Series => "series",
        }
    }

    /// The scope a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "one" => Some(Self::One),
            "series" => Some(Self::Series),
            _ => None,
        }
    }
}
