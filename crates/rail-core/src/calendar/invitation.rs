//! A meeting invitation found in a message, as both providers report it and the store keeps
//! it. Every value is the sender's, or Microsoft 365's copy of the sender's: outside text,
//! checked, cleaned and cut here before it is kept.

use jiff::Timestamp;
use jiff::civil::Date;

use super::ics::MAX_SUMMARY_CHARS;
use crate::provider::gmail::mime::valid_address;

/// What an invitation asks of its guests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteMethod {
    /// Come to the event, or come to it as changed.
    Request,
    /// The event is called off.
    Cancel,
}

impl InviteMethod {
    /// Its name in the store.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Cancel => "cancel",
        }
    }
}

/// When the invited event takes place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteStart {
    /// From `start` to `end`, which is not before it.
    Instant { start: Timestamp, end: Timestamp },
    /// All day, from `start` to `end`, which is not before it.
    Date { start: Date, end: Date },
    /// A wall clock Rail cannot place in time, as text: `2025-10-08 09:00 Pacific Standard Time`,
    /// or the wall clock alone when the invitation names no zone.
    Text { text: String },
}

/// What an invitation in a message says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationFacts {
    pub method: InviteMethod,
    /// The event's iCalendar UID. Microsoft 365 gives none Rail keeps: its `iCalUId` differs
    /// from one occurrence to the next.
    pub ical_uid: Option<String>,
    pub sequence: i32,
    /// The occurrence the invitation is for, as written after its name: `:20251008T090000Z`,
    /// `;VALUE=DATE:20251008` or `;TZID=Europe/London:20251008T090000`.
    pub recurrence_id: Option<String>,
    /// The event repeats.
    pub recurring: bool,
    /// The organizer's address, lower case.
    pub organizer: Option<String>,
    /// The guests' addresses, lower case.
    pub attendees: Vec<String>,
    pub summary: Option<String>,
    pub starts: Option<InviteStart>,
    /// Microsoft 365: the event on the calendar that the request points to.
    pub event_remote: Option<String>,
    /// Microsoft 365: a newer request for the same event has arrived.
    pub outdated: bool,
}

impl InvitationFacts {
    /// An invitation that says only what it asks.
    #[must_use]
    pub fn new(method: InviteMethod) -> Self {
        Self {
            method,
            ical_uid: None,
            sequence: 0,
            recurrence_id: None,
            recurring: false,
            organizer: None,
            attendees: Vec::new(),
            summary: None,
            starts: None,
            event_remote: None,
            outdated: false,
        }
    }
}

/// `text` as one plain address, lower-cased; `None` for anything else.
pub(crate) fn invited_address(text: &str) -> Option<String> {
    valid_address(text).then(|| text.to_ascii_lowercase())
}

/// A summary as Rail keeps it: control characters removed, at most `MAX_SUMMARY_CHARS`
/// characters; `None` when nothing is left.
pub(crate) fn invitation_summary(text: &str) -> Option<String> {
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_SUMMARY_CHARS)
        .collect();
    (!kept.trim().is_empty()).then_some(kept)
}

/// A stored event's summary kept as an email's is (`invitation_summary`), so a front end
/// compares the two alike; a summary with nothing left reads as empty.
pub(crate) fn stored_summary(summary: &str) -> String {
    invitation_summary(summary).unwrap_or_default()
}
