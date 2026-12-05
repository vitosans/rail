//! Answering an invitation from mail's reader: the box's keys send `calendar.respond` for the
//! message's invitation with grace, through the calendar link; `A` asks for a note first; the
//! answer's notice says what was sent, and `z` takes it back with `calendar.undo`, never
//! `action.undo`; an answer already given, a refused answer and a refused undo say so.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::model::Answer;
use rail_core::ops::{CalendarUndoResponse, OpError, RespondOutcome, RespondTarget, RowToken};

use super::super::STARTS;
use super::{Fixture, Thread, on_message, open_with_calendar, press, two_meetings};
use crate::tui::app::Msg;
use crate::tui::data::{FakeCalendar, FakeCall};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::{invitation_facts, settle};

/// The rows the scripted calendar queues an answer as: row 1, under the request's token.
const QUEUED_ROW: i64 = 1;

/// Work's thread of one invitation to Budget sync, the calendar on, its box open.
async fn answering() -> (Fixture, Arc<FakeCalendar>) {
    let setup = Thread {
        mails: vec![Some(invitation_facts("Budget sync", STARTS))],
        calendar_on: true,
        config: "",
        vouched: true,
        prepare: |_| {},
    };
    let (mut f, calendar) = open_with_calendar(setup).await;
    press(&mut f, KeyCode::Char('y')).await;
    assert!(matches!(f.screen.open_modal(), Some(Modal::Answer(_))));
    (f, calendar)
}

/// The store's ids of the thread's messages, oldest first.
fn message_ids(f: &Fixture) -> Vec<i64> {
    let reader = f.screen.reader().expect("the reader is open");
    reader.detail().messages.iter().map(|m| m.id).collect()
}

/// The store's id of the thread's one message.
fn message_id(f: &Fixture) -> i64 {
    message_ids(f)[0]
}

async fn typed(f: &mut Fixture, text: &str) {
    for c in text.chars() {
        press(f, KeyCode::Char(c)).await;
    }
}

/// The `action.undo` calls the mail link made.
fn mail_undos(f: &Fixture) -> usize {
    let calls = f.fake.calls.lock().unwrap();
    calls
        .iter()
        .filter(|call| matches!(call, FakeCall::Undo { .. }))
        .count()
}

#[tokio::test]
async fn a_sends_the_messages_invitation_with_grace_and_closes_the_box() {
    let (mut f, calendar) = answering().await;
    press(&mut f, KeyCode::Char('a')).await;
    let requests = calendar.respond_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let target = RespondTarget::Invitation {
        message: message_id(&f),
        series: false,
    };
    assert_eq!(requests[0].target, target);
    assert_eq!(requests[0].answer, Answer::Accepted);
    assert_eq!(requests[0].note, None);
    assert!(requests[0].grace);
    assert_ne!(requests[0].client_token, "");
    assert!(f.screen.open_modal().is_none());
}

#[tokio::test]
async fn the_answer_goes_to_the_invitation_of_the_message_at_the_cursor() {
    let setup = Thread {
        mails: two_meetings(),
        calendar_on: true,
        config: "",
        vouched: true,
        prepare: |_| {},
    };
    let (mut f, calendar) = open_with_calendar(setup).await;
    let ids = message_ids(&f);
    for index in [0, 1] {
        on_message(&mut f, index).await;
        press(&mut f, KeyCode::Char('y')).await;
        press(&mut f, KeyCode::Char('a')).await;
    }
    let messages: Vec<RespondTarget> = (calendar.respond_requests().into_iter())
        .map(|request| request.target)
        .collect();
    let at = |index: usize| RespondTarget::Invitation {
        message: ids[index],
        series: false,
    };
    assert_eq!(messages, [at(0), at(1)]);
}

#[tokio::test]
async fn a_queued_answer_says_what_was_sent_and_z_takes_it_back_through_the_calendar() {
    let (mut f, calendar) = answering().await;
    press(&mut f, KeyCode::Char('d')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("declined · z undoes"), "{line}");
    press(&mut f, KeyCode::Char('z')).await;
    let token = calendar.respond_requests()[0].client_token.clone();
    let row = RowToken {
        row: QUEUED_ROW,
        client_token: token,
    };
    assert_eq!(calendar.undo_requests(), [vec![row]]);
    assert_eq!(mail_undos(&f), 0, "never action.undo");
    let line = f.screen.status_line();
    assert!(line.starts_with("undone"), "{line}");
    assert!(f.screen.open_modal().is_none());
}

#[tokio::test]
async fn z_takes_back_both_rows_of_an_answer_queued_with_its_occurrence() {
    let (mut f, calendar) = answering().await;
    let row = |row: i64| RowToken {
        row,
        client_token: "answer-token".into(),
    };
    calendar.respond_answer(Ok(RespondOutcome::Queued {
        row: row(QUEUED_ROW),
        occurrence: Some(row(QUEUED_ROW + 1)),
    }));
    press(&mut f, KeyCode::Char('a')).await;
    press(&mut f, KeyCode::Char('z')).await;
    assert_eq!(
        calendar.undo_requests(),
        [vec![row(QUEUED_ROW), row(QUEUED_ROW + 1)]]
    );
}

#[tokio::test]
async fn an_undo_the_calendar_finds_too_late_says_so() {
    let (mut f, calendar) = answering().await;
    calendar.undo_answer(Ok(CalendarUndoResponse {
        undone: Vec::new(),
        too_late: vec![QUEUED_ROW],
        in_doubt: Vec::new(),
    }));
    press(&mut f, KeyCode::Char('a')).await;
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("too late to undo"), "{line}");
}

#[tokio::test]
async fn a_refused_undo_says_why() {
    let (mut f, calendar) = answering().await;
    calendar.undo_answer(Err(OpError::internal("the queue is locked")));
    press(&mut f, KeyCode::Char('a')).await;
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(
        line.starts_with("Could not undo: the queue is locked"),
        "{line}"
    );
}

#[tokio::test]
async fn capital_a_asks_for_a_note_and_sends_it_with_the_answer() {
    let (mut f, calendar) = answering().await;
    press(&mut f, KeyCode::Char('A')).await;
    assert!(matches!(f.screen.open_modal(), Some(Modal::Prompt(_))));
    assert!(
        calendar.respond_requests().is_empty(),
        "nothing before Enter"
    );
    typed(&mut f, "Running late").await;
    press(&mut f, KeyCode::Enter).await;
    let requests = calendar.respond_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].answer, Answer::Accepted);
    assert_eq!(requests[0].note.as_deref(), Some("Running late"));
    let line = f.screen.status_line();
    assert!(
        line.starts_with("accepted with a note · z undoes"),
        "{line}"
    );
}

#[tokio::test]
async fn capital_t_asks_for_a_note_and_answers_tentative_with_it() {
    let (mut f, calendar) = answering().await;
    press(&mut f, KeyCode::Char('T')).await;
    assert!(matches!(f.screen.open_modal(), Some(Modal::Prompt(_))));
    typed(&mut f, "Running late").await;
    press(&mut f, KeyCode::Enter).await;
    let requests = calendar.respond_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].answer, Answer::Tentative);
    assert_eq!(requests[0].note.as_deref(), Some("Running late"));
    let line = f.screen.status_line();
    assert!(
        line.starts_with("answered tentative with a note · z undoes"),
        "{line}"
    );
}

/// The note prompt takes a paste as one line, so a pasted line break is not read as `Enter`;
/// `Enter` then sends the note. Neither the box nor the reader takes a paste.
#[tokio::test]
async fn a_pasted_note_is_one_line_and_enter_sends_it() {
    let (mut f, calendar) = answering().await;
    assert!(!f.screen.bracketed_paste(), "the box takes no paste");
    press(&mut f, KeyCode::Char('A')).await;
    assert!(f.screen.bracketed_paste(), "the note prompt takes a paste");
    let pasted = Msg::Paste("first line\nsecond line".to_owned().into());
    let effects = f.screen.update(pasted);
    settle(&mut f.screen, effects).await;
    assert!(
        calendar.respond_requests().is_empty(),
        "the paste sent nothing"
    );
    assert!(matches!(f.screen.open_modal(), Some(Modal::Prompt(_))));
    press(&mut f, KeyCode::Enter).await;
    let requests = calendar.respond_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].note.as_deref(), Some("first line second line"));
    assert!(!f.screen.bracketed_paste(), "the reader takes no paste");
}

#[tokio::test]
async fn esc_closes_the_box_and_the_note_prompt_without_sending() {
    let (mut f, calendar) = answering().await;
    press(&mut f, KeyCode::Esc).await;
    assert!(f.screen.open_modal().is_none());
    press(&mut f, KeyCode::Char('y')).await;
    press(&mut f, KeyCode::Char('A')).await;
    assert!(matches!(f.screen.open_modal(), Some(Modal::Prompt(_))));
    press(&mut f, KeyCode::Esc).await;
    assert!(f.screen.open_modal().is_none());
    assert!(calendar.respond_requests().is_empty(), "Esc sent nothing");
}

#[tokio::test]
async fn an_answer_already_given_says_so() {
    let (mut f, calendar) = answering().await;
    calendar.respond_answer(Ok(RespondOutcome::Already));
    press(&mut f, KeyCode::Char('a')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("You already accepted."), "{line}");
}

#[tokio::test]
async fn a_refused_answer_says_why() {
    let (mut f, calendar) = answering().await;
    calendar.respond_answer(Err(OpError::internal("no such invitation")));
    press(&mut f, KeyCode::Char('a')).await;
    let line = f.screen.status_line();
    assert!(
        line.starts_with("Could not answer: no such invitation"),
        "{line}"
    );
}
