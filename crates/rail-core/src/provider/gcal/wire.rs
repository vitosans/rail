//! Google Calendar's JSON as Rail reads it. A field Google may leave out is optional.

use serde::Deserialize;

/// One page of a list (`calendarList.list`, `events.list`), and the token of the next.
#[derive(Deserialize)]
pub(super) struct Page<T> {
    #[serde(default = "Vec::new")]
    pub items: Vec<T>,
    #[serde(rename = "nextPageToken")]
    pub next_page_token: Option<String>,
    /// The calendar's zone, on a page of `events.list`.
    #[serde(rename = "timeZone")]
    pub time_zone: Option<String>,
}

/// One `calendarListEntry`.
#[derive(Deserialize)]
pub(super) struct CalendarEntry {
    pub id: Option<String>,
    pub summary: Option<String>,
    #[serde(rename = "summaryOverride")]
    pub summary_override: Option<String>,
    #[serde(rename = "backgroundColor")]
    pub background_color: Option<String>,
    #[serde(rename = "accessRole")]
    pub access_role: Option<String>,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub selected: bool,
    #[serde(rename = "timeZone")]
    pub time_zone: Option<String>,
    #[serde(rename = "conferenceProperties", default)]
    pub conference_properties: ConferenceProperties,
}

/// The conferences a calendar's events may have.
#[derive(Deserialize, Default)]
pub(super) struct ConferenceProperties {
    /// `hangoutsMeet` for Meet, and older or add-on kinds.
    #[serde(rename = "allowedConferenceSolutionTypes", default)]
    pub allowed_types: Vec<String>,
}

/// One `event`.
#[derive(Deserialize)]
pub(super) struct EventWire {
    pub id: Option<String>,
    #[serde(rename = "recurringEventId")]
    pub recurring_event_id: Option<String>,
    #[serde(rename = "iCalUID")]
    pub ical_uid: Option<String>,
    pub etag: Option<String>,
    pub status: Option<String>,
    /// `default`, `workingLocation`, `focusTime`, `outOfOffice`, …
    #[serde(rename = "eventType")]
    pub event_type: Option<String>,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    pub start: Option<EventDateTime>,
    pub end: Option<EventDateTime>,
    pub organizer: Option<Person>,
    #[serde(default)]
    pub attendees: Vec<Guest>,
    #[serde(rename = "hangoutLink")]
    pub hangout_link: Option<String>,
    #[serde(rename = "conferenceData")]
    pub conference: Option<Conference>,
}

/// One event of a lookup by iCalendar UID or of a series' instances: what tells the event an
/// invitation is for.
#[derive(Deserialize)]
pub(super) struct InvitedEvent {
    pub id: Option<String>,
    pub status: Option<String>,
    #[serde(rename = "recurringEventId")]
    pub recurring_event_id: Option<String>,
    /// RRULE and the like: set on a series' own event.
    #[serde(default)]
    pub recurrence: Vec<String>,
    /// The start an occurrence had in its series.
    #[serde(rename = "originalStartTime")]
    pub original_start: Option<EventDateTime>,
    /// Who organizes the event.
    pub organizer: Option<Person>,
}

/// An event's start or end: `date` for an all-day event, `dateTime` (RFC 3339) otherwise.
#[derive(Deserialize)]
pub(super) struct EventDateTime {
    pub date: Option<String>,
    #[serde(rename = "dateTime")]
    pub date_time: Option<String>,
    #[serde(rename = "timeZone")]
    pub time_zone: Option<String>,
}

/// An event's organizer.
#[derive(Deserialize)]
pub(super) struct Person {
    pub email: Option<String>,
    #[serde(rename = "displayName")]
    pub display_name: Option<String>,
    /// Whether this is the account's own entry.
    #[serde(rename = "self", default)]
    pub is_self: bool,
}

/// One of an event's attendees.
#[derive(Deserialize)]
pub(super) struct Guest {
    pub email: Option<String>,
    #[serde(rename = "displayName")]
    pub display_name: Option<String>,
    #[serde(rename = "self", default)]
    pub is_self: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub resource: bool,
    #[serde(rename = "responseStatus")]
    pub response_status: Option<String>,
}

/// An event's conference: Meet or a third-party add-on.
#[derive(Deserialize)]
pub(super) struct Conference {
    #[serde(rename = "entryPoints", default)]
    pub entry_points: Vec<EntryPoint>,
}

/// One way to join: `video`, `phone`, `sip` or `more`.
#[derive(Deserialize)]
pub(super) struct EntryPoint {
    #[serde(rename = "entryPointType")]
    pub kind: Option<String>,
    pub uri: Option<String>,
}
