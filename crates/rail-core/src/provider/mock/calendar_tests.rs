//! The calendar mock plays a provider's calendar reads: pages, the window, a calendar it does
//! not have, injected failures and the record of calls.

use jiff::Timestamp;
use jiff::civil::date;

use super::MockProvider;
use super::calendar::{CalendarCall, MockCalendar, all_day_event, own_calendar, timed_event};
use crate::calendar::model::{CalendarWindow, RemoteEvent};
use crate::provider::calendar::CalendarProvider;
use crate::provider::{Provider, ProviderError};

const HOUR: i64 = 3_600;
const DAY: i64 = 24 * HOUR;

/// 2026-12-03T00:00:00Z: the start of the window the tests read.
fn midnight() -> i64 {
    "2026-12-03T00:00:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .as_second()
}

fn window(from: i64, to: i64) -> CalendarWindow {
    CalendarWindow {
        from: Timestamp::from_second(from).unwrap(),
        to: Timestamp::from_second(to).unwrap(),
    }
}

fn the_day() -> CalendarWindow {
    window(midnight(), midnight() + DAY)
}

fn ids(events: &[RemoteEvent]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event.remote_id.as_str())
        .collect()
}

/// A mock with the calendar "home" holding two events on the window's day.
fn home_with_two_events() -> MockCalendar {
    let mock = MockCalendar::new();
    mock.seed_calendar(own_calendar("home"));
    let start = midnight();
    mock.seed_event("home", timed_event("a", start + HOUR, start + 2 * HOUR));
    mock.seed_event("home", timed_event("b", start + 3 * HOUR, start + 4 * HOUR));
    mock
}

#[tokio::test]
async fn the_mock_lists_its_calendars_in_pages_and_records_the_call() {
    let mock = MockCalendar::new();
    mock.with(|state| state.page_size = 2);
    for remote in ["home", "work", "family"] {
        mock.seed_calendar(own_calendar(remote));
    }
    let calendars = mock.calendars().await.unwrap();
    let names: Vec<&str> = calendars.iter().map(|c| c.remote_id.as_str()).collect();
    assert_eq!(names, ["home", "work", "family"]);
    assert_eq!(mock.with(|state| state.pages_served), 2);
    assert_eq!(mock.calls(), [(CalendarCall::Calendars, None)]);
}

#[tokio::test]
async fn the_mock_returns_only_events_that_overlap_the_window() {
    let mock = MockCalendar::new();
    mock.seed_calendar(own_calendar("home"));
    let start = midnight();
    let events = [
        timed_event("ended-at-the-start", start - HOUR, start),
        timed_event("across-the-start", start - HOUR, start + HOUR),
        timed_event("inside", start + HOUR, start + 2 * HOUR),
        timed_event("starts-at-the-end", start + DAY, start + DAY + HOUR),
        all_day_event("yesterday", date(2026, 12, 2), date(2026, 12, 3)),
        all_day_event("today", date(2026, 12, 3), date(2026, 12, 4)),
    ];
    for event in events {
        mock.seed_event("home", event);
    }
    let read = mock.events("home", the_day()).await.unwrap();
    assert_eq!(ids(&read), ["across-the-start", "inside", "today"]);
    assert_eq!(
        mock.calls(),
        [(CalendarCall::Events("home".into()), Some(the_day()))]
    );
}

#[tokio::test]
async fn a_calendar_the_mock_does_not_have_is_not_found() {
    let mock = home_with_two_events();
    let read = mock.events("gone", the_day()).await;
    assert_eq!(read, Err(ProviderError::NotFound));
    assert_eq!(
        mock.calls(),
        [(CalendarCall::Events("gone".into()), Some(the_day()))]
    );
}

#[tokio::test]
async fn a_failure_on_a_later_page_fails_the_whole_read_once() {
    let mock = home_with_two_events();
    mock.with(|state| state.page_size = 1);
    let down = ProviderError::transient("the calendar server is down");
    mock.fail_after(CalendarCall::Events("home".into()), 1, down.clone());
    assert_eq!(mock.events("home", the_day()).await, Err(down));
    assert_eq!(mock.with(|state| state.pages_served), 1);
    let again = mock.events("home", the_day()).await.unwrap();
    assert_eq!(ids(&again), ["a", "b"]);
    assert_eq!(mock.with(|state| state.pages_served), 3);
    assert_eq!(mock.calls().len(), 2);
}

#[tokio::test]
async fn a_failure_for_one_calendar_leaves_the_list_and_the_others_readable() {
    let mock = home_with_two_events();
    mock.seed_calendar(own_calendar("work"));
    mock.fail_next(CalendarCall::Events("work".into()), ProviderError::NotFound);
    assert_eq!(mock.calendars().await.unwrap().len(), 2);
    assert_eq!(
        ids(&mock.events("home", the_day()).await.unwrap()),
        ["a", "b"]
    );
    assert_eq!(
        mock.events("work", the_day()).await,
        Err(ProviderError::NotFound)
    );
    assert_eq!(mock.events("work", the_day()).await, Ok(Vec::new()));
}

#[tokio::test]
async fn a_provider_hands_out_its_calendar_only_when_it_has_one() {
    assert!(MockProvider::new().calendar().is_none());
    let mock = home_with_two_events();
    let provider = MockProvider::new().with_calendar(mock.clone());
    let handed = provider.calendar().expect("the provider has a calendar");
    assert_eq!(handed.calendars().await.unwrap(), [own_calendar("home")]);
    assert_eq!(mock.calls(), [(CalendarCall::Calendars, None)]);
}
