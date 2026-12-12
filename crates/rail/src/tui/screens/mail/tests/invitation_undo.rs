//! `z` and an invitation's answer from mail's reader. The answer is the record `z` takes back
//! from the moment it is sent: `z` before the calendar's reply says `undoing…` and takes the
//! answer back once it is queued, never an earlier send; an answer already given, or a reply
//! for an answer a later action replaced, leaves that action's record alone. A sent message's
//! review, which an undone send reopens, stays closed.

use rail_core::ops::{CalendarSyncStatus, CalendarUndoResponse, RespondOutcome, RowToken};
use rail_core::provider::Body;

use super::compose::{calls_of, compose_fixture, compose_open, editor_appends};
use super::*;
use crate::tui::data::{CalendarLink, FakeCalendar};
use crate::tui::modals::Modal;
use crate::tui::test_util::invitation_facts;

/// An hour after the store's base time.
const STARTS: i64 = BASE_MS / 1000 + 3_600;

/// The newest work thread's message carries an invitation to Budget sync.
fn store_invitation(f: &Fixture) {
    let body = Body {
        text: "Hi there".into(),
        invitation: Some(invitation_facts("Budget sync", STARTS)),
        ..Body::default()
    };
    let batch = Batch {
        bodies: vec![("wm2".into(), body)],
        ..Batch::new(1)
    };
    writer(f).apply(&batch, BASE_MS / 1000).unwrap();
}

/// Work's status pushed with its calendar on.
async fn calendar_on(f: &mut Fixture) {
    let work = rail_core::ops::AccountSyncStatus {
        calendar: Some(CalendarSyncStatus::default()),
        ..status("work", "w@example.com", SyncPhase::Idle)
    };
    let event = MailEvent::Daemon(DaemonEvent::Progress(Box::new(work)));
    let effects = f.screen.update(Msg::Task(TaskResult::Mail(event)));
    settle(&mut f.screen, effects).await;
}

/// The scripted calendar link mail answers invitations through, its replies held.
fn held_calendar(f: &mut Fixture) -> Arc<FakeCalendar> {
    let calendar = Arc::new(FakeCalendar::default());
    calendar.hold_responds();
    f.screen.ctx.calendar = CalendarLink::fake(calendar.clone());
    calendar
}

/// Work's newest thread, its message with the invitation, open in the reader; work's calendar
/// on, its replies held.
async fn invitation_open() -> (Fixture, Arc<FakeCalendar>) {
    let mut f = fixture(3).await;
    store_invitation(&f);
    calendar_on(&mut f).await;
    let calendar = held_calendar(&mut f);
    press(&mut f, KeyCode::Enter).await;
    (f, calendar)
}

/// `y`, then `a`: the answer box opens and the answer is sent.
async fn accept(f: &mut Fixture) {
    press(f, KeyCode::Char('y')).await;
    assert!(matches!(f.screen.modal, Some(Modal::Answer(_))));
    press(f, KeyCode::Char('a')).await;
}

/// The held `calendar.respond` replies, answered with `result` and handed to the screen.
async fn reply(f: &mut Fixture, calendar: &FakeCalendar, result: Result<RespondOutcome, OpError>) {
    for reply in calendar.answer_held(&result) {
        let effects = f.screen.update(Msg::Task(reply));
        settle(&mut f.screen, effects).await;
    }
}

/// Queued row `n` under the answer's token.
fn row(n: i64) -> RowToken {
    RowToken {
        row: n,
        client_token: "answer-token".into(),
    }
}

fn queued(occurrence: Option<RowToken>) -> Result<RespondOutcome, OpError> {
    Ok(RespondOutcome::Queued {
        row: row(1),
        occurrence,
    })
}

/// The `action.undo` calls the mail link made.
fn mail_undos(f: &Fixture) -> Vec<FakeCall> {
    calls_of(f, |c| matches!(c, FakeCall::Undo { .. }))
}

/// The reader closed, the cursor one row down, and that thread archived.
async fn archive_another_thread(f: &mut Fixture) {
    press(f, KeyCode::Char('q')).await;
    press(f, KeyCode::Char('j')).await;
    press(f, KeyCode::Char('e')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("archived 1 · z undoes"), "{line}");
}

#[tokio::test]
async fn undoing_an_answer_given_after_a_send_leaves_the_review_closed() {
    let mut f = compose_fixture().await;
    store_invitation(&f);
    calendar_on(&mut f).await;
    editor_appends(&f, "x\n");
    press(&mut f, KeyCode::Enter).await;
    press(&mut f, KeyCode::Char('r')).await;
    press(&mut f, KeyCode::Char('y')).await;
    assert!(f.screen.status_line().contains("sent · z undoes"));
    press(&mut f, KeyCode::Char('y')).await;
    assert!(matches!(f.screen.modal, Some(Modal::Answer(_))));
    press(&mut f, KeyCode::Char('a')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("accepted · z undoes"), "{line}");
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("undone"), "{line}");
    assert!(!compose_open(&f), "the sent message's review stays closed");
    let undos = calls_of(&f, |c| matches!(c, FakeCall::Undo { .. }));
    assert!(undos.is_empty(), "the send was not taken back: {undos:?}");
}

/// The send's record is no longer what `z` takes back once the answer is sent, even before
/// the calendar replies.
#[tokio::test]
async fn z_before_the_reply_takes_back_the_answer_once_queued_and_never_the_send() {
    let mut f = compose_fixture().await;
    store_invitation(&f);
    calendar_on(&mut f).await;
    let calendar = held_calendar(&mut f);
    editor_appends(&f, "x\n");
    press(&mut f, KeyCode::Enter).await;
    press(&mut f, KeyCode::Char('r')).await;
    press(&mut f, KeyCode::Char('y')).await;
    assert!(f.screen.status_line().contains("sent · z undoes"));
    accept(&mut f).await;
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("undoing…"), "{line}");
    assert_eq!(mail_undos(&f), [], "no draft or action undo");
    assert_eq!(calendar.undo_requests(), Vec::<Vec<RowToken>>::new());
    reply(&mut f, &calendar, queued(None)).await;
    assert_eq!(calendar.undo_requests(), [vec![row(1)]]);
    assert_eq!(mail_undos(&f), [], "the send stays queued");
    assert!(!compose_open(&f), "the sent message's review stays closed");
    let line = f.screen.status_line();
    assert!(line.starts_with("undone"), "{line}");
}

#[tokio::test]
async fn z_before_an_already_given_reply_sends_no_undo_and_says_it_was_given() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("undoing…"), "{line}");
    reply(&mut f, &calendar, Ok(RespondOutcome::Already)).await;
    assert_eq!(calendar.undo_requests(), Vec::<Vec<RowToken>>::new());
    let line = f.screen.status_line();
    assert!(line.starts_with("You already accepted."), "{line}");
}

#[tokio::test]
async fn z_before_a_reply_queued_with_its_occurrence_takes_back_both_rows() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    press(&mut f, KeyCode::Char('z')).await;
    reply(&mut f, &calendar, queued(Some(row(2)))).await;
    assert_eq!(calendar.undo_requests(), [vec![row(1), row(2)]]);
    assert_eq!(mail_undos(&f), []);
}

/// The reply says what was sent; the archive stays the record `z` takes back.
#[tokio::test]
async fn a_reply_for_an_answer_a_later_action_replaced_leaves_that_actions_record() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    archive_another_thread(&mut f).await;
    reply(&mut f, &calendar, queued(None)).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("accepted"), "{line}");
    assert!(!line.contains("undoes"), "{line}");
    press(&mut f, KeyCode::Char('z')).await;
    assert_eq!(mail_undos(&f).len(), 1, "the archive is taken back");
    assert_eq!(calendar.undo_requests(), Vec::<Vec<RowToken>>::new());
}

/// A `z` pressed for the answer still holds after a later action replaced it, as it does for a
/// replaced thread action.
#[tokio::test]
async fn z_then_a_later_action_still_takes_the_answer_back_once_queued() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    press(&mut f, KeyCode::Char('z')).await;
    archive_another_thread(&mut f).await;
    reply(&mut f, &calendar, queued(None)).await;
    assert_eq!(calendar.undo_requests(), [vec![row(1)]]);
    press(&mut f, KeyCode::Char('z')).await;
    assert_eq!(mail_undos(&f).len(), 1, "then z takes back the archive");
}

#[tokio::test]
async fn z_after_the_undo_window_says_too_late_and_sends_nothing() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    reply(&mut f, &calendar, queued(None)).await;
    f.screen.pass_undo_deadline();
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("Too late to undo."), "{line}");
    assert_eq!(calendar.undo_requests(), Vec::<Vec<RowToken>>::new());
}

/// The box closes with its thread when the thread leaves the store, and answers nothing after:
/// the next thread's re-reads say nothing about it.
#[tokio::test]
async fn a_box_whose_thread_left_the_store_answers_nothing_afterwards() {
    let (mut f, _calendar) = invitation_open().await;
    press(&mut f, KeyCode::Char('y')).await;
    assert!(matches!(f.screen.modal, Some(Modal::Answer(_))));
    let thread = f.screen.reader.as_ref().unwrap().thread_id();
    let effects = f.screen.thread_read(thread, Ok(None));
    settle(&mut f.screen, effects).await;
    assert!(f.screen.modal.is_none());
    press(&mut f, KeyCode::Char('j')).await;
    press(&mut f, KeyCode::Enter).await;
    assert!(
        f.screen
            .reader
            .as_ref()
            .is_some_and(|r| r.thread_id() != thread)
    );
    calendar_on(&mut f).await;
    let line = f.screen.status_line();
    assert!(!line.contains("no invitation to answer"), "{line}");
}

#[tokio::test]
async fn z_after_an_archive_that_followed_the_answer_takes_back_the_archive() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    reply(&mut f, &calendar, queued(None)).await;
    archive_another_thread(&mut f).await;
    press(&mut f, KeyCode::Char('z')).await;
    assert_eq!(mail_undos(&f).len(), 1);
    assert_eq!(calendar.undo_requests(), Vec::<Vec<RowToken>>::new());
}

#[tokio::test]
async fn after_an_already_given_reply_z_has_nothing_to_take_back() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    reply(&mut f, &calendar, Ok(RespondOutcome::Already)).await;
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("Nothing to undo."), "{line}");
}

#[tokio::test]
async fn after_a_refused_answer_z_has_nothing_to_take_back() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    let refused = Err(OpError::internal("no such invitation"));
    reply(&mut f, &calendar, refused).await;
    press(&mut f, KeyCode::Char('z')).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("Nothing to undo."), "{line}");
}

/// An undo still out when a later action replaces the answer's record keeps that record, so
/// its answer still says what it found.
#[tokio::test]
async fn an_undo_found_too_late_after_a_later_action_still_says_so() {
    let (mut f, calendar) = invitation_open().await;
    accept(&mut f).await;
    reply(&mut f, &calendar, queued(None)).await;
    calendar.undo_answer(Ok(CalendarUndoResponse {
        undone: Vec::new(),
        too_late: vec![1],
        in_doubt: Vec::new(),
    }));
    let undo = f.screen.update(Msg::Key(key(KeyCode::Char('z'))));
    archive_another_thread(&mut f).await;
    settle(&mut f.screen, undo).await;
    let line = f.screen.status_line();
    assert!(line.starts_with("too late to undo"), "{line}");
}
