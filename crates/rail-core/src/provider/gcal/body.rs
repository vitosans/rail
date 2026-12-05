//! Google Calendar's request bodies for a new event and for a change to one, and the form a
//! description is sent in.

use jiff::Timestamp;
use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use super::map::has_tag;
use crate::calendar::event::{EventChanges, EventDraft, EventTimes, Guest, TimesChange};
use crate::calendar::event_rules::event_zone;
use crate::calendar::model::Role;
use crate::ops::Untrusted;
use crate::ops::calendar::out_of_range;
use crate::provider::recurrence::google_rule;

/// Google's conference type for a Meet link.
pub(super) const MEET: &str = "hangoutsMeet";
/// RFC 3339 with the offset of the instant in its zone, as `start.dateTime` takes it.
const LOCAL_WITH_OFFSET: &str = "%Y-%m-%dT%H:%M:%S%:z";
/// RFC 3339 in UTC, for an instant whose offset in its zone has seconds.
const UTC_INSTANT: &str = "%Y-%m-%dT%H:%M:%SZ";
const SECONDS_PER_MINUTE: i32 = 60;
/// The fields of a timed event's ends, dropped when it becomes all-day, and the field of an
/// all-day event's, dropped when it becomes timed.
const DROPPED_FOR_DATE: &[&str] = &["dateTime", "timeZone"];
const DROPPED_FOR_TIME: &[&str] = &["date"];

/// A description as Google takes it: as written when it holds no HTML tag (the test Rail's read
/// of an event applies), else as `to_html` writes it, so that a text such as `x <y` reaches
/// Google, and comes back to Rail, as typed.
pub(super) fn description_value(text: &str) -> String {
    if has_tag(text) {
        to_html(text)
    } else {
        text.to_string()
    }
}

/// `text` as HTML that shows it as written: `&`, `<` and `>` escaped, each line break (CRLF, CR
/// or LF) one `<br>`, and the whole in one `<span>`. The wrapper makes every result hold a tag:
/// `x <y` alone escapes to text with none, which a reader would then take as plain text and
/// show with its `&lt;`.
pub(super) fn to_html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let lines = escaped.replace("\r\n", "\n").replace('\r', "\n");
    format!("<span>{}</span>", lines.replace('\n', "<br>"))
}

/// The body of a new event made from `draft`, whose times were entered in `zone`, under the id
/// `key`. A place, a description and guests are sent only when there are some. A timed event's
/// times carry their offset in `zone` and the zone itself, which pins the instant; an all-day
/// event's dates carry the zone only when it repeats, as Google asks for a series. A meeting is
/// Meet, whatever kind the draft names, with `key` as its request id, so a repeat of the request
/// makes no second meeting.
///
/// # Errors
/// A zone jiff cannot load for a timed event, or a repeat Rail cannot write, in Rail's words.
pub(super) fn create_body(draft: &EventDraft, zone: &str, key: &str) -> Result<Value, String> {
    let mut body = Map::new();
    body.insert("id".into(), json!(key));
    body.insert("summary".into(), json!(draft.title));
    if !draft.place.is_empty() {
        body.insert("location".into(), json!(draft.place));
    }
    if !draft.description.is_empty() {
        let description = description_value(&draft.description);
        body.insert("description".into(), json!(description));
    }
    let (start, end) = times(&draft.times, zone, draft.repeat.is_some())?;
    body.insert("start".into(), start);
    body.insert("end".into(), end);
    if !draft.guests.is_empty() {
        body.insert("attendees".into(), attendees(&draft.guests));
    }
    if let Some(repeat) = &draft.repeat {
        let all_day = matches!(draft.times, EventTimes::AllDay { .. });
        body.insert(
            "recurrence".into(),
            json!([google_rule(repeat, all_day, zone)?]),
        );
    }
    if draft.meeting.is_some() {
        body.insert("conferenceData".into(), meet_request(key));
    }
    Ok(Value::Object(body))
}

/// The body of a change to an event: only the fields `changes` holds. A cleared place or
/// description is `null`, which Google reads as removing it. Timed times carry their offset in
/// `zone` and the zone itself; all-day times their dates alone; a switch between the two also
/// clears the fields of the kind the event leaves. The guest list goes whole, as `merged_guests`
/// builds it from the event's own copy `raw`. A meeting is Meet, under `request_id`.
///
/// # Errors
/// A zone jiff cannot load for timed times, in Rail's words.
pub(super) fn update_body(
    changes: &EventChanges,
    zone: &str,
    raw: &Value,
    request_id: &str,
) -> Result<Value, String> {
    let mut body = Map::new();
    if let Some(title) = &changes.title {
        body.insert("summary".into(), json!(title.after));
    }
    if let Some(place) = &changes.place {
        let place = &place.after;
        body.insert("location".into(), unless_empty(place, json!(place)));
    }
    if let Some(description) = &changes.description {
        let text = &description.after;
        let value = unless_empty(text, json!(description_value(text)));
        body.insert("description".into(), value);
    }
    if let Some(change) = &changes.times {
        let (start, end) = changed_times(change, zone)?;
        body.insert("start".into(), start);
        body.insert("end".into(), end);
    }
    let same_guests = changes.added.is_empty() && changes.removed.is_empty();
    if !(same_guests && changes.role_changed.is_empty()) {
        body.insert("attendees".into(), merged_guests(raw, changes));
    }
    if changes.meeting.is_some() {
        body.insert("conferenceData".into(), meet_request(request_id));
    }
    Ok(Value::Object(body))
}

/// `value`, or `null` when `text` is empty.
fn unless_empty(text: &str, value: Value) -> Value {
    if text.is_empty() { Value::Null } else { value }
}

/// A request for a Meet link under `request_id`, as `conferenceData` takes it.
fn meet_request(request_id: &str) -> Value {
    let request = json!({"requestId": request_id, "conferenceSolutionKey": {"type": MEET}});
    json!({"createRequest": request})
}

/// The new `start` and `end` of `change`. A switch between timed and all-day also sets the
/// fields of the kind the event leaves to `null`, so Google drops them.
fn changed_times(change: &TimesChange, zone: &str) -> Result<(Value, Value), String> {
    let (mut start, mut end) = times(&change.after, zone, false)?;
    let to_all_day = matches!(change.after, EventTimes::AllDay { .. });
    if to_all_day != matches!(change.before, EventTimes::AllDay { .. }) {
        let left = if to_all_day {
            DROPPED_FOR_DATE
        } else {
            DROPPED_FOR_TIME
        };
        for field in left {
            start[*field] = Value::Null;
            end[*field] = Value::Null;
        }
    }
    Ok((start, end))
}

/// The event's guest list from `raw` with `changes`' guest changes made: a removed address
/// dropped, a role change made, an added guest appended unless the list has the address (then
/// only its role is set). Every kept entry goes back as received, unknown fields included, and a
/// room's entry (`resource`) is never changed or dropped. Addresses compare in ASCII lower case.
fn merged_guests(raw: &Value, changes: &EventChanges) -> Value {
    let listed = raw.get("attendees").and_then(Value::as_array);
    let removed = |guest: &Value| {
        let gone = |address: &Untrusted<String>| same_address(guest, address.get());
        !is_room(guest) && changes.removed.iter().any(gone)
    };
    let kept = listed.into_iter().flatten().filter(|guest| !removed(guest));
    let mut guests: Vec<Value> = kept.cloned().collect();
    for change in &changes.role_changed {
        set_role(&mut guests, change.address.get(), change.role);
    }
    for guest in &changes.added {
        if !set_role(&mut guests, &guest.address, guest.role) {
            guests.push(attendee(guest));
        }
    }
    Value::Array(guests)
}

/// Make the entry for `address` optional or not, unless it is a room's; whether `guests` has an
/// entry for `address` at all.
fn set_role(guests: &mut [Value], address: &str, role: Role) -> bool {
    let Some(entry) = guests.iter_mut().find(|guest| same_address(guest, address)) else {
        return false;
    };
    if !is_room(entry)
        && let Some(fields) = entry.as_object_mut()
    {
        if role == Role::Optional {
            fields.insert("optional".into(), json!(true));
        } else {
            fields.remove("optional");
        }
    }
    true
}

/// Whether the guest entry `guest` is for `address`, ASCII case ignored.
fn same_address(guest: &Value, address: &str) -> bool {
    let email = guest.get("email").and_then(Value::as_str);
    email.is_some_and(|email| email.eq_ignore_ascii_case(address))
}

/// Whether the guest entry `guest` is a room or other resource.
fn is_room(guest: &Value) -> bool {
    guest.get("resource").and_then(Value::as_bool) == Some(true)
}

/// The event's `start` and `end`.
fn times(times: &EventTimes, zone: &str, repeats: bool) -> Result<(Value, Value), String> {
    match times {
        EventTimes::Timed { starts_at, ends_at } => {
            let tz = event_zone(zone)?;
            Ok((timed(*starts_at, &tz, zone)?, timed(*ends_at, &tz, zone)?))
        }
        EventTimes::AllDay {
            start_date,
            end_date,
        } => {
            let day = |date: &str| {
                if repeats {
                    json!({"date": date, "timeZone": zone})
                } else {
                    json!({"date": date})
                }
            };
            Ok((day(start_date), day(end_date)))
        }
    }
}

/// The instant `second` as Google takes a timed event's end: its wall time with its offset in
/// `tz`, which is `zone`. An offset with seconds (local mean time, before standard zones) has no
/// RFC 3339 form, so that instant goes in UTC instead, beside the same zone.
fn timed(second: i64, tz: &TimeZone, zone: &str) -> Result<Value, String> {
    let instant = Timestamp::from_second(second).map_err(|_| out_of_range().message)?;
    let whole_minutes = tz.to_offset(instant).seconds() % SECONDS_PER_MINUTE == 0;
    let (format, shown_in) = if whole_minutes {
        (LOCAL_WITH_OFFSET, tz.clone())
    } else {
        (UTC_INSTANT, TimeZone::UTC)
    };
    let local = strtime::format(format, &instant.to_zoned_datetime(shown_in))
        .map_err(|_| out_of_range().message)?;
    Ok(json!({"dateTime": local, "timeZone": zone}))
}

/// The guests in the draft's order, each as `attendee` writes it.
fn attendees(guests: &[Guest]) -> Value {
    Value::Array(guests.iter().map(attendee).collect())
}

/// A guest as Google takes one: the address, the name when it has one, and `optional` only for
/// an optional guest.
fn attendee(guest: &Guest) -> Value {
    let mut entry = json!({"email": guest.address});
    if let Some(name) = guest.name.as_deref().filter(|name| !name.trim().is_empty()) {
        entry["displayName"] = json!(name);
    }
    if guest.role == Role::Optional {
        entry["optional"] = json!(true);
    }
    entry
}
