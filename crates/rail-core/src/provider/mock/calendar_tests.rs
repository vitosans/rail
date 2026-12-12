//! The calendar mock plays a provider's calendar reads: pages, the window, a calendar it does
//! not have, injected failures and the record of calls. It records answers to invitations,
//! fails them on request, and shows a sent answer on the next read.

use std::time::Duration;

use jiff::Timestamp;
use jiff::civil::date;

use super::MockProvider;
use super::calendar::{
    CalendarCall, MockCalendar, RespondCall, all_day_event, own_calendar, timed_event,
};
use crate::calendar::change::ChangeScope;
use crate::calendar::model::{Answer, CalendarWindow, RemoteEvent, Response};
use crate::provider::calendar::{CalendarProvider, EventTarget};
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

/// The occurrence `remote` of the calendar "home", answered on its own.
fn occurrence(remote: &str) -> EventTarget {
    EventTarget {
        calendar_remote: "home".into(),
        event_remote: remote.into(),
        series_remote: None,
        scope: ChangeScope::One,
    }
}

/// The user's answer to each event of the day in "home", in the order they were seeded.
async fn answers(mock: &MockCalendar) -> Vec<Response> {
    let events = mock.events("home", the_day()).await.unwrap();
    events.iter().map(|event| event.my_response).collect()
}

#[tokio::test]
async fn a_respond_call_is_recorded_and_its_answer_shows_on_the_next_read() {
    let mock = home_with_two_events();
    let note = "Away \"that\" week";
    let sent = mock
        .respond(&occurrence("a"), Answer::Declined, Some(note), true, false)
        .await;
    assert_eq!(sent, Ok(()));
    let call = RespondCall {
        target: occurrence("a"),
        answer: Answer::Declined,
        comment: Some(note.to_string()),
        notify: true,
        check_first: false,
    };
    assert_eq!(mock.responds(), [call]);
    assert_eq!(
        answers(&mock).await,
        [Response::Declined, Response::Accepted]
    );
}

#[tokio::test]
async fn a_queued_respond_error_is_returned_once_and_leaves_the_reads_alone() {
    let mock = home_with_two_events();
    let busy = ProviderError::transient("the calendar server is busy");
    mock.fail_respond(busy.clone());
    let target = occurrence("a");
    let first = mock
        .respond(&target, Answer::Tentative, None, false, false)
        .await;
    assert_eq!(first, Err(busy));
    assert_eq!(
        answers(&mock).await,
        [Response::Accepted, Response::Accepted],
        "a failed call answers nothing, and the read is not failed"
    );
    let second = mock
        .respond(&target, Answer::Tentative, None, false, false)
        .await;
    assert_eq!(second, Ok(()));
    assert_eq!(
        answers(&mock).await,
        [Response::Tentative, Response::Accepted]
    );
    assert_eq!(mock.responds().len(), 2, "the failed call is recorded too");
}

#[tokio::test]
async fn a_series_answer_shows_on_every_occurrence_of_the_series() {
    let mock = MockCalendar::new();
    mock.seed_calendar(own_calendar("home"));
    let start = midnight();
    for (remote, series) in [
        ("s_1", Some("s")),
        ("lone", None),
        ("s_2", Some("s")),
        ("t_1", Some("t")),
    ] {
        let event = RemoteEvent {
            series_remote: series.map(str::to_string),
            ..timed_event(remote, start + HOUR, start + 2 * HOUR)
        };
        mock.seed_event("home", event);
    }
    let series = EventTarget {
        series_remote: Some("s".into()),
        scope: ChangeScope::Series,
        ..occurrence("s_2")
    };
    let sent = mock
        .respond(&series, Answer::Tentative, None, true, false)
        .await;
    assert_eq!(sent, Ok(()));
    let (tentative, accepted) = (Response::Tentative, Response::Accepted);
    assert_eq!(
        answers(&mock).await,
        [tentative, accepted, tentative, accepted]
    );
}

#[tokio::test]
async fn a_respond_to_what_the_mock_lacks_or_to_a_series_with_no_id_fails_and_is_recorded() {
    let mock = home_with_two_events();
    let unknown_event = occurrence("zz");
    let unknown_calendar = EventTarget {
        calendar_remote: "work".into(),
        ..occurrence("a")
    };
    let no_series = EventTarget {
        scope: ChangeScope::Series,
        ..occurrence("a")
    };
    for target in [&unknown_event, &unknown_calendar] {
        let sent = mock
            .respond(target, Answer::Declined, None, true, false)
            .await;
        assert_eq!(sent, Err(ProviderError::NotFound), "{target:?}");
    }
    let sent = mock
        .respond(&no_series, Answer::Declined, None, true, false)
        .await;
    assert!(
        matches!(sent, Err(ProviderError::Permanent { .. })),
        "{sent:?}"
    );
    assert_eq!(mock.responds().len(), 3);
    assert_eq!(
        answers(&mock).await,
        [Response::Accepted, Response::Accepted]
    );
}

#[tokio::test(start_paused = true)]
async fn a_respond_call_takes_the_books_time_and_counts_as_under_way() {
    let mock = home_with_two_events();
    mock.with(|book| book.delay = Duration::from_secs(1));
    let (event_a, event_b) = (occurrence("a"), occurrence("b"));
    let started = tokio::time::Instant::now();
    let (first, second) = tokio::join!(
        mock.respond(&event_a, Answer::Declined, None, true, false),
        mock.respond(&event_b, Answer::Declined, None, true, false),
    );
    assert_eq!((first, second), (Ok(()), Ok(())));
    assert!(started.elapsed() >= Duration::from_secs(1));
    let flights = mock.with(|book| (book.in_flight, book.max_in_flight));
    assert_eq!(flights, (0, 2));
}

#[tokio::test]
async fn a_queued_respond_error_waits_for_a_respond_and_fails_no_read() {
    let mock = home_with_two_events();
    let busy = ProviderError::transient("the calendar server is busy");
    mock.fail_respond(busy.clone());

    assert_eq!(mock.calendars().await, Ok(vec![own_calendar("home")]));
    let read = mock.events("home", the_day()).await;
    assert_eq!(read.as_deref().map(ids), Ok(vec!["a", "b"]));

    let sent = mock
        .respond(&occurrence("a"), Answer::Accepted, None, true, false)
        .await;
    assert_eq!(sent, Err(busy));
}

#[tokio::test]
async fn a_queued_read_failure_waits_for_a_read_and_fails_no_respond() {
    let mock = home_with_two_events();
    let down = ProviderError::transient("the calendar server is down");
    mock.fail_next(CalendarCall::Events("home".into()), down.clone());

    let sent = mock
        .respond(&occurrence("a"), Answer::Declined, None, true, false)
        .await;
    assert_eq!(sent, Ok(()));

    assert_eq!(mock.events("home", the_day()).await, Err(down));
    assert_eq!(
        answers(&mock).await,
        [Response::Declined, Response::Accepted]
    );
}

#[tokio::test]
async fn queued_respond_errors_come_back_in_the_order_they_were_queued() {
    let mock = home_with_two_events();
    let busy = ProviderError::transient("the calendar server is busy");
    let refused = ProviderError::permanent("the calendar refused the answer");
    mock.fail_respond(busy.clone());
    mock.fail_respond(refused.clone());
    let target = occurrence("a");

    let first = mock
        .respond(&target, Answer::Accepted, None, true, false)
        .await;
    let second = mock
        .respond(&target, Answer::Accepted, None, true, false)
        .await;
    let third = mock
        .respond(&target, Answer::Accepted, None, true, false)
        .await;

    assert_eq!((first, second, third), (Err(busy), Err(refused), Ok(())));
}

#[tokio::test]
async fn a_send_that_may_be_a_repeat_is_recorded_as_one_and_answered_as_any_other() {
    let mock = home_with_two_events();

    let sent = mock
        .respond(&occurrence("b"), Answer::Declined, None, true, true)
        .await;

    assert_eq!(sent, Ok(()));
    let call = RespondCall {
        target: occurrence("b"),
        answer: Answer::Declined,
        comment: None,
        notify: true,
        check_first: true,
    };
    assert_eq!(mock.responds(), [call]);
    assert_eq!(
        answers(&mock).await,
        [Response::Accepted, Response::Declined]
    );
}

#[tokio::test]
async fn each_respond_records_how_many_reads_came_before_it() {
    let mock = home_with_two_events();

    let (a, b) = (occurrence("a"), occurrence("b"));
    let first = mock.respond(&a, Answer::Declined, None, true, false).await;
    mock.calendars().await.unwrap();
    mock.events("home", the_day()).await.unwrap();
    let second = mock.respond(&b, Answer::Declined, None, true, false).await;

    assert_eq!((first, second), (Ok(()), Ok(())));

    assert_eq!(mock.respond_marks(), [0, 2]);
    assert_eq!(mock.calls().len(), 2, "a respond is not recorded as a read");
}

#[tokio::test]
async fn a_tentative_answer_with_no_note_that_tells_no_one_is_recorded_as_sent() {
    let mock = home_with_two_events();

    let sent = mock
        .respond(&occurrence("b"), Answer::Tentative, None, false, false)
        .await;

    assert_eq!(sent, Ok(()));
    let call = RespondCall {
        target: occurrence("b"),
        answer: Answer::Tentative,
        comment: None,
        notify: false,
        check_first: false,
    };
    assert_eq!(mock.responds(), [call]);
}

#[tokio::test]
async fn an_event_held_under_a_calendar_the_mock_does_not_list_cannot_be_answered() {
    let mock = home_with_two_events();
    let start = midnight();
    mock.seed_event("unlisted", timed_event("u", start + HOUR, start + 2 * HOUR));
    let unlisted = EventTarget {
        calendar_remote: "unlisted".into(),
        ..occurrence("u")
    };

    let sent = mock
        .respond(&unlisted, Answer::Declined, None, true, false)
        .await;

    assert_eq!(sent, Err(ProviderError::NotFound));
    let kept = mock.with(|book| book.events["unlisted"][0].my_response);
    assert_eq!(kept, Response::Accepted);
}
