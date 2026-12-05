//! The calendar mock's fresh reads and changes: which event a target names (a listed one, or a
//! series master), the changes applied and recorded, the etag moved on, the queued errors, and
//! whether a seeded calendar can make a meeting.

use jiff::Timestamp;
use serde_json::Value;

use crate::calendar::change::ChangeScope;
use crate::calendar::event::{
    EventChanges, EventTimes, Guest, MeetingKind, RoleChange, TextChange, TimesChange,
};
use crate::calendar::model::{
    Attendee, EventStatus, EventTime, RemoteCalendar, RemoteEvent, Response, Role,
};
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, EventTarget, FreshEvent};
use crate::provider::mock::calendar::{MockCalendar, own_calendar, timed_event};
use crate::provider::mock::calendar_edit::{UpdateCall, series_master};
use crate::provider::mock::calendar_edit_tests::{calendar, listed, target};

const CALENDAR: &str = "c1";
const ZONE: &str = "America/Los_Angeles";
/// 2026-12-03T17:00:00Z, an hour long, and the same hour a day later.
const STARTS: i64 = 1_796_317_200;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: before.into(),
        after: after.into(),
    }
}

fn guest(address: &str, role: Role) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role,
        response: Response::Accepted,
    }
}

/// A listed event with a CRLF description, the etag `e1` and two guests.
fn planning() -> RemoteEvent {
    RemoteEvent {
        etag: Some("e1".into()),
        body: Some("Line one\r\nLine two".into()),
        attendees: vec![
            guest("zoe@example.com", Role::Required),
            guest("adam@example.com", Role::Optional),
        ],
        ..timed_event("planning", STARTS, STARTS + HOUR)
    }
}

/// A change to every field the mock applies, and a meeting.
fn every_field() -> EventChanges {
    EventChanges {
        title: Some(text("Event planning", "Review")),
        place: Some(text("", "Room 7")),
        description: Some(text("Line one\r\nLine two", "")),
        times: Some(TimesChange {
            before: EventTimes::Timed {
                starts_at: STARTS,
                ends_at: STARTS + HOUR,
            },
            after: EventTimes::Timed {
                starts_at: STARTS + DAY,
                ends_at: STARTS + DAY + HOUR,
            },
        }),
        added: vec![Guest {
            address: "ana@example.com".into(),
            name: Some("Ana".into()),
            role: Role::Required,
        }],
        removed: vec!["ZOE@example.com".into()],
        role_changed: vec![RoleChange {
            address: "Adam@Example.com".into(),
            role: Role::Required,
        }],
        meeting: Some(MeetingKind::Meet),
    }
}

fn one(event: &str) -> EventTarget {
    target(event, None, ChangeScope::One)
}

#[tokio::test]
async fn an_own_calendar_can_meet_until_a_test_says_it_cannot() {
    let mock = MockCalendar::new();
    mock.seed_calendar(own_calendar(CALENDAR));
    let can_meet = |calendars: Vec<RemoteCalendar>| calendars[0].can_meet;
    assert!(can_meet(mock.calendars().await.unwrap()));
    mock.set_can_meet(CALENDAR, false);
    assert!(!can_meet(mock.calendars().await.unwrap()));
}

/// `planning` seeded, read, changed by `every_field`, and read again: the mock and both reads.
async fn updated_planning() -> (MockCalendar, FreshEvent, FreshEvent) {
    let mock = calendar();
    mock.seed_event(CALENDAR, planning());
    let fresh = mock.event(&one("planning")).await.unwrap();
    mock.update(&one("planning"), &every_field(), ZONE, &fresh)
        .await
        .unwrap();
    let after = mock.event(&one("planning")).await.unwrap();
    (mock, fresh, after)
}

#[tokio::test]
async fn a_read_gives_the_seeded_event_with_its_etag_and_no_json() {
    let (_, fresh, _) = updated_planning().await;

    assert_eq!(fresh.event, planning());
    assert_eq!(
        (fresh.etag.as_str(), &fresh.raw, fresh.has_meeting),
        ("e1", &Value::Null, false)
    );
}

#[tokio::test]
async fn the_reads_and_the_update_are_recorded_with_the_changes_whole() {
    let (mock, _, _) = updated_planning().await;

    assert_eq!(mock.reads(), [one("planning"), one("planning")]);
    let call = UpdateCall {
        target: one("planning"),
        changes: every_field(),
        zone: ZONE.into(),
        etag: "e1".into(),
    };
    assert_eq!(mock.updates(), [call]);
}

#[tokio::test]
async fn an_update_applies_every_field_moves_the_etag_on_and_marks_the_meeting() {
    let (_, _, after) = updated_planning().await;

    assert_eq!((after.etag.as_str(), after.has_meeting), ("e1+", true));
    let event = after.event;
    assert_eq!(
        (
            event.summary.as_str(),
            event.location.as_deref(),
            event.body
        ),
        ("Review", Some("Room 7"), None)
    );
    let at = |second: i64| Timestamp::from_second(second).unwrap();
    let moved = EventTime::Timed {
        start: at(STARTS + DAY),
        end: at(STARTS + DAY + HOUR),
        zone: Some(ZONE.into()),
    };
    assert_eq!(event.time, moved);
    let guests: Vec<(&str, Role)> = event
        .attendees
        .iter()
        .map(|a| (a.address.as_str(), a.role))
        .collect();
    assert_eq!(
        guests,
        [
            ("adam@example.com", Role::Required),
            ("ana@example.com", Role::Required)
        ]
    );
}

/// An occurrence of the series `weekly` starting at `start`, its etag named after `id`.
fn occurrence(id: &str, start: i64) -> RemoteEvent {
    RemoteEvent {
        series_remote: Some("weekly".into()),
        etag: Some(format!("{id}-tag")),
        ..timed_event(id, start, start + HOUR)
    }
}

/// The series `weekly`: its master, two occurrences, and `planning` beside them; the target of a
/// change to the whole series, read before `every_field` is sent to it. The mock and that read.
async fn updated_series() -> (MockCalendar, FreshEvent) {
    let mock = calendar();
    mock.seed_master(CALENDAR, series_master("weekly", STARTS, STARTS + HOUR));
    mock.seed_event(CALENDAR, occurrence("weekly-1", STARTS));
    mock.seed_event(CALENDAR, occurrence("weekly-2", STARTS + DAY));
    mock.seed_event(CALENDAR, planning());
    let series = target("weekly-1", Some("weekly"), ChangeScope::Series);
    let fresh = mock.event(&series).await.unwrap();
    mock.update(&series, &every_field(), ZONE, &fresh)
        .await
        .unwrap();
    (mock, fresh)
}

#[tokio::test]
async fn a_series_target_reads_its_master_and_its_update_changes_the_master_but_no_times() {
    let (mock, fresh) = updated_series().await;
    let series = target("weekly-1", Some("weekly"), ChangeScope::Series);

    assert_eq!(
        (fresh.event.remote_id.as_str(), fresh.etag.as_str()),
        ("weekly", "m1")
    );
    let master = mock.event(&series).await.unwrap();
    assert_eq!(
        (
            master.event.summary.as_str(),
            master.etag.as_str(),
            master.has_meeting
        ),
        ("Review", "m1+", true)
    );
    assert_eq!(
        master.event.time,
        series_master("weekly", STARTS, STARTS + HOUR).time
    );
}

#[tokio::test]
async fn a_series_update_changes_every_occurrence_but_not_their_times_and_no_other_event() {
    let (mock, _) = updated_series().await;

    let shown: Vec<(String, String, Option<String>)> = listed(&mock)
        .await
        .into_iter()
        .map(|e| (e.remote_id, e.summary, e.etag))
        .collect();
    let expect = |id: &str, title: &str, tag: &str| {
        (id.to_string(), title.to_string(), Some(tag.to_string()))
    };
    assert_eq!(
        shown,
        [
            expect("weekly-1", "Review", "weekly-1-tag+"),
            expect("weekly-2", "Review", "weekly-2-tag+"),
            expect("planning", "Event planning", "e1")
        ]
    );
    let times: Vec<EventTime> = listed(&mock)
        .await
        .into_iter()
        .take(2)
        .map(|e| e.time)
        .collect();
    assert_eq!(
        times,
        [
            occurrence("weekly-1", STARTS).time,
            occurrence("weekly-2", STARTS + DAY).time
        ]
    );
}

#[tokio::test]
async fn a_meeting_alone_on_a_series_changes_the_master_and_leaves_the_occurrences() {
    let mock = calendar();
    mock.seed_master(CALENDAR, series_master("weekly", STARTS, STARTS + HOUR));
    let first = RemoteEvent {
        series_remote: Some("weekly".into()),
        etag: Some("w1".into()),
        ..timed_event("weekly-1", STARTS, STARTS + HOUR)
    };
    mock.seed_event(CALENDAR, first.clone());
    let series = target("weekly-1", Some("weekly"), ChangeScope::Series);
    let meeting = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };

    let fresh = mock.event(&series).await.unwrap();
    mock.update(&series, &meeting, ZONE, &fresh).await.unwrap();

    let master = mock.event(&series).await.unwrap();
    assert_eq!((master.etag.as_str(), master.has_meeting), ("m1+", true));
    assert_eq!(listed(&mock).await, [first]);
}

#[tokio::test]
async fn a_series_with_no_master_and_a_missing_event_are_not_found_and_recorded() {
    let mock = calendar();
    mock.seed_event(
        CALENDAR,
        RemoteEvent {
            series_remote: Some("weekly".into()),
            ..planning()
        },
    );
    let series = target("planning", Some("weekly"), ChangeScope::Series);
    let fresh = mock.event(&one("planning")).await.unwrap();

    assert_eq!(mock.event(&series).await, Err(ProviderError::NotFound));
    assert_eq!(
        mock.update(&series, &every_field(), ZONE, &fresh).await,
        Err(ProviderError::NotFound)
    );
    assert_eq!(mock.event(&one("gone")).await, Err(ProviderError::NotFound));
    assert_eq!(
        mock.update(&one("gone"), &every_field(), ZONE, &fresh)
            .await,
        Err(ProviderError::NotFound)
    );

    assert_eq!(mock.reads(), [one("planning"), series.clone(), one("gone")]);
    let targets: Vec<EventTarget> = mock.updates().into_iter().map(|call| call.target).collect();
    assert_eq!(targets, [series, one("gone")]);
    assert_eq!(
        mock.event(&one("planning")).await.unwrap().etag,
        "e1",
        "nothing changed"
    );
}

#[tokio::test]
async fn queued_errors_fail_the_next_read_and_update_and_the_calls_are_still_recorded() {
    let mock = calendar();
    mock.seed_event(CALENDAR, planning());
    let fresh = mock.event(&one("planning")).await.unwrap();
    mock.fail_event(ProviderError::transient("busy"));
    mock.fail_update(ProviderError::Conflict);

    assert_eq!(
        mock.event(&one("planning")).await,
        Err(ProviderError::transient("busy"))
    );
    assert_eq!(
        mock.update(&one("planning"), &every_field(), ZONE, &fresh)
            .await,
        Err(ProviderError::Conflict)
    );

    assert_eq!(mock.reads().len(), 2);
    assert_eq!(mock.updates().len(), 1);
    assert_eq!(
        mock.event(&one("planning")).await.unwrap().etag,
        "e1",
        "the failed update changed nothing"
    );
}

#[tokio::test]
async fn an_event_with_no_etag_is_refused_and_a_link_or_a_pending_mark_is_a_meeting() {
    let mock = calendar();
    mock.seed_event(CALENDAR, timed_event("untagged", STARTS, STARTS + HOUR));
    let linked = RemoteEvent {
        join_url: Some("https://meet.example/abc".into()),
        ..planning()
    };
    mock.seed_event(CALENDAR, linked);
    mock.seed_event(
        CALENDAR,
        RemoteEvent {
            etag: Some("e2".into()),
            ..timed_event("marked", STARTS, STARTS + HOUR)
        },
    );
    mock.set_meeting_pending("marked");

    let words =
        "the mock calendar sent the event without its version tag, so Rail cannot change it";
    assert_eq!(
        mock.event(&one("untagged")).await,
        Err(ProviderError::permanent(words))
    );
    assert!(mock.event(&one("planning")).await.unwrap().has_meeting);
    assert!(mock.event(&one("marked")).await.unwrap().has_meeting);
}

#[tokio::test]
async fn a_cancelled_event_is_not_found_as_the_providers_read_it_and_the_read_is_recorded() {
    let mock = calendar();
    let cancelled = RemoteEvent {
        status: EventStatus::Cancelled,
        ..planning()
    };
    mock.seed_event(CALENDAR, cancelled);

    assert_eq!(
        mock.event(&one("planning")).await,
        Err(ProviderError::NotFound)
    );
    assert_eq!(mock.reads(), [one("planning")]);
}
