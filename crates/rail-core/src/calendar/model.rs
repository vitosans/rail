//! The calendar types a provider returns and the store keeps. A timed event is two instants,
//! which each view converts with its own clock's zone; an all-day event is two dates, the end
//! exclusive, which are never converted, so it stays on its day in any zone. Every string is
//! the provider's: outside text.

use jiff::Timestamp;
use jiff::civil::Date;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// When an event happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTime {
    /// From `start` to `end`, which is not before it. `zone` is the event's own IANA zone, when
    /// the provider gives one that jiff knows.
    Timed {
        start: Timestamp,
        end: Timestamp,
        zone: Option<String>,
    },
    /// The days from `start` up to `end`, which is exclusive: a one-day event ends the next day.
    AllDay { start: Date, end: Date },
}

/// The time span one read of a calendar covers: events that overlap `[from, to)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarWindow {
    pub from: Timestamp,
    pub to: Timestamp,
}

/// An answer to an invitation: the user's own (`events.my_response`) or an attendee's. On the
/// wire, as in the store, it is its `as_str` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// Nothing to answer, or the provider says nothing.
    None,
    /// The organizer's own entry.
    Organizer,
    /// Not answered yet (Google `needsAction`, Graph `notResponded`).
    NeedsAction,
    Accepted,
    /// Google `tentative`, Graph `tentativelyAccepted`.
    Tentative,
    Declined,
}

impl Response {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Organizer => "organizer",
            Self::NeedsAction => "needs_action",
            Self::Accepted => "accepted",
            Self::Tentative => "tentative",
            Self::Declined => "declined",
        }
    }

    /// The answer a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "none" => Self::None,
            "organizer" => Self::Organizer,
            "needs_action" => Self::NeedsAction,
            "accepted" => Self::Accepted,
            "tentative" => Self::Tentative,
            "declined" => Self::Declined,
            _ => return None,
        })
    }
}

/// The user's answer to an invitation: the three a provider accepts. On the wire, as in a
/// queued change, it is its `as_str` name, which is also its `Response`'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Accepted,
    Tentative,
    Declined,
}

impl Answer {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        Response::from(self).as_str()
    }
}

impl From<Answer> for Response {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Accepted => Self::Accepted,
            Answer::Tentative => Self::Tentative,
            Answer::Declined => Self::Declined,
        }
    }
}

/// Whether an event takes place. On the wire, as in the store, it is its `as_str` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventStatus {
    Confirmed,
    Tentative,
    Cancelled,
}

impl EventStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Tentative => "tentative",
            Self::Cancelled => "cancelled",
        }
    }

    /// The status a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "confirmed" => Self::Confirmed,
            "tentative" => Self::Tentative,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

/// How an attendee is invited. On the wire, as in the store, it is its `as_str` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Required,
    Optional,
    /// A room or a piece of equipment.
    Resource,
}

impl Role {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::Resource => "resource",
        }
    }

    /// The role a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "required" => Self::Required,
            "optional" => Self::Optional,
            "resource" => Self::Resource,
            _ => return None,
        })
    }
}

/// One guest of an event. An event names an address once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attendee {
    pub address: String,
    pub name: Option<String>,
    pub role: Role,
    pub response: Response,
}

/// One of an account's calendars, as its provider lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCalendar {
    /// Google's calendarList id, or Graph's calendar id.
    pub remote_id: String,
    pub name: String,
    /// `#rrggbb`, when the provider gives one.
    pub color: Option<String>,
    pub is_primary: bool,
    pub can_write: bool,
    /// Whether the provider lets the calendar make a meeting link (Meet, or Teams).
    pub can_meet: bool,
    /// Shown in the provider's own interface.
    pub selected: bool,
    /// The calendar's IANA zone, when the provider gives one.
    pub time_zone: Option<String>,
}

/// One occurrence of an event, as its provider returns it. A recurring event is one value per
/// occurrence, each with its own `remote_id`, sharing `series_remote`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEvent {
    /// The occurrence's id: Google's instance id, or Graph's id.
    pub remote_id: String,
    /// Google's `recurringEventId`, or Graph's `seriesMasterId`.
    pub series_remote: Option<String>,
    /// Links an invitation mail to its event.
    pub ical_uid: Option<String>,
    /// Kept for conflict checks on writes.
    pub etag: Option<String>,
    pub summary: String,
    pub location: Option<String>,
    /// Plain text.
    pub body: Option<String>,
    pub time: EventTime,
    pub status: EventStatus,
    pub my_response: Response,
    pub organizer_name: Option<String>,
    pub organizer_address: Option<String>,
    /// The Meet or Teams link.
    pub join_url: Option<String>,
    pub attendees: Vec<Attendee>,
}
