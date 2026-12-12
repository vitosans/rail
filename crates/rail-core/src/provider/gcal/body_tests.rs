//! Google Calendar's body for a new event, as golden JSON: timed and all-day, every repeat with
//! every end, with and without a meeting, the zone's offset, and the description's form.

use jiff::Timestamp;
use serde_json::{Value, json};

use super::body::{create_body, description_value, to_html};
use crate::calendar::event::{
    EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery,
};
use crate::calendar::model::Role;
use crate::ops::calendar::UNKNOWN_ZONE;

/// A create key, as the outbox draws one.
pub(super) const KEY: &str = "0123456789abcdefghijklmnop";
pub(super) const LOS_ANGELES: &str = "America/Los_Angeles";

/// The Unix second `text` (RFC 3339) names.
pub(super) fn at(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_second()
}

/// 08:30 to 09:30 on Wednesday 2025-10-08 in Los Angeles.
pub(super) fn morning() -> EventTimes {
    EventTimes::Timed {
        starts_at: at("2025-10-08T15:30:00Z"),
        ends_at: at("2025-10-08T16:30:00Z"),
    }
}

/// Wednesday 2025-10-08, all day.
pub(super) fn wednesday() -> EventTimes {
    EventTimes::AllDay {
        start_date: "2025-10-08".into(),
        end_date: "2025-10-09".into(),
    }
}

/// A new event called Planning at `times`, with nothing else.
pub(super) fn draft(times: EventTimes) -> EventDraft {
    EventDraft {
        title: "Planning".into(),
        place: String::new(),
        times,
        description: String::new(),
        guests: Vec::new(),
        meeting: None,
        repeat: None,
    }
}

/// Two guests, out of alphabetical order: one required with a name, then one optional without.
pub(super) fn guests() -> Vec<Guest> {
    vec![
        Guest {
            address: "zoe@example.com".into(),
            name: Some("Zoe Ng".into()),
            role: Role::Required,
        },
        Guest {
            address: "adam@example.com".into(),
            name: None,
            role: Role::Optional,
        },
    ]
}

/// `draft` repeating `every` until `end`.
pub(super) fn repeating(mut draft: EventDraft, every: RepeatEvery, end: RepeatEnd) -> EventDraft {
    draft.repeat = Some(Repeat { every, end });
    draft
}

fn body(draft: &EventDraft) -> Value {
    create_body(draft, LOS_ANGELES, KEY).unwrap()
}

#[test]
fn a_timed_event_with_a_place_a_description_and_guests() {
    let mut planning = draft(morning());
    planning.place = "Room 4".into();
    planning.description = "Bring the numbers".into();
    planning.guests = guests();
    assert_eq!(
        body(&planning),
        json!({
            "id": KEY,
            "summary": "Planning",
            "location": "Room 4",
            "description": "Bring the numbers",
            "start": {"dateTime": "2025-10-08T08:30:00-07:00", "timeZone": LOS_ANGELES},
            "end": {"dateTime": "2025-10-08T09:30:00-07:00", "timeZone": LOS_ANGELES},
            "attendees": [
                {"email": "zoe@example.com", "displayName": "Zoe Ng"},
                {"email": "adam@example.com", "optional": true},
            ],
        })
    );
}

#[test]
fn a_room_goes_without_optional_and_a_blank_name_is_left_out() {
    let mut planning = draft(morning());
    planning.guests = vec![Guest {
        address: "room@example.com".into(),
        name: Some("  ".into()),
        role: Role::Resource,
    }];
    let sent = body(&planning);
    assert_eq!(sent["attendees"], json!([{"email": "room@example.com"}]));
}

#[test]
fn a_bare_timed_event_sends_no_place_description_or_guests() {
    assert_eq!(
        body(&draft(morning())),
        json!({
            "id": KEY,
            "summary": "Planning",
            "start": {"dateTime": "2025-10-08T08:30:00-07:00", "timeZone": LOS_ANGELES},
            "end": {"dateTime": "2025-10-08T09:30:00-07:00", "timeZone": LOS_ANGELES},
        })
    );
}

#[test]
fn a_meeting_asks_for_meet_with_the_create_key_as_its_request_id() {
    for kind in [MeetingKind::Meet, MeetingKind::Teams] {
        let mut planning = draft(morning());
        planning.meeting = Some(kind);
        let sent = body(&planning);
        assert_eq!(
            sent["conferenceData"],
            json!({"createRequest": {
                "requestId": KEY,
                "conferenceSolutionKey": {"type": "hangoutsMeet"},
            }}),
            "{kind:?}"
        );
    }
}

#[test]
fn an_all_day_event_sends_dates_with_the_end_exclusive_and_no_zone() {
    assert_eq!(
        body(&draft(wednesday())),
        json!({
            "id": KEY,
            "summary": "Planning",
            "start": {"date": "2025-10-08"},
            "end": {"date": "2025-10-09"},
        })
    );
}

#[test]
fn an_all_day_repeating_event_carries_the_zone_beside_its_dates() {
    let weekly = repeating(
        draft(wednesday()),
        RepeatEvery::Weekly,
        RepeatEnd::Until {
            date: "2025-12-31".into(),
        },
    );
    assert_eq!(
        body(&weekly),
        json!({
            "id": KEY,
            "summary": "Planning",
            "start": {"date": "2025-10-08", "timeZone": LOS_ANGELES},
            "end": {"date": "2025-10-09", "timeZone": LOS_ANGELES},
            "recurrence": ["RRULE:FREQ=WEEKLY;UNTIL=20251231"],
        })
    );
}

#[test]
fn a_timed_repeating_event_with_a_meeting_carries_its_rule_and_the_meeting() {
    let mut daily = repeating(
        draft(morning()),
        RepeatEvery::Daily,
        RepeatEnd::Times { count: 3 },
    );
    daily.meeting = Some(MeetingKind::Meet);
    assert_eq!(
        body(&daily),
        json!({
            "id": KEY,
            "summary": "Planning",
            "start": {"dateTime": "2025-10-08T08:30:00-07:00", "timeZone": LOS_ANGELES},
            "end": {"dateTime": "2025-10-08T09:30:00-07:00", "timeZone": LOS_ANGELES},
            "recurrence": ["RRULE:FREQ=DAILY;COUNT=3"],
            "conferenceData": {"createRequest": {
                "requestId": KEY,
                "conferenceSolutionKey": {"type": "hangoutsMeet"},
            }},
        })
    );
}

#[test]
fn every_repeat_with_every_end_sends_one_rule_line() {
    let every = [
        (RepeatEvery::Daily, "RRULE:FREQ=DAILY"),
        (
            RepeatEvery::Weekdays,
            "RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR",
        ),
        (RepeatEvery::Weekly, "RRULE:FREQ=WEEKLY"),
        (RepeatEvery::EveryTwoWeeks, "RRULE:FREQ=WEEKLY;INTERVAL=2"),
        (RepeatEvery::Monthly, "RRULE:FREQ=MONTHLY"),
        (RepeatEvery::Yearly, "RRULE:FREQ=YEARLY"),
    ];
    let until = RepeatEnd::Until {
        date: "2025-12-31".into(),
    };
    let ends = [
        (RepeatEnd::Never, ""),
        (RepeatEnd::Times { count: 3 }, ";COUNT=3"),
        (until, ";UNTIL=20260101T075959Z"),
    ];
    for (repeat, line) in every {
        for (end, words) in &ends {
            let sent = body(&repeating(draft(morning()), repeat, end.clone()));
            assert_eq!(sent["recurrence"], json!([format!("{line}{words}")]));
            assert_eq!(sent["start"]["timeZone"], json!(LOS_ANGELES));
        }
    }
}

#[test]
fn the_earlier_of_two_one_thirties_goes_with_the_earlier_offset() {
    let earlier = EventTimes::Timed {
        starts_at: at("2026-11-01T08:30:00Z"),
        ends_at: at("2026-11-01T09:30:00Z"),
    };
    let sent = body(&draft(earlier));
    assert_eq!(
        sent["start"]["dateTime"],
        json!("2026-11-01T01:30:00-07:00")
    );
    assert_eq!(sent["end"]["dateTime"], json!("2026-11-01T01:30:00-08:00"));
}

#[test]
fn an_offset_with_seconds_goes_as_the_instant_in_utc_beside_the_zone() {
    // Monrovia kept local mean time, 44 minutes 30 seconds behind UTC, until 1972.
    let monrovia = EventTimes::Timed {
        starts_at: at("1971-06-01T09:44:30Z"),
        ends_at: at("1971-06-01T10:44:30Z"),
    };
    let sent = create_body(&draft(monrovia), "Africa/Monrovia", KEY).unwrap();
    let start = json!({"dateTime": "1971-06-01T09:44:30Z", "timeZone": "Africa/Monrovia"});
    assert_eq!(sent["start"], start);
    assert_eq!(sent["end"]["dateTime"], json!("1971-06-01T10:44:30Z"));
}

#[test]
fn a_timed_event_in_a_zone_jiff_cannot_load_is_refused_with_the_zone_words() {
    let refused = create_body(&draft(morning()), "Mars/Olympus_Mons", KEY);
    assert_eq!(refused, Err(UNKNOWN_ZONE.to_string()));
}

#[test]
fn an_all_day_one_off_names_no_zone_so_none_is_loaded() {
    let sent = create_body(&draft(wednesday()), "Mars/Olympus_Mons", KEY).unwrap();
    assert_eq!(sent["start"], json!({"date": "2025-10-08"}));
}

#[test]
fn a_plain_description_is_sent_as_written() {
    for text in ["Bring the numbers", "a < b and c > d", "Q&A at 5", "x<3"] {
        assert_eq!(description_value(text), text);
    }
}

#[test]
fn a_one_line_description_with_a_tag_is_wrapped_too() {
    assert_eq!(description_value("x <y"), "<span>x &lt;y</span>");
    assert_eq!(
        description_value("see <b>this</b> & that"),
        "<span>see &lt;b&gt;this&lt;/b&gt; &amp; that</span>"
    );
}

#[test]
fn each_line_break_becomes_one_br() {
    assert_eq!(
        to_html("one\r\ntwo\rthree\nfour"),
        "<span>one<br>two<br>three<br>four</span>"
    );
    assert_eq!(to_html(""), "<span></span>");
}

#[test]
fn a_description_with_a_tag_goes_into_the_body_as_html() {
    let mut planning = draft(morning());
    planning.description = "<!-- not a comment".into();
    let sent = body(&planning);
    assert_eq!(
        sent["description"],
        json!("<span>&lt;!-- not a comment</span>")
    );
}
