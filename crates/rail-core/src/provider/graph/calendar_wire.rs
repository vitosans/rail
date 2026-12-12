//! Graph's calendar JSON as Rail reads it. A field Graph may leave out (or send as null) is
//! optional.

use serde::Deserialize;

use super::wire::{ItemBody, Recipient};

/// A `calendar`.
#[derive(Deserialize)]
pub(crate) struct CalendarWire {
    pub id: Option<String>,
    pub name: Option<String>,
    #[serde(rename = "hexColor")]
    pub hex_color: Option<String>,
    #[serde(rename = "isDefaultCalendar", default)]
    pub is_default: bool,
    #[serde(rename = "canEdit", default)]
    pub can_edit: bool,
    #[serde(rename = "canShare", default)]
    pub can_share: bool,
    /// `teamsForBusiness`, `skypeForBusiness`, `skypeForConsumer` or `unknown`.
    #[serde(rename = "allowedOnlineMeetingProviders", default)]
    pub meeting_providers: Vec<String>,
}

/// An `event` of a `calendarView`.
#[derive(Deserialize)]
pub(crate) struct EventWire {
    pub id: Option<String>,
    /// Sent beside the `$select` fields; not one of them.
    #[serde(rename = "@odata.etag")]
    pub etag: Option<String>,
    #[serde(rename = "seriesMasterId")]
    pub series_master_id: Option<String>,
    /// `singleInstance`, `occurrence`, `exception` or `seriesMaster`. Only an invitation's
    /// expanded event has it: a view does not select it.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    #[serde(rename = "iCalUId")]
    pub ical_uid: Option<String>,
    pub subject: Option<String>,
    pub location: Option<Location>,
    pub body: Option<ItemBody>,
    #[serde(rename = "isAllDay", default)]
    pub is_all_day: bool,
    pub start: Option<DateTimeZone>,
    pub end: Option<DateTimeZone>,
    /// The zone the event was made in: a Windows name, an IANA one, or a custom zone's.
    #[serde(rename = "originalStartTimeZone")]
    pub original_start_time_zone: Option<String>,
    #[serde(rename = "isCancelled", default)]
    pub is_cancelled: bool,
    #[serde(rename = "isOrganizer", default)]
    pub is_organizer: bool,
    #[serde(rename = "responseStatus")]
    pub response_status: Option<ResponseStatus>,
    pub organizer: Option<Recipient>,
    pub attendees: Option<Vec<AttendeeWire>>,
    #[serde(rename = "onlineMeeting")]
    pub online_meeting: Option<OnlineMeeting>,
}

/// One event's ends alone, as a re-read in the event's own zone answers.
#[derive(Deserialize)]
pub(crate) struct EventEnds {
    pub start: Option<DateTimeZone>,
    pub end: Option<DateTimeZone>,
}

/// Graph's `dateTimeTimeZone`: a civil date and time, and the zone it is in.
#[derive(Deserialize)]
pub(crate) struct DateTimeZone {
    #[serde(rename = "dateTime")]
    pub date_time: Option<String>,
    #[serde(rename = "timeZone")]
    pub time_zone: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Location {
    #[serde(rename = "displayName")]
    pub display_name: Option<String>,
}

/// An answer: `none`, `organizer`, `tentativelyAccepted`, `accepted`, `declined` or
/// `notResponded`.
#[derive(Deserialize)]
pub(crate) struct ResponseStatus {
    pub response: Option<String>,
}

/// One of an event's attendees.
#[derive(Deserialize)]
pub(crate) struct AttendeeWire {
    /// `required`, `optional` or `resource`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub status: Option<ResponseStatus>,
    #[serde(rename = "emailAddress")]
    pub email_address: Option<super::wire::EmailAddress>,
}

#[derive(Deserialize)]
pub(crate) struct OnlineMeeting {
    #[serde(rename = "joinUrl")]
    pub join_url: Option<String>,
}
