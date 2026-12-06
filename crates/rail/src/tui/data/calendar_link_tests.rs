//! The scripted calendar daemon's queue: `calendar.writes` answers the set changes or its own
//! failure until that is cleared, `calendar.retry` answers the set answer once and then a retry
//! that succeeds, both are recorded as calls, and their answers' `Debug` names only the outcome.

use std::sync::Arc;

use rail_core::calendar::model::Answer;
use rail_core::ops::{
    CalendarRetryResponse, CalendarWriteResponse, OpError, QueuedWrite, RespondOutcome, RowToken,
    Untrusted, WriteKind, WriteScope, WriteState,
};
use tokio::sync::mpsc;

use super::{
    CalendarEvent, CalendarLink, EventWriteAnswer, FakeCalendar, FakeCalendarCall, MailAnswer,
    SentAnswer,
};
use crate::tui::app::{Effect, TaskResult, TaskSink};
use crate::tui::data::MailEvent;

/// The answer the job behind `effect` sends.
async fn answer(effect: Effect) -> CalendarEvent {
    let Effect::Spawn(job) = effect else {
        panic!("a job");
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    job(TaskSink::new(tx, 0)).await;
    match rx.try_recv().expect("an answer").1 {
        TaskResult::Calendar(event) => event,
        _ => panic!("a calendar answer"),
    }
}

fn token(row: i64) -> RowToken {
    RowToken {
        row,
        client_token: format!("t{row}"),
    }
}

/// A failed answer to work's invitation "Budget sync", as `calendar.writes` lists it.
fn failed(row: i64) -> QueuedWrite {
    QueuedWrite {
        row: token(row),
        account: "work".into(),
        kind: WriteKind::Respond,
        state: WriteState::Failed,
        scope: WriteScope::One,
        label: Untrusted::new("Budget sync".into()),
        starts: None,
        attempts: 1,
        not_before: 0,
        expires_at: 0,
        last_error: Some(Untrusted::new("Google Calendar refused the request".into())),
        answer: Some(Answer::Accepted),
        editable: false,
    }
}

fn calls(fake: &FakeCalendar) -> Vec<FakeCalendarCall> {
    fake.calls.lock().unwrap().clone()
}

#[tokio::test]
async fn writes_answers_the_set_changes_and_is_recorded_for_every_account() {
    let fake = Arc::new(FakeCalendar::default());
    let link = CalendarLink::fake(fake.clone());
    fake.set_writes(vec![failed(1), failed(2)], true);
    let CalendarEvent::Writes { result } = answer(link.writes()).await else {
        panic!("a writes answer");
    };
    let got = result.expect("the set changes");
    assert_eq!(got.writes, [failed(1), failed(2)]);
    assert!(got.truncated);
    assert_eq!(calls(&fake), [FakeCalendarCall::Writes { account: None }]);
}

#[tokio::test]
async fn a_writes_failure_answers_every_later_read_until_it_is_cleared() {
    let fake = Arc::new(FakeCalendar::default());
    let link = CalendarLink::fake(fake.clone());
    fake.set_writes(vec![failed(1)], false);
    fake.fail_writes(Some("the store is busy"));
    fake.fail_reads("reads fail on their own");
    for _ in 0..2 {
        let CalendarEvent::Writes { result } = answer(link.writes()).await else {
            panic!("a writes answer");
        };
        assert_eq!(result.unwrap_err().message, "the store is busy");
    }
    fake.fail_writes(None);
    let CalendarEvent::Writes { result } = answer(link.writes()).await else {
        panic!("a writes answer");
    };
    assert_eq!(result.expect("answered again").writes, [failed(1)]);
    assert_eq!(calls(&fake).len(), 3, "every ask is recorded");
}

#[tokio::test]
async fn writes_are_answered_while_reads_are_held() {
    let fake = Arc::new(FakeCalendar::default());
    let link = CalendarLink::fake(fake.clone());
    fake.hold_reads();
    fake.set_writes(vec![failed(4)], false);
    let CalendarEvent::Writes { result } = answer(link.writes()).await else {
        panic!("a writes answer");
    };
    assert_eq!(result.unwrap().writes, [failed(4)]);
    assert!(fake.reads.lock().unwrap().is_empty(), "not a read");
}

#[tokio::test]
async fn retry_answers_the_set_answer_once_then_a_retry_that_succeeds() {
    let fake = Arc::new(FakeCalendar::default());
    let link = CalendarLink::fake(fake.clone());
    *fake.retry.lock().unwrap() = Some(Err(OpError::internal("the daemon is busy")));
    let CalendarEvent::Retried { row, result } = answer(link.retry(token(3))).await else {
        panic!("a retry answer");
    };
    assert_eq!(row, 3);
    assert_eq!(result.unwrap_err().message, "the daemon is busy");
    *fake.retry.lock().unwrap() = Some(Ok(CalendarRetryResponse { retried: false }));
    let CalendarEvent::Retried { result, .. } = answer(link.retry(token(3))).await else {
        panic!("a retry answer");
    };
    assert!(!result.unwrap().retried);
    let CalendarEvent::Retried { row, result } = answer(link.retry(token(5))).await else {
        panic!("a retry answer");
    };
    assert_eq!((row, result.unwrap().retried), (5, true), "the default");
    assert_eq!(
        calls(&fake),
        [
            FakeCalendarCall::Retry { row: token(3) },
            FakeCalendarCall::Retry { row: token(3) },
            FakeCalendarCall::Retry { row: token(5) },
        ]
    );
}

#[test]
fn the_queues_answers_debug_only_their_outcome() {
    let writes = CalendarEvent::Writes {
        result: Ok(rail_core::ops::CalendarWritesResponse {
            writes: vec![failed(1)],
            truncated: false,
        }),
    };
    let shown = format!("{writes:?}");
    assert_eq!(shown, "Writes { ok: true }");
    let retried = CalendarEvent::Retried {
        row: 7,
        result: Err(OpError::internal("refused")),
    };
    assert_eq!(format!("{retried:?}"), "Retried { ok: false }");
}

#[test]
fn mails_answers_debug_only_their_outcome_also_inside_a_mail_event() {
    let sent = SentAnswer {
        answer: Answer::Accepted,
        series: false,
        noted: true,
    };
    let responded = MailAnswer::Responded {
        seq: 4,
        sent,
        result: Ok(RespondOutcome::Already),
    };
    assert_eq!(format!("{responded:?}"), "Responded { ok: true }");
    let undone = MailAnswer::Undone {
        seq: 4,
        result: Err(OpError::internal("refused")),
    };
    assert_eq!(format!("{undone:?}"), "Undone { ok: false }");
    let inner = format!("{undone:?}");
    assert_eq!(format!("{:?}", MailEvent::Calendar(undone)), inner);
}

#[test]
fn a_created_answer_debugs_its_number_and_outcome_but_not_its_token() {
    let row = RowToken {
        row: 7,
        client_token: "secret-token".into(),
    };
    let result = Ok(CalendarWriteResponse { row });
    let created = CalendarEvent::EventWrite(EventWriteAnswer::Created { seq: 3, result });
    assert_eq!(format!("{created:?}"), "Created { seq: 3, ok: true }");
    let result = Err(OpError::internal("refused"));
    let refused = CalendarEvent::EventWrite(EventWriteAnswer::Created { seq: 3, result });
    assert_eq!(format!("{refused:?}"), "Created { seq: 3, ok: false }");
}
