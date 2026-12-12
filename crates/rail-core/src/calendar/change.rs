//! A change the user makes to a calendar, as the calendar outbox queues it until the account's
//! calendar task sends it. The change is stored as its JSON, so its serde form is the outbox's
//! `payload` column.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::event::{EventChanges, EventDraft, no_fields};
use super::model::Answer;

/// A new Google event whose id Google says is taken, while a read of that id finds no event: an
/// earlier try may have made it, and a lagging read or lost access may hide it.
pub const TAKEN_UNSEEN: &str = "Google Calendar holds the id Rail chose but does not show the \
    event; look for it after the next sync.";

/// A new event an earlier try made that Google Calendar shows as deleted or moved since: a
/// retry looks again and sends nothing.
pub const CREATE_GONE: &str =
    "An earlier try added this event, and it was deleted or moved in Google Calendar since.";

/// A new Microsoft 365 event a try of which went unanswered, which the lookup did not find: it
/// is sent again only when the user retries it.
pub const NOT_RESENT: &str = "Rail does not send a new Microsoft 365 event again on its own once \
    a try went unanswered";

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
    /// Add a new event, its times read in `zone` (an IANA name).
    Create {
        draft: EventDraft,
        zone: String,
        /// The event file as the user saved it, so a change that failed can be opened again.
        text: String,
    },
    /// Change a stored event: the fields the user changed, each with the value the event
    /// showed. `base_etag` is the version they started from; none for a whole series.
    Update {
        base_etag: Option<String>,
        changes: EventChanges,
        zone: String,
    },
    /// Delete a stored event, or its whole series. Read through `no_fields`, which refuses a
    /// stray key as the other kinds do.
    #[serde(deserialize_with = "no_fields")]
    Delete,
}

impl fmt::Debug for CalendarChange {
    /// The kind, then what each field is without its text: an answer as written but its note,
    /// which shows only as there being one; a draft's and a change's lengths, times and counts
    /// through their own `Debug`; the saved file's length.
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
            Self::Create { draft, zone, text } => f
                .debug_struct("Create")
                .field("draft", draft)
                .field("zone", zone)
                .field("text_len", &text.len())
                .finish(),
            Self::Update {
                base_etag,
                changes,
                zone,
            } => f
                .debug_struct("Update")
                .field("base_etag", base_etag)
                .field("changes", changes)
                .field("zone", zone)
                .finish(),
            Self::Delete => f.write_str("Delete"),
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
