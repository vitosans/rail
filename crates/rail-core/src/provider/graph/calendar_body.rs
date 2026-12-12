//! Microsoft Graph's request bodies for a new event and for a change to one. A new event's body
//! is built from the queued draft, its zone and its create key alone, with its fields in a fixed
//! order and no value that depends on the clock, so every try of one create sends the same bytes.

use jiff::Timestamp;
use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use super::windows_zones::windows_name;
use crate::calendar::event::{EventChanges, EventDraft, EventTimes, Guest, TimesChange};
use crate::calendar::event_rules::{event_zone, local_start_date};
use crate::calendar::model::Role;
use crate::calendar::provider_rules::{microsoft_zone_refusal, no_microsoft_zone};
use crate::ops::Untrusted;
use crate::ops::calendar::out_of_range;
use crate::provider::recurrence::graph_recurrence;

#[cfg(test)]
#[path = "calendar_update_body_tests.rs"]
pub(super) mod update_body_tests;

/// The single-value extended property that carries a new event's create key, by which a later
/// lookup finds the event. Its GUID was made for Rail and never changes: the lookup of a change
/// queued under an older build must still match.
pub(super) const MARKER_ID: &str =
    "String {684bdb6a-63eb-431c-900a-23e32a9991a7} Name RailCreateKey";
/// Graph's provider for a Teams meeting.
pub(super) const TEAMS: &str = "teamsForBusiness";
/// The zone a timed one-off goes in: with UTC the instant is pinned, and Microsoft 365 resolves
/// no wall time.
const UTC: &str = "UTC";
/// A wall time as Graph's `dateTimeTimeZone` takes it.
const WALL_TIME: &str = "%Y-%m-%dT%H:%M:%S";
/// The type of a room's or other resource's guest entry.
const ROOM: &str = "resource";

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

/// The body of a change to an event: only the fields `changes` holds, as Graph takes them. A
/// cleared place or description is empty text. Times go as `changed_times` writes them. The
/// guest list goes whole, as `merged_guests` builds it from the event's own copy `raw`. A meeting
/// is Teams.
///
/// # Errors
/// All-day times in a zone with no Windows name, or a time Rail cannot write, in Rail's words.
pub(super) fn update_body(
    changes: &EventChanges,
    zone: &str,
    raw: &Value,
) -> Result<Value, String> {
    let mut body = Map::new();
    if let Some(title) = &changes.title {
        body.insert("subject".into(), json!(title.after));
    }
    if let Some(place) = &changes.place {
        body.insert("location".into(), json!({"displayName": place.after}));
    }
    if let Some(description) = &changes.description {
        let text = json!({"contentType": "text", "content": description.after});
        body.insert("body".into(), text);
    }
    if let Some(change) = &changes.times {
        changed_times(&mut body, change, zone)?;
    }
    let same_guests = changes.added.is_empty() && changes.removed.is_empty();
    if !(same_guests && changes.role_changed.is_empty()) {
        body.insert("attendees".into(), merged_guests(raw, changes));
    }
    if changes.meeting.is_some() {
        body.insert("isOnlineMeeting".into(), json!(true));
        body.insert("onlineMeetingProvider".into(), json!(TEAMS));
    }
    Ok(Value::Object(body))
}

/// The fields that add a Teams meeting, alone.
pub(super) fn meeting_body() -> Value {
    json!({"isOnlineMeeting": true, "onlineMeetingProvider": TEAMS})
}

/// `change`'s new times in `body`: a timed event's instants as UTC wall times, which pin them,
/// whatever `zone` is; an all-day event's dates as midnight of the first day and of the day
/// after the last, in `zone`'s Windows name. `isAllDay` goes only with a switch between the two.
fn changed_times(
    body: &mut Map<String, Value>,
    change: &TimesChange,
    zone: &str,
) -> Result<(), String> {
    let all_day = matches!(change.after, EventTimes::AllDay { .. });
    if all_day != matches!(change.before, EventTimes::AllDay { .. }) {
        body.insert("isAllDay".into(), json!(all_day));
    }
    let (start, end) = match &change.after {
        EventTimes::Timed { starts_at, ends_at } => {
            let utc = TimeZone::UTC;
            (wall(*starts_at, &utc, UTC)?, wall(*ends_at, &utc, UTC)?)
        }
        EventTimes::AllDay {
            start_date,
            end_date,
        } => {
            let windows = windows_name(zone).ok_or_else(|| no_microsoft_zone(zone))?;
            (midnight(start_date, windows), midnight(end_date, windows))
        }
    };
    body.insert("start".into(), start);
    body.insert("end".into(), end);
    Ok(())
}

/// The event's guest list from `raw`, each entry sent as its address, its name when it has one
/// and its type (its answer left out), with `changes`' guest changes made: a removed address
/// dropped, a role change made, an added guest appended unless the list has the address (then
/// only its type is set). A room's entry (type `resource`) is never changed or dropped.
/// Addresses compare in ASCII lower case.
fn merged_guests(raw: &Value, changes: &EventChanges) -> Value {
    let listed = raw.get("attendees").and_then(Value::as_array);
    let removed = |guest: &Value| {
        let gone = |address: &Untrusted<String>| same_address(guest, address.get());
        !is_room(guest) && changes.removed.iter().any(gone)
    };
    let kept = listed.into_iter().flatten().filter(|guest| !removed(guest));
    let mut guests: Vec<Value> = kept.map(sent_form).collect();
    for change in &changes.role_changed {
        set_type(&mut guests, change.address.get(), change.role);
    }
    for guest in &changes.added {
        if !set_type(&mut guests, &guest.address, guest.role) {
            guests.push(attendee(guest));
        }
    }
    Value::Array(guests)
}

/// An entry of the event's guest list as Rail sends it back: its address and name as received,
/// and its type.
fn sent_form(guest: &Value) -> Value {
    let mut address = Map::new();
    for field in ["address", "name"] {
        if let Some(text) = guest["emailAddress"]
            .get(field)
            .filter(|text| text.is_string())
        {
            address.insert(field.into(), text.clone());
        }
    }
    let mut sent = json!({"emailAddress": address});
    if let Some(kind) = guest.get("type").filter(|kind| kind.is_string()) {
        sent["type"] = kind.clone();
    }
    sent
}

/// Set the type of the entry for `address` from `role`, unless it is a room's; whether `guests`
/// has an entry for `address` at all.
fn set_type(guests: &mut [Value], address: &str, role: Role) -> bool {
    let Some(entry) = guests.iter_mut().find(|guest| same_address(guest, address)) else {
        return false;
    };
    if !is_room(entry) {
        entry["type"] = json!(type_of(role));
    }
    true
}

/// Whether the guest entry `guest` is for `address`, ASCII case ignored.
fn same_address(guest: &Value, address: &str) -> bool {
    let listed = guest["emailAddress"]["address"].as_str();
    listed.is_some_and(|listed| listed.eq_ignore_ascii_case(address))
}

/// Whether the guest entry `guest` is a room or other resource.
fn is_room(guest: &Value) -> bool {
    guest["type"].as_str() == Some(ROOM)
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

/// The guests in the draft's order, each as `attendee` writes it.
fn attendees(guests: &[Guest]) -> Value {
    Value::Array(guests.iter().map(attendee).collect())
}

/// A guest as Graph takes one: the address, the name when it has one, and the type.
fn attendee(guest: &Guest) -> Value {
    let mut address = json!({"address": guest.address});
    if let Some(name) = guest.name.as_deref().filter(|name| !name.trim().is_empty()) {
        address["name"] = json!(name);
    }
    json!({"emailAddress": address, "type": type_of(guest.role)})
}

/// Graph's type for a guest in `role`. Rail adds no rooms, so a guest that is not optional is
/// required.
fn type_of(role: Role) -> &'static str {
    match role {
        Role::Optional => "optional",
        Role::Required | Role::Resource => "required",
    }
}
