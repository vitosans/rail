//! Microsoft Graph's body for a new event, as golden JSON: timed one-offs in UTC whatever the
//! zone, all-day and repeating events in the zone's Windows name, every repeat with every end,
//! with and without a meeting, the create key, and the zone refusals before any body.

use jiff::Timestamp;
use serde_json::{Value, json};

use super::calendar_body::{MARKER_ID, create_body};
use crate::calendar::event::{
    EventDraft, EventTimes, Guest, MeetingKind, Repeat, RepeatEnd, RepeatEvery,
};
use crate::calendar::model::Role;
use crate::ops::calendar::UNKNOWN_ZONE;

/// A create key, as the outbox draws one.
pub(super) const KEY: &str = "0123456789abcdefghijklmnop";
pub(super) const LOS_ANGELES: &str = "America/Los_Angeles";
pub(super) const PACIFIC: &str = "Pacific Standard Time";
/// A zone jiff knows and the Windows zone table lacks.
pub(super) const TROLL: &str = "Antarctica/Troll";

/// The Unix second `text` (RFC 3339) names.
pub(super) fn at(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_second()
}

pub(super) fn timed(from: &str, to: &str) -> EventTimes {
    EventTimes::Timed {
        starts_at: at(from),
        ends_at: at(to),
    }
}

/// 08:30 to 09:30 on Wednesday 2025-10-08 in Los Angeles.
pub(super) fn morning() -> EventTimes {
    timed("2025-10-08T15:30:00Z", "2025-10-08T16:30:00Z")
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

/// `draft` repeating `every` until `end`.
pub(super) fn repeating(mut draft: EventDraft, every: RepeatEvery, end: RepeatEnd) -> EventDraft {
    draft.repeat = Some(Repeat { every, end });
    draft
}

/// The create key's two places in every body.
fn keyed(mut body: Value) -> Value {
    body["transactionId"] = json!(KEY);
    body["singleValueExtendedProperties"] = json!([{"id": MARKER_ID, "value": KEY}]);
    body
}

fn body(draft: &EventDraft) -> Value {
    create_body(draft, LOS_ANGELES, KEY).unwrap()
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

#[test]
fn a_timed_one_off_with_a_place_a_description_and_guests_goes_in_utc() {
    let mut planning = draft(morning());
    planning.place = "Room 4".into();
    planning.description = "Bring the numbers".into();
    planning.guests = guests();
    assert_eq!(
        body(&planning),
        keyed(json!({
            "subject": "Planning",
            "location": {"displayName": "Room 4"},
            "body": {"contentType": "text", "content": "Bring the numbers"},
            "start": {"dateTime": "2025-10-08T15:30:00", "timeZone": "UTC"},
            "end": {"dateTime": "2025-10-08T16:30:00", "timeZone": "UTC"},
            "attendees": [
                {"emailAddress": {"address": "zoe@example.com", "name": "Zoe Ng"},
                 "type": "required"},
                {"emailAddress": {"address": "adam@example.com"}, "type": "optional"},
            ],
        }))
    );
}

#[test]
fn a_room_goes_as_required_and_a_blank_name_is_left_out() {
    let mut planning = draft(morning());
    planning.guests = vec![Guest {
        address: "room@example.com".into(),
        name: Some("  ".into()),
        role: Role::Resource,
    }];
    let room = json!({"emailAddress": {"address": "room@example.com"}, "type": "required"});
    assert_eq!(body(&planning)["attendees"], json!([room]));
}

#[test]
fn timed_one_offs_go_in_utc_whatever_the_zone() {
    for zone in [LOS_ANGELES, "Asia/Kolkata", "Etc/UTC", TROLL] {
        let sent = create_body(&draft(morning()), zone, KEY).unwrap();
        assert_eq!(
            sent,
            keyed(json!({
                "subject": "Planning",
                "start": {"dateTime": "2025-10-08T15:30:00", "timeZone": "UTC"},
                "end": {"dateTime": "2025-10-08T16:30:00", "timeZone": "UTC"},
            })),
            "{zone}"
        );
    }
}

#[test]
fn a_timed_repeating_event_goes_in_the_windows_name_with_its_recurrence_zone() {
    let weekly = repeating(draft(morning()), RepeatEvery::Weekly, RepeatEnd::Never);
    assert_eq!(
        body(&weekly),
        keyed(json!({
            "subject": "Planning",
            "start": {"dateTime": "2025-10-08T08:30:00", "timeZone": PACIFIC},
            "end": {"dateTime": "2025-10-08T09:30:00", "timeZone": PACIFIC},
            "recurrence": {
                "pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["wednesday"],
                            "firstDayOfWeek": "sunday"},
                "range": {"type": "noEnd", "startDate": "2025-10-08",
                          "recurrenceTimeZone": PACIFIC},
            },
        }))
    );
}

#[test]
fn a_series_late_in_the_evening_starts_on_its_local_day() {
    let evening = timed("2025-10-09T00:30:00Z", "2025-10-09T01:30:00Z");
    let monthly = repeating(draft(evening), RepeatEvery::Monthly, RepeatEnd::Never);
    let sent = body(&monthly);
    assert_eq!(
        sent["start"],
        json!({"dateTime": "2025-10-08T17:30:00", "timeZone": PACIFIC})
    );
    assert_eq!(sent["recurrence"]["pattern"]["dayOfMonth"], json!(8));
    assert_eq!(
        sent["recurrence"]["range"]["startDate"],
        json!("2025-10-08")
    );
}

#[test]
fn an_all_day_event_goes_at_midnight_of_its_days_in_the_windows_name() {
    assert_eq!(
        body(&draft(wednesday())),
        keyed(json!({
            "subject": "Planning",
            "isAllDay": true,
            "start": {"dateTime": "2025-10-08T00:00:00", "timeZone": PACIFIC},
            "end": {"dateTime": "2025-10-09T00:00:00", "timeZone": PACIFIC},
        }))
    );
}

#[test]
fn an_all_day_repeating_event_with_a_meeting_carries_both() {
    let mut yearly = repeating(
        draft(wednesday()),
        RepeatEvery::Yearly,
        RepeatEnd::Times { count: 3 },
    );
    yearly.meeting = Some(MeetingKind::Teams);
    assert_eq!(
        body(&yearly),
        keyed(json!({
            "subject": "Planning",
            "isAllDay": true,
            "start": {"dateTime": "2025-10-08T00:00:00", "timeZone": PACIFIC},
            "end": {"dateTime": "2025-10-09T00:00:00", "timeZone": PACIFIC},
            "recurrence": {
                "pattern": {"type": "absoluteYearly", "interval": 1, "dayOfMonth": 8,
                            "month": 10},
                "range": {"type": "numbered", "numberOfOccurrences": 3,
                          "startDate": "2025-10-08", "recurrenceTimeZone": PACIFIC},
            },
            "isOnlineMeeting": true,
            "onlineMeetingProvider": "teamsForBusiness",
        }))
    );
}

#[test]
fn a_meeting_asks_for_teams_whatever_kind_was_named() {
    for kind in [MeetingKind::Teams, MeetingKind::Meet] {
        let mut planning = draft(morning());
        planning.meeting = Some(kind);
        let sent = body(&planning);
        assert_eq!(sent["isOnlineMeeting"], json!(true), "{kind:?}");
        assert_eq!(sent["onlineMeetingProvider"], json!("teamsForBusiness"));
    }
    assert_eq!(body(&draft(morning())).get("isOnlineMeeting"), None);
}

/// Each repeat, and the pattern it sends for a start on Wednesday 2025-10-08.
fn patterns() -> [(RepeatEvery, Value); 6] {
    [
        (RepeatEvery::Daily, json!({"type": "daily", "interval": 1})),
        (
            RepeatEvery::Weekdays,
            json!({"type": "weekly", "interval": 1, "firstDayOfWeek": "sunday",
                   "daysOfWeek": ["monday", "tuesday", "wednesday", "thursday", "friday"]}),
        ),
        (
            RepeatEvery::Weekly,
            json!({"type": "weekly", "interval": 1, "firstDayOfWeek": "sunday",
                   "daysOfWeek": ["wednesday"]}),
        ),
        (
            RepeatEvery::EveryTwoWeeks,
            json!({"type": "weekly", "interval": 2, "firstDayOfWeek": "sunday",
                   "daysOfWeek": ["wednesday"]}),
        ),
        (
            RepeatEvery::Monthly,
            json!({"type": "absoluteMonthly", "interval": 1, "dayOfMonth": 8}),
        ),
        (
            RepeatEvery::Yearly,
            json!({"type": "absoluteYearly", "interval": 1, "dayOfMonth": 8, "month": 10}),
        ),
    ]
}

#[test]
fn every_repeat_with_every_end_sends_its_pattern_and_range() {
    let ends = [
        (RepeatEnd::Never, json!({"type": "noEnd"})),
        (
            RepeatEnd::Times { count: 3 },
            json!({"type": "numbered", "numberOfOccurrences": 3}),
        ),
        (
            RepeatEnd::Until {
                date: "2025-12-31".into(),
            },
            json!({"type": "endDate", "endDate": "2025-12-31"}),
        ),
    ];
    for (every, pattern) in &patterns() {
        for (end, range) in &ends {
            let sent = body(&repeating(draft(morning()), *every, end.clone()));
            let mut range = range.clone();
            range["startDate"] = json!("2025-10-08");
            range["recurrenceTimeZone"] = json!(PACIFIC);
            assert_eq!(
                sent["recurrence"],
                json!({"pattern": pattern, "range": range})
            );
        }
    }
}

#[test]
fn a_zone_with_no_windows_name_refuses_all_day_and_repeating_creates() {
    let words = "Rail has no Microsoft 365 name for the time zone Antarctica/Troll, so it cannot \
                 add all-day or repeating events in it.";
    let daily = repeating(draft(morning()), RepeatEvery::Daily, RepeatEnd::Never);
    for refused in [draft(wednesday()), daily] {
        assert_eq!(create_body(&refused, TROLL, KEY), Err(words.to_string()));
    }
}

#[test]
fn a_repeating_create_whose_start_or_end_happens_twice_is_refused() {
    let start = repeating(
        draft(timed("2026-11-01T08:30:00Z", "2026-11-01T10:00:00Z")),
        RepeatEvery::Weekly,
        RepeatEnd::Never,
    );
    let refused = create_body(&start, LOS_ANGELES, KEY).unwrap_err();
    assert!(
        refused.starts_with("01:30 on 2026-11-01 happens twice in America/Los_Angeles")
            && refused.contains("would start at"),
        "{refused}"
    );
    let end = repeating(
        draft(timed("2026-11-01T07:30:00Z", "2026-11-01T08:30:00Z")),
        RepeatEvery::Weekly,
        RepeatEnd::Never,
    );
    let refused = create_body(&end, LOS_ANGELES, KEY).unwrap_err();
    assert!(refused.contains("would end at"), "{refused}");
}

#[test]
fn a_zone_jiff_cannot_load_is_refused_with_the_zone_words() {
    let refused = create_body(&draft(morning()), "Mars/Olympus_Mons", KEY);
    assert_eq!(refused, Err(UNKNOWN_ZONE.to_string()));
}

#[test]
fn a_description_goes_as_plain_text_whatever_it_holds() {
    let mut planning = draft(morning());
    planning.description = "x <y\r\nline two".into();
    assert_eq!(
        body(&planning)["body"],
        json!({"contentType": "text", "content": "x <y\r\nline two"})
    );
}
