//! Microsoft Graph's request body for a new event. It is built from the queued draft, its zone
//! and its create key alone, with its fields in a fixed order and no value that depends on the
//! clock, so every try of one change sends the same bytes.

use jiff::Timestamp;
use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use super::windows_zones::windows_name;
use crate::calendar::event::{EventDraft, EventTimes, Guest};
use crate::calendar::event_rules::{event_zone, local_start_date};
use crate::calendar::model::Role;
use crate::calendar::provider_rules::{microsoft_zone_refusal, no_microsoft_zone};
use crate::ops::calendar::out_of_range;
use crate::provider::recurrence::graph_recurrence;

/// The single-value extended property that carries a new event's create key, by which a later
/// lookup finds the event. Its GUID was made for Rail and never changes: the lookup of a change
/// queued under an older build must still match.
pub(super) const MARKER_ID: &str =
    "String {684bdb6a-63eb-431c-900a-23e32a9991a7} Name RailCreateKey";
/// Graph's provider for a Teams meeting.
const TEAMS: &str = "teamsForBusiness";
/// The zone a timed one-off goes in: with UTC the instant is pinned, and Microsoft 365 resolves
/// no wall time.
const UTC: &str = "UTC";
/// A wall time as Graph's `dateTimeTimeZone` takes it.
const WALL_TIME: &str = "%Y-%m-%dT%H:%M:%S";

/// The body of a new event made from `draft`, whose times were entered in `zone`, keyed by the
/// create key `key`: Graph's `transactionId`, and the value of the marker property `MARKER_ID`.
/// A place, a description (as plain text) and guests are sent only when there are some. A
/// meeting is Teams, whatever kind the draft names.
///
/// # Errors
/// `microsoft_zone_refusal`'s words before anything is built, or a time or repeat Rail cannot
/// write, in Rail's words.
pub(super) fn create_body(draft: &EventDraft, zone: &str, key: &str) -> Result<Value, String> {
    if let Some(words) = microsoft_zone_refusal(&draft.times, draft.repeat.is_some(), zone) {
        return Err(words);
    }
    let mut body = Map::new();
    body.insert("subject".into(), json!(draft.title));
    if !draft.place.is_empty() {
        body.insert("location".into(), json!({"displayName": draft.place}));
    }
    if !draft.description.is_empty() {
        let text = json!({"contentType": "text", "content": draft.description});
        body.insert("body".into(), text);
    }
    insert_times(&mut body, draft, zone)?;
    if !draft.guests.is_empty() {
        body.insert("attendees".into(), attendees(&draft.guests));
    }
    if draft.meeting.is_some() {
        body.insert("isOnlineMeeting".into(), json!(true));
        body.insert("onlineMeetingProvider".into(), json!(TEAMS));
    }
    body.insert("transactionId".into(), json!(key));
    let marker = json!([{"id": MARKER_ID, "value": key}]);
    body.insert("singleValueExtendedProperties".into(), marker);
    Ok(Value::Object(body))
}

/// The event's times and repeat: a timed one-off's instants as UTC wall times; a timed series'
/// as wall times in `zone`, named by its Windows name; an all-day event's as midnight of its
/// first day and of the day after its last, in the Windows name, with `isAllDay`. A series also
/// gets its `recurrence`, from Start's local date in `zone`.
fn insert_times(
    body: &mut Map<String, Value>,
    draft: &EventDraft,
    zone: &str,
) -> Result<(), String> {
    let windows = || windows_name(zone).ok_or_else(|| no_microsoft_zone(zone));
    let (start, end) = match (&draft.times, &draft.repeat) {
        (EventTimes::Timed { starts_at, ends_at }, None) => {
            let utc = TimeZone::UTC;
            (wall(*starts_at, &utc, UTC)?, wall(*ends_at, &utc, UTC)?)
        }
        (EventTimes::Timed { starts_at, ends_at }, Some(_)) => {
            let (tz, windows) = (event_zone(zone)?, windows()?);
            (
                wall(*starts_at, &tz, windows)?,
                wall(*ends_at, &tz, windows)?,
            )
        }
        (
            EventTimes::AllDay {
                start_date,
                end_date,
            },
            _,
        ) => {
            body.insert("isAllDay".into(), json!(true));
            let windows = windows()?;
            (midnight(start_date, windows), midnight(end_date, windows))
        }
    };
    body.insert("start".into(), start);
    body.insert("end".into(), end);
    if let Some(repeat) = &draft.repeat {
        let first = local_start_date(&draft.times, &event_zone(zone)?)?;
        let recurrence = graph_recurrence(repeat, first, windows()?)?;
        body.insert("recurrence".into(), recurrence);
    }
    Ok(())
}

/// The instant `second` as its wall time in `tz`, named `name`.
fn wall(second: i64, tz: &TimeZone, name: &str) -> Result<Value, String> {
    let instant = Timestamp::from_second(second).map_err(|_| out_of_range().message)?;
    let local =
        strtime::format(WALL_TIME, tz.to_datetime(instant)).map_err(|_| out_of_range().message)?;
    Ok(json!({"dateTime": local, "timeZone": name}))
}

/// The start of the day `date` (`YYYY-MM-DD`) in the Windows zone `windows`.
fn midnight(date: &str, windows: &str) -> Value {
    json!({"dateTime": format!("{date}T00:00:00"), "timeZone": windows})
}

/// The guests in the draft's order: each address, its name when it has one, and its type. Rail
/// adds no rooms, so a guest that is not optional is required.
fn attendees(guests: &[Guest]) -> Value {
    let entry = |guest: &Guest| {
        let mut address = json!({"address": guest.address});
        if let Some(name) = guest.name.as_deref().filter(|name| !name.trim().is_empty()) {
            address["name"] = json!(name);
        }
        let kind = match guest.role {
            Role::Optional => "optional",
            Role::Required | Role::Resource => "required",
        };
        json!({"emailAddress": address, "type": kind})
    };
    Value::Array(guests.iter().map(entry).collect())
}
