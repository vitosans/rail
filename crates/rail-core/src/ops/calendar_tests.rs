//! The calendar reads' wire types: what each conversion cuts, how provider text is marked, what
//! `Debug` leaves out, the checks on a span of days, and `day_synced`.

use jiff::Timestamp;
use jiff::civil::date;
use serde_json::{Value, json};

use super::calendar::{
    AttendeeInfo, BODY_REPLY_BYTES, CalendarEventRequest, CalendarEventsRequest,
    CalendarEventsResponse, CalendarInfo, CalendarListRequest, CalendarListResponse, EventDetail,
    EventSummary, EventWhen, MAX_EVENT_DAYS, MAX_LINE_CHARS, cut_body, day_synced,
};
use super::{ErrorCode, OpError, Untrusted};
use crate::calendar::model::{Attendee, EventStatus, EventTime, Response, Role};
use crate::store::calendar::{CalendarRow, EventRow};

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;
/// Text no `Debug` output may show.
const PRIVATE: &str = "Quarterly layoffs";

fn calendar_row(window: Option<(i64, i64)>) -> CalendarRow {
    CalendarRow {
        id: 7,
        account_id: 1,
        remote_id: "primary".into(),
        name: format!("{PRIVATE} calendar"),
        color: Some("#336699".into()),
        is_primary: true,
        can_write: true,
        can_meet: None,
        selected: true,
        time_zone: Some("UTC".into()),
        window_start: window.map(|w| w.0),
        window_end: window.map(|w| w.1),
        synced_at: window.map(|w| w.0),
    }
}

fn calendar(window: Option<(i64, i64)>) -> CalendarInfo {
    CalendarInfo::from_row(calendar_row(window), "work", "me@example.com")
}

fn event_row() -> EventRow {
    EventRow {
        id: 42,
        calendar_id: 7,
        remote_id: "evt".into(),
        series_remote: None,
        summary: PRIVATE.into(),
        location: Some("Room 1".into()),
        time: EventTime::Timed {
            start: Timestamp::from_second(1_764_000_000).unwrap(),
            end: Timestamp::from_second(1_764_001_800).unwrap(),
            zone: Some("UTC".into()),
        },
        status: EventStatus::Confirmed,
        my_response: Response::NeedsAction,
        organizer_name: Some("Dana".into()),
        organizer_address: Some("dana@example.com".into()),
        join_url: Some("https://meet.google.com/abc-defg-hij".into()),
    }
}

fn attendee(address: &str, name: Option<&str>) -> Attendee {
    Attendee {
        address: address.into(),
        name: name.map(Into::into),
        role: Role::Optional,
        response: Response::Tentative,
    }
}

fn span(from: &str, to: &str, zone: &str) -> CalendarEventsRequest {
    CalendarEventsRequest {
        from: from.into(),
        to: to.into(),
        time_zone: zone.into(),
        account: None,
        calendars: None,
    }
}

fn refused(request: &CalendarEventsRequest) -> OpError {
    match request.checked() {
        Ok(_) => panic!(
            "{} to {} in {:?} was accepted",
            request.from, request.to, request.time_zone
        ),
        Err(error) => error,
    }
}

/// `request` is invalid input whose message does not repeat `bad`.
fn refused_without_echo(request: &CalendarEventsRequest, bad: &str) {
    let error = refused(request);
    assert_eq!(error.code, ErrorCode::InvalidInput, "{bad:?}");
    assert!(
        bad.is_empty() || !error.message.contains(bad),
        "{}",
        error.message
    );
}

#[test]
fn a_bad_date_a_backward_span_a_long_span_and_an_unknown_zone_are_invalid_input() {
    let bad_dates = [
        "2026-13-01",
        "2026-11-1",
        "20261101",
        "2026-11-01T00:00",
        "",
        "monday",
    ];
    for bad in bad_dates {
        refused_without_echo(&span(bad, "2026-12-01", "UTC"), bad);
        refused_without_echo(&span("2026-11-01", bad, "UTC"), bad);
    }
    for (from, to) in [("2026-11-01", "2026-11-01"), ("2026-11-02", "2026-11-01")] {
        assert_eq!(
            refused(&span(from, to, "UTC")).code,
            ErrorCode::InvalidInput
        );
    }
    let first = date(2026, 1, 1);
    let end = |days: i64| {
        first
            .checked_add(jiff::Span::new().days(days))
            .unwrap()
            .to_string()
    };
    let too_long = span("2026-01-01", &end(i64::from(MAX_EVENT_DAYS) + 1), "UTC");
    assert_eq!(refused(&too_long).code, ErrorCode::InvalidInput);
    let longest = span("2026-01-01", &end(i64::from(MAX_EVENT_DAYS)), "UTC");
    assert!(
        longest.checked().is_ok(),
        "{MAX_EVENT_DAYS} days are allowed"
    );
    for zone in ["Mars/Olympus_Mons", "", "PST8PDT,M3.2.0,M11.1.0"] {
        refused_without_echo(&span("2026-11-01", "2026-11-02", zone), zone);
    }
}

/// Needs the system time zone database for `America/Los_Angeles`.
#[test]
fn a_span_starts_and_ends_at_local_midnight_whatever_the_day_length() {
    let fall_back = span("2026-11-01", "2026-11-02", "America/Los_Angeles")
        .checked()
        .unwrap();
    let (from, to) = fall_back.instants();
    assert_eq!(to.as_second() - from.as_second(), 25 * HOUR);
    assert_eq!(from.as_second(), 1_793_516_400, "2026-11-01 00:00 PDT");
    let spring = span("2026-03-08", "2026-03-09", "America/Los_Angeles")
        .checked()
        .unwrap();
    let (from, to) = spring.instants();
    assert_eq!(to.as_second() - from.as_second(), 23 * HOUR);
    assert_eq!(
        (spring.from, spring.to),
        (date(2026, 3, 8), date(2026, 3, 9))
    );
}

#[test]
fn a_long_summary_and_every_other_one_line_field_is_cut_with_an_ellipsis() {
    let long = "s".repeat(5_000);
    let row = EventRow {
        summary: long.clone(),
        location: Some(long.clone()),
        organizer_name: Some(long.clone()),
        organizer_address: Some(long.clone()),
        ..event_row()
    };
    let event = EventSummary::from(row);
    let organizer = event.organizer.clone().unwrap();
    let cut = [
        event.summary.get(),
        event.location.as_ref().unwrap().get(),
        organizer.address.get(),
        organizer.name.as_ref().unwrap().get(),
    ];
    for text in cut {
        assert_eq!(text.chars().count(), MAX_LINE_CHARS);
        assert!(text.ends_with('…'), "{}", &text[text.len() - 8..]);
    }
    let exact = "e".repeat(MAX_LINE_CHARS);
    let kept = EventSummary::from(EventRow {
        summary: exact.clone(),
        ..event_row()
    });
    assert_eq!(kept.summary.get(), &exact, "a field at the limit is whole");
}

#[test]
fn a_calendars_name_and_colour_and_an_attendees_name_and_address_are_cut() {
    let long = "c".repeat(5_000);
    let info = CalendarInfo::from_row(
        CalendarRow {
            name: long.clone(),
            color: Some(long.clone()),
            ..calendar_row(None)
        },
        "work",
        "me@example.com",
    );
    assert_eq!(info.name.get().chars().count(), MAX_LINE_CHARS);
    assert_eq!(info.color.unwrap().chars().count(), MAX_LINE_CHARS);
    let guest = AttendeeInfo::from(attendee(&long, Some(&long)));
    assert_eq!(guest.address.get().chars().count(), MAX_LINE_CHARS);
    assert!(guest.name.unwrap().get().ends_with('…'));
    assert_eq!(
        (guest.role, guest.response),
        (Role::Optional, Response::Tentative)
    );
}

#[test]
fn a_listed_calendar_carries_whether_it_can_meet_and_reads_none_when_the_key_is_missing() {
    for can_meet in [None, Some(true), Some(false)] {
        let row = CalendarRow {
            can_meet,
            ..calendar_row(None)
        };
        let info = CalendarInfo::from_row(row, "work", "me@example.com");
        assert_eq!(info.can_meet, can_meet);
        let back: CalendarInfo =
            serde_json::from_value(serde_json::to_value(&info).unwrap()).unwrap();
        assert_eq!(back.can_meet, can_meet);
    }
    let mut older = serde_json::to_value(calendar(None)).unwrap();
    older.as_object_mut().unwrap().remove("can_meet");
    let read: CalendarInfo = serde_json::from_value(older).unwrap();
    assert_eq!(read.can_meet, None);
}

#[test]
fn a_join_link_over_the_line_limit_is_left_out_rather_than_cut() {
    let link = |chars: usize| {
        let base = "https://teams.microsoft.com/l/meetup-join/";
        format!("{base}{}", "x".repeat(chars - base.len()))
    };
    let long = EventSummary::from(EventRow {
        join_url: Some(link(2_000)),
        ..event_row()
    });
    assert_eq!(long.join_url, None);
    let at_limit = EventSummary::from(EventRow {
        join_url: Some(link(MAX_LINE_CHARS)),
        ..event_row()
    });
    assert_eq!(at_limit.join_url.unwrap().get(), &link(MAX_LINE_CHARS));
}

#[test]
fn an_event_zone_jiff_does_not_know_is_sent_as_none() {
    let with_zone = |zone: &str| {
        let row = EventRow {
            time: EventTime::Timed {
                start: Timestamp::from_second(0).unwrap(),
                end: Timestamp::from_second(60).unwrap(),
                zone: Some(zone.into()),
            },
            ..event_row()
        };
        EventSummary::from(row).when
    };
    let EventWhen::Timed { time_zone, .. } = with_zone("Mars/Olympus_Mons") else {
        panic!("a timed event stays timed");
    };
    assert_eq!(time_zone, None);
    let EventWhen::Timed {
        starts_at,
        ends_at,
        time_zone,
    } = with_zone("UTC")
    else {
        panic!("a timed event stays timed");
    };
    assert_eq!(
        (starts_at, ends_at, time_zone.as_deref()),
        (0, 60, Some("UTC"))
    );
}

#[test]
fn an_event_carries_its_day_kind_recurrence_and_organizer() {
    let all_day = EventSummary::from(EventRow {
        time: EventTime::AllDay {
            start: date(2026, 11, 30),
            end: date(2026, 12, 1),
        },
        series_remote: Some("series".into()),
        organizer_address: None,
        ..event_row()
    });
    assert_eq!(
        all_day.when,
        EventWhen::AllDay {
            start_date: "2026-11-30".into(),
            end_date: "2026-12-01".into(),
        }
    );
    assert!(all_day.recurring);
    assert!(all_day.organizer.is_none(), "no address, no organizer");
    let single = EventSummary::from(event_row());
    assert!(!single.recurring);
    assert_eq!((single.id, single.calendar_id), (42, 7));
    assert_eq!(
        (single.status, single.my_response),
        (EventStatus::Confirmed, Response::NeedsAction)
    );
}

/// The encoded length of the body field as the reply carries it.
fn encoded_body(body: &str) -> usize {
    serde_json::to_vec(&Some(Untrusted::new(body.to_string())))
        .unwrap()
        .len()
}

#[test]
fn a_two_mib_body_of_control_characters_is_cut_within_its_reply_budget() {
    let body = "\u{1}".repeat(2 * 1024 * 1024);
    let (cut, was_cut) = cut_body(body);
    assert!(was_cut);
    let encoded = encoded_body(&cut);
    assert!(encoded <= BODY_REPLY_BYTES, "{encoded}");
    assert!(
        encoded > BODY_REPLY_BYTES - 6,
        "cut no shorter than needed: {encoded}"
    );
    assert!(cut.chars().all(|c| c == '\u{1}'));
}

#[test]
fn a_mixed_body_is_cut_on_a_character_boundary_within_its_reply_budget() {
    let unit = "\"\\\n\t\u{7f}\u{1b}é日😀\u{2028}a";
    let body = unit.repeat(100_000);
    let (cut, was_cut) = cut_body(body.clone());
    assert!(was_cut);
    assert!(body.starts_with(&cut), "the cut keeps the start");
    let encoded = encoded_body(&cut);
    assert!(encoded <= BODY_REPLY_BYTES, "{encoded}");
    assert!(
        encoded > BODY_REPLY_BYTES - 8,
        "cut no shorter than needed: {encoded}"
    );
    let short = "Agenda:\n1. Budget".to_string();
    assert_eq!(cut_body(short.clone()), (short, false));
}

#[test]
fn a_day_is_synced_when_one_calendars_window_holds_all_of_it() {
    let early = calendar(Some((0, 10 * DAY)));
    let late = calendar(Some((5 * DAY, 20 * DAY)));
    let unsynced = calendar(None);
    let both = [early.clone(), late.clone()];
    assert!(
        day_synced(&both, 12 * DAY, 13 * DAY),
        "inside the later window"
    );
    assert!(
        day_synced(&both, 2 * DAY, 3 * DAY),
        "inside the earlier window"
    );
    assert!(!day_synced(&both, -DAY, 0), "before both");
    assert!(!day_synced(&both, 20 * DAY, 21 * DAY), "after both");
    // A local day eight hours behind UTC straddles the earlier window's end at midnight UTC.
    let straddling = (10 * DAY - 8 * HOUR, 11 * DAY - 8 * HOUR);
    assert!(!day_synced(
        std::slice::from_ref(&early),
        straddling.0,
        straddling.1
    ));
    assert!(day_synced(
        std::slice::from_ref(&early),
        9 * DAY - 8 * HOUR,
        10 * DAY - 8 * HOUR
    ));
    assert!(
        day_synced(&both, straddling.0, straddling.1),
        "the later window holds it"
    );
    assert!(
        !day_synced(std::slice::from_ref(&unsynced), 0, DAY),
        "no window yet"
    );
    assert!(day_synced(&[unsynced, late], 6 * DAY, 7 * DAY));
    assert!(!day_synced(&[], 0, DAY));
}

fn detail() -> EventDetail {
    EventDetail {
        event: EventSummary::from(event_row()),
        body: Some(Untrusted::new(format!("{PRIVATE} body"))),
        body_cut: false,
        attendees: vec![AttendeeInfo::from(attendee(
            "lee@example.com",
            Some(PRIVATE),
        ))],
        attendees_left_out: 0,
        etag: None,
    }
}

#[test]
fn provider_text_serialises_as_untrusted() {
    let value = serde_json::to_value(detail()).unwrap();
    let event = &value["event"];
    assert_eq!(event["summary"], json!({"untrusted": PRIVATE}));
    assert_eq!(event["location"], json!({"untrusted": "Room 1"}));
    assert_eq!(
        event["organizer"]["address"],
        json!({"untrusted": "dana@example.com"})
    );
    assert_eq!(event["organizer"]["name"], json!({"untrusted": "Dana"}));
    assert_eq!(
        event["join_url"],
        json!({"untrusted": "https://meet.google.com/abc-defg-hij"})
    );
    assert_eq!(event["status"], "confirmed");
    assert_eq!(event["my_response"], "needs_action");
    assert_eq!(event["when"]["kind"], "timed");
    assert_eq!(event["when"]["starts_at"], 1_764_000_000);
    assert_eq!(
        value["body"],
        json!({"untrusted": format!("{PRIVATE} body")})
    );
    let guest = &value["attendees"][0];
    assert_eq!(guest["address"], json!({"untrusted": "lee@example.com"}));
    assert_eq!(guest["name"], json!({"untrusted": PRIVATE}));
    assert_eq!(
        (guest["role"].clone(), guest["response"].clone()),
        (json!("optional"), json!("tentative"))
    );
    let listed = serde_json::to_value(calendar(None)).unwrap();
    assert_eq!(
        listed["name"],
        json!({"untrusted": format!("{PRIVATE} calendar")})
    );
    assert_eq!(listed["account"], "work");
    assert_eq!(listed["window_start"], Value::Null);
    let all_day = serde_json::to_value(EventWhen::AllDay {
        start_date: "2026-11-30".into(),
        end_date: "2026-12-01".into(),
    })
    .unwrap();
    assert_eq!(
        all_day,
        json!({"kind": "all_day", "start_date": "2026-11-30", "end_date": "2026-12-01"})
    );
    let back: EventDetail = serde_json::from_value(value).unwrap();
    assert_eq!(back, detail());
}

#[test]
fn debug_prints_ids_and_lengths_but_no_provider_text() {
    let detail = detail();
    let shown = [
        format!("{detail:?}"),
        format!("{:?}", detail.event),
        format!("{:?}", detail.attendees[0]),
        format!("{:?}", calendar(None)),
        format!(
            "{:?}",
            CalendarEventsResponse {
                events: vec![detail.event.clone()],
                truncated: false,
            }
        ),
        format!(
            "{:?}",
            CalendarListResponse {
                calendars: vec![calendar(None)],
            }
        ),
    ];
    for text in &shown {
        assert!(!text.contains(PRIVATE), "{text}");
        assert!(
            !text.contains("dana@example.com") && !text.contains("meet.google"),
            "{text}"
        );
    }
    assert!(shown[1].contains("42"), "{}", shown[1]);
}

#[test]
fn the_calendar_enums_serialise_as_their_stored_names() {
    let responses = [
        Response::None,
        Response::Organizer,
        Response::NeedsAction,
        Response::Accepted,
        Response::Tentative,
        Response::Declined,
    ];
    for response in responses {
        assert_eq!(serde_json::to_value(response).unwrap(), response.as_str());
    }
    for status in [
        EventStatus::Confirmed,
        EventStatus::Tentative,
        EventStatus::Cancelled,
    ] {
        assert_eq!(serde_json::to_value(status).unwrap(), status.as_str());
    }
    for role in [Role::Required, Role::Optional, Role::Resource] {
        assert_eq!(serde_json::to_value(role).unwrap(), role.as_str());
    }
}

#[test]
fn the_requests_refuse_unknown_fields_and_leave_their_filters_off_by_default() {
    let list: CalendarListRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!(list.account, None);
    assert!(serde_json::from_value::<CalendarListRequest>(json!({"acount": "work"})).is_err());
    let events: CalendarEventsRequest = serde_json::from_value(
        json!({"from": "2026-11-30", "to": "2026-12-07", "time_zone": "UTC"}),
    )
    .unwrap();
    assert_eq!((events.account, events.calendars), (None, None));
    let unknown = json!({"from": "2026-11-30", "to": "2026-12-07", "time_zone": "UTC", "limit": 5});
    assert!(serde_json::from_value::<CalendarEventsRequest>(unknown).is_err());
    let event: CalendarEventRequest = serde_json::from_value(json!({"id": 812})).unwrap();
    assert_eq!(event.id, 812);
    assert!(serde_json::from_value::<CalendarEventRequest>(json!({"id": 1, "x": 2})).is_err());
}
