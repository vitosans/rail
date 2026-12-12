//! A new event and a change to a stored one, as a front end sends them and the outbox keeps
//! them. Text fields are a `String` in which empty means absent. Text that came from the
//! provider is `Untrusted`. A type that holds text derives no `Debug`; its own prints lengths,
//! counts, kinds, times and the repeat, never a title, place, description, name or address.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::model::{EventTime, Role};
use crate::ops::{EventWhen, Untrusted};

/// A new event, as `calendar.create` sends it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventDraft {
    pub title: String,
    /// Where the event takes place; empty for nowhere.
    pub place: String,
    pub times: EventTimes,
    /// Plain text; empty for none.
    pub description: String,
    pub guests: Vec<Guest>,
    /// A meeting link to add.
    pub meeting: Option<MeetingKind>,
    pub repeat: Option<Repeat>,
}

/// When an event happens: two instants, or two dates for an all-day event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventTimes {
    /// From `starts_at` to `ends_at`, Unix seconds.
    Timed { starts_at: i64, ends_at: i64 },
    /// The days from `start_date` up to `end_date` (`YYYY-MM-DD`), which is not one of them.
    AllDay {
        start_date: String,
        end_date: String,
    },
}

/// One guest of a new event, or one added to a stored event.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Guest {
    pub address: String,
    pub name: Option<String>,
    /// `Required` or `Optional`; Rail adds no rooms.
    pub role: Role,
}

/// The kind of meeting link to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeetingKind {
    Meet,
    Teams,
}

/// How a new event repeats, counted from its Start's local date in the request's zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Repeat {
    pub every: RepeatEvery,
    pub end: RepeatEnd,
}

/// How often a repeating event comes back. Weekly and every two weeks fall on Start's weekday,
/// monthly on its day of the month, yearly on its day of the year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RepeatEvery {
    Daily,
    /// Monday to Friday.
    Weekdays,
    Weekly,
    EveryTwoWeeks,
    Monthly,
    Yearly,
}

/// When a repeating event stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RepeatEnd {
    // Read through `no_fields`: serde reads a tagged unit variant without checking for stray
    // keys. A plain comment, so the schema keeps no description here.
    #[serde(deserialize_with = "no_fields")]
    Never,
    /// After the occurrence on `date` (`YYYY-MM-DD`), which is the last.
    Until { date: String },
    /// After `count` occurrences.
    Times { count: u16 },
}

/// The fields of a variant that has none: any key but the tag is refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoFields {}

pub(crate) fn no_fields<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    NoFields::deserialize(deserializer).map(|NoFields {}| ())
}

/// What a change to a stored event changes. Each field the user left alone is absent or empty.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventChanges {
    #[serde(default)]
    pub title: Option<TextChange>,
    #[serde(default)]
    pub place: Option<TextChange>,
    #[serde(default)]
    pub times: Option<TimesChange>,
    #[serde(default)]
    pub description: Option<TextChange>,
    #[serde(default)]
    pub added: Vec<Guest>,
    /// The addresses of the guests to remove, as the event showed them.
    #[serde(default)]
    pub removed: Vec<Untrusted<String>>,
    #[serde(default)]
    pub role_changed: Vec<RoleChange>,
    /// A meeting link to add.
    #[serde(default)]
    pub meeting: Option<MeetingKind>,
}

/// A changed text field: the value the event showed when the change was made, and the new one.
/// Empty means absent in both.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextChange {
    pub before: Untrusted<String>,
    pub after: String,
}

/// Changed times: the ones the event showed when the change was made, and the new ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimesChange {
    pub before: EventTimes,
    pub after: EventTimes,
}

/// A guest of the event, by the address the event showed, moved to another role.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoleChange {
    pub address: Untrusted<String>,
    pub role: Role,
}

impl EventChanges {
    /// True when the change changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.place.is_none()
            && self.times.is_none()
            && self.description.is_none()
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.role_changed.is_empty()
            && self.meeting.is_none()
    }
}

impl From<&EventWhen> for EventTimes {
    /// The same times without the event's zone.
    fn from(when: &EventWhen) -> Self {
        match when {
            EventWhen::Timed {
                starts_at, ends_at, ..
            } => Self::Timed {
                starts_at: *starts_at,
                ends_at: *ends_at,
            },
            EventWhen::AllDay {
                start_date,
                end_date,
            } => Self::AllDay {
                start_date: start_date.clone(),
                end_date: end_date.clone(),
            },
        }
    }
}

impl From<&EventTime> for EventTimes {
    /// A timed event's instants in whole seconds, an all-day event's dates written
    /// `YYYY-MM-DD`; the zone is left out.
    fn from(time: &EventTime) -> Self {
        match time {
            EventTime::Timed { start, end, .. } => Self::Timed {
                starts_at: start.as_second(),
                ends_at: end.as_second(),
            },
            EventTime::AllDay { start, end } => Self::AllDay {
                start_date: start.to_string(),
                end_date: end.to_string(),
            },
        }
    }
}

impl fmt::Debug for EventDraft {
    /// Lengths, the times, the guests' lengths and roles, the meeting and the repeat.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventDraft")
            .field("title_len", &self.title.len())
            .field("place_len", &self.place.len())
            .field("times", &self.times)
            .field("description_len", &self.description.len())
            .field("guests", &self.guests)
            .field("meeting", &self.meeting)
            .field("repeat", &self.repeat)
            .finish()
    }
}

impl fmt::Debug for Guest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guest")
            .field("address_len", &self.address.len())
            .field("name_len", &self.name.as_ref().map(String::len))
            .field("role", &self.role)
            .finish()
    }
}

impl fmt::Debug for EventChanges {
    /// The changed fields' lengths, the times, the guests' lengths and roles, how many guests
    /// go, and the meeting.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventChanges")
            .field("title", &self.title)
            .field("place", &self.place)
            .field("times", &self.times)
            .field("description", &self.description)
            .field("added", &self.added)
            .field("removed_count", &self.removed.len())
            .field("role_changed", &self.role_changed)
            .field("meeting", &self.meeting)
            .finish()
    }
}

impl fmt::Debug for TextChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextChange")
            .field("before_len", &self.before.get().len())
            .field("after_len", &self.after.len())
            .finish()
    }
}

impl fmt::Debug for RoleChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoleChange")
            .field("address_len", &self.address.get().len())
            .field("role", &self.role)
            .finish()
    }
}
