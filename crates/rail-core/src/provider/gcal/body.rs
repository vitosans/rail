//! Google Calendar's request body for a new event, and the form a description is sent in.

use jiff::Timestamp;
use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use super::map::has_tag;
use crate::calendar::event::{EventDraft, EventTimes, Guest};
use crate::calendar::event_rules::event_zone;
use crate::calendar::model::Role;
use crate::ops::calendar::out_of_range;
use crate::provider::recurrence::google_rule;

/// Google's conference type for a Meet link.
const MEET: &str = "hangoutsMeet";
/// RFC 3339 with the offset of the instant in its zone, as `start.dateTime` takes it.
const LOCAL_WITH_OFFSET: &str = "%Y-%m-%dT%H:%M:%S%:z";
/// RFC 3339 in UTC, for an instant whose offset in its zone has seconds.
const UTC_INSTANT: &str = "%Y-%m-%dT%H:%M:%SZ";
const SECONDS_PER_MINUTE: i32 = 60;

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
        let request = json!({"requestId": key, "conferenceSolutionKey": {"type": MEET}});
        body.insert("conferenceData".into(), json!({"createRequest": request}));
    }
    Ok(Value::Object(body))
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

/// The guests in the draft's order: each address, its name when it has one, and `optional`
/// only for an optional guest.
fn attendees(guests: &[Guest]) -> Value {
    let entry = |guest: &Guest| {
        let mut entry = json!({"email": guest.address});
        if let Some(name) = guest.name.as_deref().filter(|name| !name.trim().is_empty()) {
            entry["displayName"] = json!(name);
        }
        if guest.role == Role::Optional {
            entry["optional"] = json!(true);
        }
        entry
    };
    Value::Array(guests.iter().map(entry).collect())
}
