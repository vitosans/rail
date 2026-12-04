//! The calendar mock's writes: a create seeds what a provider would list, a lookup by create
//! key finds it until it is deleted, queued answers and errors win, and deletes remove events
//! and series masters as the real providers address them.

use jiff::Timestamp;

use super::calendar::{MockCalendar, own_calendar, timed_event};
use super::calendar_edit::{CreateCall, LookupCall, series_master};
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventDraft, EventTimes, Guest, Repeat, RepeatEnd, RepeatEvery};
use crate::calendar::model::{Attendee, CalendarWindow, EventTime, RemoteEvent, Response, Role};
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, Created, EventTarget, KeyLookup};

const CALENDAR: &str = "c1";
const KEY: &str = "0123456789abcdefghijklmnop";
const ZONE: &str = "America/Los_Angeles";
/// 2026-12-03T17:00:00Z, an hour long.
const STARTS: i64 = 1_796_317_200;
const ENDS: i64 = STARTS + 3_600;

/// A calendar the mock has, with nothing in it.
pub(super) fn calendar() -> MockCalendar {
    let mock = MockCalendar::new();
    mock.seed_calendar(own_calendar(CALENDAR));
    mock
}

/// A new event with a place, a description and a guest, from `STARTS` to `ENDS`.
pub(super) fn planning() -> EventDraft {
    EventDraft {
        title: "Planning".into(),
        place: "Room 4".into(),
        times: EventTimes::Timed {
            starts_at: STARTS,
            ends_at: ENDS,
        },
        description: "Bring the numbers".into(),
        guests: vec![Guest {
            address: "ana@example.com".into(),
            name: Some("Ana Ruiz".into()),
            role: Role::Optional,
        }],
        meeting: None,
        repeat: None,
    }
}

pub(super) fn weekly() -> EventDraft {
    EventDraft {
        repeat: Some(Repeat {
            every: RepeatEvery::Weekly,
            end: RepeatEnd::Never,
        }),
        ..planning()
    }
}

pub(super) fn target(event: &str, series: Option<&str>, scope: ChangeScope) -> EventTarget {
    EventTarget {
        calendar_remote: CALENDAR.into(),
        event_remote: event.into(),
        series_remote: series.map(str::to_string),
        scope,
    }
}

/// Every event a read of the calendar lists, around `STARTS`.
pub(super) async fn listed(mock: &MockCalendar) -> Vec<RemoteEvent> {
    let window = CalendarWindow {
        from: Timestamp::from_second(STARTS - 86_400).unwrap(),
        to: Timestamp::from_second(ENDS + 86_400).unwrap(),
    };
    mock.events(CALENDAR, window).await.unwrap()
}

fn ids(events: &[RemoteEvent]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event.remote_id.as_str())
        .collect()
}

#[tokio::test]
async fn a_create_records_the_call_and_seeds_one_listed_event_with_the_draft_s_fields() {
    let mock = calendar();

    let made = mock.create(CALENDAR, &planning(), ZONE, KEY).await;

    assert_eq!(made, Ok(Created::Made(Some("created-1".into()))));
    let call = CreateCall {
        calendar_remote: CALENDAR.into(),
        draft: planning(),
        zone: ZONE.into(),
        key: KEY.into(),
    };
    assert_eq!(mock.creates(), [call]);
    let events = listed(&mock).await;
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.remote_id, "created-1");
    assert_eq!(event.series_remote, None);
    assert_eq!(event.summary, "Planning");
    assert_eq!(event.location.as_deref(), Some("Room 4"));
    assert_eq!(event.body.as_deref(), Some("Bring the numbers"));
    assert_eq!(event.etag.as_deref(), Some("e0"));
    assert_eq!(event.my_response, Response::Organizer);
    let start = Timestamp::from_second(STARTS).unwrap();
    let end = Timestamp::from_second(ENDS).unwrap();
    assert_eq!(
        event.time,
        EventTime::Timed {
            start,
            end,
            zone: Some(ZONE.into())
        }
    );
    let guest = Attendee {
        address: "ana@example.com".into(),
        name: Some("Ana Ruiz".into()),
        role: Role::Optional,
        response: Response::NeedsAction,
    };
    assert_eq!(event.attendees, [guest]);
}

#[tokio::test]
async fn an_empty_place_and_description_are_seeded_as_none_and_ids_count_up() {
    let mock = calendar();
    let bare = EventDraft {
        place: String::new(),
        description: String::new(),
        ..planning()
    };

    mock.create(CALENDAR, &bare, ZONE, KEY).await.unwrap();
    let second = mock
        .create(CALENDAR, &bare, ZONE, "abcdefghijklmnop0123456789")
        .await;

    assert_eq!(second, Ok(Created::Made(Some("created-2".into()))));
    let events = listed(&mock).await;
    assert_eq!(
        (events[0].location.clone(), events[0].body.clone()),
        (None, None)
    );
}

#[tokio::test]
async fn a_repeating_create_seeds_a_master_and_its_first_occurrence() {
    let mock = calendar();

    let made = mock.create(CALENDAR, &weekly(), ZONE, KEY).await;

    assert_eq!(made, Ok(Created::Made(Some("created-1".into()))));
    let events = listed(&mock).await;
    assert_eq!(ids(&events), ["created-1-1"]);
    assert_eq!(events[0].series_remote.as_deref(), Some("created-1"));
    let masters = mock.masters(CALENDAR);
    assert_eq!(ids(&masters), ["created-1"]);
    assert_eq!(masters[0].series_remote, None);
    assert_eq!(masters[0].summary, "Planning");
    let found = mock.created(CALENDAR, KEY).await;
    assert_eq!(found, Ok(KeyLookup::Live("created-1".into())));
}

#[tokio::test]
async fn set_created_id_names_only_the_next_made_event() {
    let mock = calendar();
    mock.set_created_id("AAMkADnew=");

    let made = mock.create(CALENDAR, &planning(), ZONE, KEY).await;
    let next = mock.create(CALENDAR, &planning(), ZONE, KEY).await;

    assert_eq!(made, Ok(Created::Made(Some("AAMkADnew=".into()))));
    assert_eq!(next, Ok(Created::Made(Some("created-2".into()))));
    assert_eq!(ids(&listed(&mock).await), ["AAMkADnew=", "created-2"]);
}

#[tokio::test]
async fn a_queued_create_answer_is_returned_once_and_seeds_nothing() {
    let mock = calendar();
    mock.queue_create(Created::Gone);

    assert_eq!(
        mock.create(CALENDAR, &planning(), ZONE, KEY).await,
        Ok(Created::Gone)
    );
    assert_eq!(listed(&mock).await.len(), 0);
    assert_eq!(mock.created(CALENDAR, KEY).await, Ok(KeyLookup::Absent));

    let made = mock.create(CALENDAR, &planning(), ZONE, KEY).await;
    assert_eq!(made, Ok(Created::Made(Some("created-1".into()))));
    assert_eq!(mock.creates().len(), 2);
}

#[tokio::test]
async fn a_queued_create_failure_comes_first_and_seeds_nothing() {
    let mock = calendar();
    mock.queue_create(Created::Made(None));
    mock.fail_create(ProviderError::transient("busy"));

    let failed = mock.create(CALENDAR, &planning(), ZONE, KEY).await;
    assert_eq!(failed, Err(ProviderError::transient("busy")));
    assert_eq!(
        mock.create(CALENDAR, &planning(), ZONE, KEY).await,
        Ok(Created::Made(None))
    );
    assert_eq!(listed(&mock).await.len(), 0);
}

#[tokio::test]
async fn created_answers_live_after_a_create_and_absent_once_its_event_is_deleted() {
    let mock = calendar();
    assert_eq!(mock.created(CALENDAR, KEY).await, Ok(KeyLookup::Absent));

    mock.create(CALENDAR, &planning(), ZONE, KEY).await.unwrap();
    assert_eq!(
        mock.created(CALENDAR, KEY).await,
        Ok(KeyLookup::Live("created-1".into()))
    );

    mock.delete(&target("created-1", None, ChangeScope::One))
        .await
        .unwrap();
    assert_eq!(mock.created(CALENDAR, KEY).await, Ok(KeyLookup::Absent));
    let call = LookupCall {
        calendar_remote: CALENDAR.into(),
        key: KEY.into(),
    };
    assert_eq!(mock.lookups(), [call.clone(), call.clone(), call]);
}

#[tokio::test]
async fn a_set_lookup_answer_wins_over_what_was_made_or_not() {
    let mock = calendar();
    mock.create(CALENDAR, &planning(), ZONE, KEY).await.unwrap();
    mock.set_lookup(KEY, KeyLookup::Gone);
    mock.set_lookup("nothing-made", KeyLookup::Live("AAMkADelse=".into()));

    assert_eq!(mock.created(CALENDAR, KEY).await, Ok(KeyLookup::Gone));
    let other = mock.created(CALENDAR, "nothing-made").await;
    assert_eq!(other, Ok(KeyLookup::Live("AAMkADelse=".into())));
}

#[tokio::test]
async fn a_queued_lookup_failure_fails_the_next_lookup_only() {
    let mock = calendar();
    mock.fail_created(ProviderError::NeedsAuth { detail: None });

    let failed = mock.created(CALENDAR, KEY).await;
    assert_eq!(failed, Err(ProviderError::NeedsAuth { detail: None }));
    assert_eq!(mock.created(CALENDAR, KEY).await, Ok(KeyLookup::Absent));
}

/// The listed event `id`, an occurrence of `series` when it names one.
fn occurrence(id: &str, series: Option<&str>) -> RemoteEvent {
    RemoteEvent {
        series_remote: series.map(str::to_string),
        ..timed_event(id, STARTS, ENDS)
    }
}

#[tokio::test]
async fn a_one_delete_removes_only_that_occurrence_and_a_second_gives_not_found() {
    let mock = calendar();
    mock.seed_event(CALENDAR, occurrence("s1-1", Some("s1")));
    mock.seed_event(CALENDAR, occurrence("s1-2", Some("s1")));
    let one = target("s1-1", Some("s1"), ChangeScope::One);

    assert_eq!(mock.delete(&one).await, Ok(()));
    assert_eq!(ids(&listed(&mock).await), ["s1-2"]);
    assert_eq!(mock.delete(&one).await, Err(ProviderError::NotFound));
    assert_eq!(mock.deletes(), [one.clone(), one]);
}

#[tokio::test]
async fn a_series_delete_removes_the_master_and_every_occurrence_and_leaves_other_events() {
    let mock = calendar();
    mock.seed_master(CALENDAR, series_master("s1", STARTS, ENDS));
    for (id, series) in [
        ("s1-1", Some("s1")),
        ("s1-2", Some("s1")),
        ("e9", None),
        ("t1-1", Some("t1")),
    ] {
        mock.seed_event(CALENDAR, occurrence(id, series));
    }

    let series = target("s1-2", Some("s1"), ChangeScope::Series);
    assert_eq!(mock.delete(&series).await, Ok(()));

    assert_eq!(ids(&listed(&mock).await), ["e9", "t1-1"]);
    assert_eq!(mock.masters(CALENDAR).len(), 0);
    assert_eq!(mock.deletes(), [series]);
}

#[tokio::test]
async fn a_series_delete_needs_occurrences_or_a_master_and_with_neither_is_not_found() {
    let mock = calendar();
    mock.seed_event(CALENDAR, occurrence("s1-1", Some("s1")));
    let series = target("s1-1", Some("s1"), ChangeScope::Series);

    assert_eq!(mock.delete(&series).await, Ok(()));
    assert_eq!(listed(&mock).await.len(), 0);
    assert_eq!(mock.delete(&series).await, Err(ProviderError::NotFound));
    mock.seed_master(CALENDAR, series_master("s1", STARTS, ENDS));
    assert_eq!(mock.delete(&series).await, Ok(()));
    assert_eq!(mock.masters(CALENDAR).len(), 0);
}

#[tokio::test]
async fn a_queued_delete_failure_fails_the_next_delete_and_removes_nothing() {
    let mock = calendar();
    mock.seed_event(CALENDAR, timed_event("e1", STARTS, ENDS));
    mock.fail_delete(ProviderError::transient("busy"));
    let one = target("e1", None, ChangeScope::One);

    assert_eq!(
        mock.delete(&one).await,
        Err(ProviderError::transient("busy"))
    );
    assert_eq!(ids(&listed(&mock).await), ["e1"]);
    assert_eq!(mock.delete(&one).await, Ok(()));
}

#[tokio::test]
async fn a_series_master_is_a_timed_event_with_no_series_and_etag_m1_that_no_read_lists() {
    let mock = calendar();
    mock.seed_master(CALENDAR, series_master("s1", STARTS, ENDS));
    assert_eq!(listed(&mock).await.len(), 0);
    assert_eq!(ids(&mock.masters(CALENDAR)), ["s1"]);

    let master = series_master("s1", STARTS, ENDS);
    assert_eq!(master.remote_id, "s1");
    assert_eq!(master.series_remote, None);
    assert_eq!(master.etag.as_deref(), Some("m1"));
    let start = Timestamp::from_second(STARTS).unwrap();
    let end = Timestamp::from_second(ENDS).unwrap();
    assert_eq!(
        master.time,
        EventTime::Timed {
            start,
            end,
            zone: None
        }
    );
}
