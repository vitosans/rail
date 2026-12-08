//! The scripted calendar daemon's queue: `calendar.writes` answers the set changes or its own
//! failure until that is cleared, `calendar.retry` answers the set answer once and then a retry
//! that succeeds, both are recorded as calls, and their answers' `Debug` names only the outcome.

use std::sync::Arc;

use jiff::civil::date;
use rail_core::calendar::model::{Answer, EventStatus, Response};
use rail_core::ops::{
    CalendarChangeResponse, CalendarDeleteRequest, CalendarRetryResponse, CalendarUndoResponse,
    CalendarUpdateRequest, CalendarWriteResponse, DayNoteLine, EventChanges, EventDetail,
    EventSummary, EventWhen, NoteBody, NoteSetOutcome, NoteSetReply, NotesReply, OpError,
    QueuedWrite, RespondOutcome, RowToken, Untrusted, WriteKind, WriteScope, WriteState,
};
use tokio::sync::mpsc;

use super::{
    CalendarEvent, CalendarLink, EventWriteAnswer, FakeCalendar, FakeCalendarCall, MailAnswer,
    NoteEvent, SentAnswer,
};
use crate::tui::app::{Effect, TaskResult, TaskSink};
use crate::tui::data::{FakeWriteCall, MailEvent};

/// An event write's answer, or a read's: its name, its number and its error.
type Sent = (&'static str, u64, Option<OpError>);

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

/// A stored event whose title, place and description hold `secret`.
fn secret_detail(secret: &str) -> EventDetail {
    let event = EventSummary {
        id: 30,
        calendar_id: 1,
        summary: secret.to_string().into(),
        location: Some(secret.to_string().into()),
        when: EventWhen::AllDay {
            start_date: "2025-10-10".into(),
            end_date: "2025-10-11".into(),
        },
        status: EventStatus::Confirmed,
        my_response: Response::Organizer,
        organizer: None,
        join_url: None,
        recurring: false,
        write: None,
    };
    EventDetail {
        event,
        body: Some(secret.to_string().into()),
        body_cut: false,
        attendees: Vec::new(),
        attendees_left_out: 0,
        etag: None,
    }
}

/// A queued write's answer, its row's token `secret-token`.
fn written() -> CalendarWriteResponse {
    let row = RowToken {
        row: 7,
        client_token: "secret-token".into(),
    };
    CalendarWriteResponse { row }
}

/// A failed change read back, its text `secret-token`.
fn secret_change() -> CalendarChangeResponse {
    CalendarChangeResponse {
        kind: WriteKind::Update,
        state: WriteState::Failed,
        calendar: 1,
        event: Some(30),
        scope: WriteScope::One,
        text: Some("secret-token".into()),
        changes: None,
    }
}

#[test]
fn every_other_change_answer_debugs_its_name_number_and_outcome_alone() {
    fn refused<T>() -> Result<T, OpError> {
        Err(OpError::internal("secret-token"))
    }
    let shown = |answer: EventWriteAnswer| format!("{:?}", CalendarEvent::EventWrite(answer));
    let undone = CalendarUndoResponse {
        undone: vec![7],
        too_late: Vec::new(),
        in_doubt: Vec::new(),
    };

    let mut got = Vec::new();
    let (seq, result) = (4, Ok(written()));
    got.push(shown(EventWriteAnswer::Updated { seq, result }));
    let (seq, result) = (4, refused());
    got.push(shown(EventWriteAnswer::Updated { seq, result }));
    let (seq, result) = (5, Ok(Box::new(secret_detail("secret-token"))));
    got.push(shown(EventWriteAnswer::Read { seq, result }));
    let (seq, result) = (5, refused());
    got.push(shown(EventWriteAnswer::Read { seq, result }));
    let (seq, result) = (6, Ok(Box::new(secret_change())));
    got.push(shown(EventWriteAnswer::Change { seq, result }));
    let (seq, result) = (6, refused());
    got.push(shown(EventWriteAnswer::Change { seq, result }));
    let (seq, result) = (8, Ok(written()));
    got.push(shown(EventWriteAnswer::Deleted { seq, result }));
    let (seq, result) = (8, refused());
    got.push(shown(EventWriteAnswer::Deleted { seq, result }));
    let (seq, result) = (9, Ok(undone));
    got.push(shown(EventWriteAnswer::Removed { seq, result }));
    let (seq, result) = (9, refused());
    got.push(shown(EventWriteAnswer::Removed { seq, result }));

    let expected = [
        "Updated { seq: 4, ok: true }",
        "Updated { seq: 4, ok: false }",
        "Read { seq: 5, ok: true }",
        "Read { seq: 5, ok: false }",
        "Change { seq: 6, ok: true }",
        "Change { seq: 6, ok: false }",
        "Deleted { seq: 8, ok: true }",
        "Deleted { seq: 8, ok: false }",
        "Removed { seq: 9, ok: true }",
        "Removed { seq: 9, ok: false }",
    ];
    assert_eq!(got, expected);
}

/// A notes reply whose one day note's first line is `secret`.
fn secret_notes() -> NotesReply {
    let days = vec![DayNoteLine {
        day: "2025-10-08".into(),
        first_line: "secret".into(),
        more: true,
    }];
    NotesReply {
        days,
        events: Vec::new(),
        truncated: false,
    }
}

/// A day's note, its text `secret`.
fn secret_note() -> NoteBody {
    NoteBody {
        text: "secret".into(),
        digest: "secret-digest".into(),
        updated_at: 1,
        note_id: None,
        summary: None,
    }
}

#[test]
fn a_notes_answer_debugs_its_name_and_outcome_and_none_of_the_notes_text() {
    let (reply, body) = (secret_notes(), secret_note());
    let range = (date(2025, 10, 6), date(2025, 10, 13));
    let shown = |event: NoteEvent| format!("{:?}", CalendarEvent::Notes(event));

    let got = [
        shown(NoteEvent::Notes {
            id: 1,
            range,
            result: Ok(reply),
        }),
        shown(NoteEvent::Notes {
            id: 2,
            range,
            result: Err(OpError::internal("secret")),
        }),
        shown(NoteEvent::Note {
            id: 3,
            result: Ok(Some(body)),
        }),
    ];

    assert_eq!(
        got,
        [
            "Notes { ok: true }",
            "Notes { ok: false }",
            "Note { ok: true }"
        ]
    );
    for text in &got {
        assert!(
            !text.contains("secret"),
            "{text} holds none of the note's text"
        );
    }
}

#[test]
fn a_note_saves_answer_debugs_its_name_and_outcome_and_none_of_the_notes_text() {
    let shown = |result| {
        format!(
            "{:?}",
            CalendarEvent::Notes(NoteEvent::NoteSet { id: 4, result })
        )
    };
    let saved = NoteSetOutcome::Saved {
        digest: "secret-digest".into(),
    };
    let stale = NoteSetOutcome::Stale {
        current: Some(secret_note()),
    };

    let got = [
        shown(Ok(NoteSetReply { outcome: saved })),
        shown(Ok(NoteSetReply { outcome: stale })),
        shown(Err(OpError::internal("secret"))),
    ];

    let want = [
        "NoteSet { ok: true }",
        "NoteSet { ok: true }",
        "NoteSet { ok: false }",
    ];
    assert_eq!(got, want);
    for text in &got {
        assert!(
            !text.contains("secret"),
            "{text} holds none of the note's text"
        );
    }
}

fn sent(answer: EventWriteAnswer) -> Sent {
    match answer {
        EventWriteAnswer::Created { seq, result } => ("Created", seq, result.err()),
        EventWriteAnswer::Updated { seq, result } => ("Updated", seq, result.err()),
        EventWriteAnswer::Read { seq, result } => ("Read", seq, result.err()),
        EventWriteAnswer::Change { seq, result } => ("Change", seq, result.err()),
        EventWriteAnswer::Deleted { seq, result } => ("Deleted", seq, result.err()),
        EventWriteAnswer::Removed { seq, result } => ("Removed", seq, result.err()),
    }
}

/// What the job behind `effect` answers before its panic goes on to the supervisor.
async fn sent_before_the_panic(effect: Effect) -> Vec<Sent> {
    let Effect::Spawn(job) = effect else {
        panic!("a job");
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ran = tokio::spawn(job(TaskSink::new(tx, 0))).await;
    assert!(ran.is_err_and(|e| e.is_panic()), "the panic goes on");
    let mut answers = Vec::new();
    while let Ok((_, TaskResult::Calendar(CalendarEvent::EventWrite(answer)))) = rx.try_recv() {
        answers.push(sent(answer));
    }
    answers
}

/// A change to event 30 that changes nothing.
fn update_request() -> CalendarUpdateRequest {
    CalendarUpdateRequest {
        event: 30,
        scope: WriteScope::One,
        base_etag: None,
        changes: EventChanges::default(),
        zone: "UTC".into(),
        replaces: None,
        grace: true,
        client_token: "t4".into(),
    }
}

/// The deletion of event 30.
fn delete_request() -> CalendarDeleteRequest {
    CalendarDeleteRequest {
        event: 30,
        scope: WriteScope::One,
        grace: true,
        client_token: "t8".into(),
    }
}

#[tokio::test]
async fn a_write_or_read_whose_call_panics_still_answers_with_an_internal_error() {
    let fake = Arc::new(FakeCalendar::default());
    let link = CalendarLink::fake(fake.clone());
    for call in [
        FakeWriteCall::Update,
        FakeWriteCall::ReadForWrite,
        FakeWriteCall::Change,
        FakeWriteCall::Delete,
        FakeWriteCall::RemoveNew,
    ] {
        fake.panics_in(call);
    }
    let effects = [
        link.update(update_request(), 4),
        link.read_for_write(30, 5),
        link.change(token(6), 6),
        link.delete(delete_request(), 8),
        link.remove_new(token(9), 9),
    ];

    let mut got = Vec::new();
    for effect in effects {
        got.extend(sent_before_the_panic(effect).await);
    }

    let save = || Some(OpError::internal("the save stopped on an internal error"));
    let read = || Some(OpError::internal("the read stopped on an internal error"));
    let expected = [
        ("Updated", 4, save()),
        ("Read", 5, read()),
        ("Change", 6, read()),
        ("Deleted", 8, save()),
        ("Removed", 9, save()),
    ];
    assert_eq!(got, expected);
    assert_eq!(calls(&fake).len(), 5, "each call reached the daemon");
}
