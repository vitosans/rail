//! A new event and a deletion put the account's new outbox depth on the board before they
//! answer, and wake its calendar task. The calendar here answers each call only after
//! `SLOW_CALL`, so the task stays in its first pass and puts no depth of its own on the board.

use std::time::Duration;

use super::super::calendar_read_tests::{WORK, account};
use super::{Edits, create, create_request, delete, delete_request, edits_with, organized};
use crate::ops::{CalendarCreateRequest, CalendarDeleteRequest, CalendarQueueDepth, WriteScope};
use crate::provider::mock::MockProvider;
use crate::provider::mock::calendar::{MockCalendar, own_calendar};
use crate::sync::StatusBoard;
use crate::test_support::mock_factory;

/// How long the slow calendar takes to answer each call: longer than any test here runs.
const SLOW_CALL: Duration = Duration::from_secs(60);
/// How long a test waits for the calendar task to start its first pass.
const START_WAIT: Duration = Duration::from_secs(10);
/// How often a test looks at the board while it waits.
const LOOK_EVERY: Duration = Duration::from_millis(20);

/// The outbox depth the board shows for "work"; `None` before its calendar task reports.
fn depth(board: &StatusBoard) -> Option<CalendarQueueDepth> {
    let calendar = board.get(WORK).and_then(|status| status.calendar);
    calendar.map(|calendar| calendar.writes)
}

/// The depth of `queued` rows waiting and none sending or failed.
fn queued(queued: u64) -> CalendarQueueDepth {
    CalendarQueueDepth {
        queued,
        sending: 0,
        failed: 0,
    }
}

/// A daemon whose account "work" holds the stand-up on its calendar `primary`, returned once
/// its calendar task is in its first pass; the board, and the calendar's and event's ids.
async fn held_in_a_pass() -> (Edits, StatusBoard, (i64, i64)) {
    let calendar = MockCalendar::new();
    calendar.seed_calendar(own_calendar("primary"));
    calendar.with(|book| book.delay = SLOW_CALL);
    let factory = mock_factory(&MockProvider::new().with_calendar(calendar));
    let (d, board, held) = edits_with(&[account("work", WORK, true)], factory, |s| {
        let work = s.account("work");
        let calendar = s.calendars(work, vec![own_calendar("primary")])[0];
        (calendar, s.events(calendar, vec![organized("standup")])[0])
    })
    .await;
    let started = || {
        let calendar = board.get(WORK).and_then(|status| status.calendar);
        calendar.is_some_and(|calendar| calendar.pass_running)
    };
    tokio::time::timeout(START_WAIT, async {
        while !started() {
            tokio::time::sleep(LOOK_EVERY).await;
        }
    })
    .await
    .expect("the calendar task started its first pass");
    (d, board, held)
}

#[tokio::test]
async fn a_new_event_puts_the_new_depth_on_the_board_before_it_answers() {
    let (d, board, (calendar, _)) = held_in_a_pass().await;
    assert_eq!(depth(&board), Some(queued(0)), "the task's own depth");
    let request = CalendarCreateRequest {
        grace: true,
        ..create_request(calendar, "tok-1")
    };

    let answer = create(&d.client, &request).await;

    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(depth(&board), Some(queued(1)), "queued");
}

#[tokio::test]
async fn a_deletion_puts_the_new_depth_on_the_board_before_it_answers() {
    let (d, board, (_, event)) = held_in_a_pass().await;
    assert_eq!(depth(&board), Some(queued(0)), "the task's own depth");
    let request = CalendarDeleteRequest {
        grace: true,
        ..delete_request(event, WriteScope::One, "tok-1")
    };

    let answer = delete(&d.client, &request).await;

    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(depth(&board), Some(queued(1)), "queued");
}
