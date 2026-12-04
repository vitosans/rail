//! The answer box and its note prompt follow the message they answer: a re-read that finds its
//! invitation no longer answerable (the calendar turned off, a newer invitation) closes them
//! with the notice saying why, and one that finds it changed draws the box again. The answer's
//! own keys check again before anything is sent.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::store::Store;

use super::super::{push_status, store_event, work_status};
use super::{CALENDAR_OFF, Fixture, OUTDATED, STARTS, Thread, box_rows, open_with_calendar, press};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{DaemonEvent, FakeCalendar, MailEvent};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::invitation_facts;

/// Work's thread of one invitation to Budget sync, the calendar on, its box open.
async fn box_open() -> (Fixture, Arc<FakeCalendar>) {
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

/// Nothing went out to the calendar and no modal is open; the status line, for the notice.
fn closed_without_sending(f: &Fixture, calendar: &FakeCalendar) -> String {
    assert!(f.screen.open_modal().is_none(), "the modal stayed open");
    assert_eq!(calendar.respond_requests(), Vec::new());
    f.screen.status_line()
}

/// Microsoft 365's flag that a newer request for the event has arrived, on the stored
/// invitation.
fn mark_outdated(f: &Fixture) {
    let store = Store::open(&f.paths.db_file()).unwrap();
    store
        .conn()
        .execute("UPDATE invitations SET outdated = 1", [])
        .unwrap();
}

/// The open box has the line for the meeting on your calendar.
fn shows_the_stored_event(f: &Fixture) -> bool {
    let rows = box_rows(f);
    rows.iter().any(|row| row.starts_with("On your calendar:"))
}

#[tokio::test]
async fn a_push_turning_the_calendar_off_closes_the_box_with_the_notice() {
    let (mut f, calendar) = box_open().await;
    push_status(&mut f, false).await;
    let line = closed_without_sending(&f, &calendar);
    assert!(line.starts_with(CALENDAR_OFF), "{line}");
}

#[tokio::test]
async fn a_push_turning_the_calendar_off_closes_the_note_prompt_with_the_notice() {
    let (mut f, calendar) = box_open().await;
    press(&mut f, KeyCode::Char('A')).await;
    assert!(matches!(f.screen.open_modal(), Some(Modal::Prompt(_))));
    push_status(&mut f, false).await;
    let line = closed_without_sending(&f, &calendar);
    assert!(line.starts_with(CALENDAR_OFF), "{line}");
}

#[tokio::test]
async fn a_newer_invitation_arriving_closes_the_box_as_outdated() {
    let (mut f, calendar) = box_open().await;
    mark_outdated(&f);
    push_status(&mut f, true).await;
    let line = closed_without_sending(&f, &calendar);
    assert!(line.starts_with(OUTDATED), "{line}");
}

#[tokio::test]
async fn the_stored_event_arriving_draws_the_box_again_with_its_line() {
    let (mut f, calendar) = box_open().await;
    assert!(!shows_the_stored_event(&f), "{:?}", box_rows(&f));
    store_event(&Store::open(&f.paths.db_file()).unwrap());
    push_status(&mut f, true).await;
    assert!(matches!(f.screen.open_modal(), Some(Modal::Answer(_))));
    assert!(shows_the_stored_event(&f), "{:?}", box_rows(&f));
    assert_eq!(calendar.respond_requests(), Vec::new());
}

/// The status says the calendar is off before the re-read it brings has landed: the box's
/// key checks again and sends nothing.
#[tokio::test]
async fn an_answer_key_after_the_calendar_turned_off_sends_nothing() {
    let (mut f, calendar) = box_open().await;
    let event = MailEvent::Daemon(DaemonEvent::Progress(Box::new(work_status(false))));
    let reread = f.screen.update(Msg::Task(TaskResult::Mail(event)));
    assert!(
        !reread.is_empty(),
        "the push asks for a re-read, left unanswered here"
    );
    press(&mut f, KeyCode::Char('a')).await;
    let line = closed_without_sending(&f, &calendar);
    assert!(line.starts_with(CALENDAR_OFF), "{line}");
}

/// A box closed with Esc no longer answers anything, so a later re-read has nothing to say.
#[tokio::test]
async fn after_esc_a_push_turning_the_calendar_off_says_nothing() {
    let (mut f, calendar) = box_open().await;
    press(&mut f, KeyCode::Esc).await;
    push_status(&mut f, false).await;
    let line = closed_without_sending(&f, &calendar);
    assert!(!line.starts_with(CALENDAR_OFF), "{line}");
}
