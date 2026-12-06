//! The words around `e` and `x` the main flows leave out: the scope box's default, a saved file
//! with an error or not text, the account's own address among the guests, the notices that last
//! as long as `z` can undo, an escaped title and old value, no reading notice once a new event's
//! file is open, and the doubt a removal a later deletion replaced still warns of. And answers
//! that come late: a read answered after a newer `e` or `x` was refused or while a sign-in is
//! shown, and the older of two removals answered first.

use std::path::PathBuf;

use crossterm::event::KeyCode;
use rail_core::calendar::event_rules::NO_REPEAT_CHANGE;
use rail_core::calendar::model::{Response, Role};
use rail_core::ops::{
    BeginResponse, EventDetail, EventSummary, PendingId, PendingKind, RowToken, UNDO_DOUBT,
    WriteKind, WriteMark, WriteScope, WriteState,
};

use super::choice_tests::pass_completes;
use super::delete_tests::{NEW_ROW, QUEUED_ROW, boxed, provisional, retro, undone};
use super::edit_ends_tests::answered;
use super::edit_tests::{
    ETAG, READING, answers, budget, budget_chosen, budget_detail, chosen, context, editor_edits,
    to_room_5, work_calendar,
};
use super::fixtures::{Setup, attendee};
use super::new_event_tests::{Flow, flow_with};
use super::reopen_tests::{new_event_chosen, row};
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::data::{CalendarEvent, FakeEventWrite};
use crate::tui::event_file::{FileMode, render};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::NOTICE_TICKS;
use crate::tui::test_util::key;

/// The words for an event whose deletion waits to be sent.
const DELETE_WAITING: &str = "This event is waiting to be deleted; undo the delete first.";
/// The row of the deletion a sync shows waiting.
const DELETE_ROW: i64 = 4;
/// The second new event Rail is still adding, drawn under `-OTHER_NEW`.
const OTHER_NEW: i64 = 8;

/// Budget sync, repeating.
fn repeating() -> EventSummary {
    EventSummary {
        recurring: true,
        ..budget()
    }
}

/// `text` with a `Repeat:` line after its `Where:` line, which a change cannot set.
fn add_repeat(text: &str) -> String {
    text.replacen("Where: Room 4\n", "Where: Room 4\nRepeat: weekly\n", 1)
}

/// `text` with whatever its `Where:` line held moved to Room 5.
fn where_room_5(text: &str) -> String {
    let moved = |line: &str| {
        if line.starts_with("Where:") {
            "Where: Room 5\n".to_string()
        } else {
            format!("{line}\n")
        }
    };
    text.lines().map(moved).collect()
}

/// Budget sync's read with the account's own address among its guests, in two cases.
fn with_own_address(event: EventSummary) -> EventDetail {
    let detail = budget_detail(event);
    let own = ["w@example.com", "W@Example.com"]
        .map(|address| attendee(address, None, Response::Accepted, Role::Required));
    EventDetail {
        attendees: detail.attendees.into_iter().chain(own).collect(),
        ..detail
    }
}

/// Ticks past a plain notice's life, short of `z`'s.
fn past_a_plain_notice(flow: &mut Flow) {
    for _ in 0..=NOTICE_TICKS {
        flow.screen.update(Msg::Tick);
    }
}

#[tokio::test]
async fn enter_in_the_scope_box_edits_this_occurrence() {
    let mut flow = chosen(repeating(), budget_detail(repeating()), None).await;
    let seen = editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Enter).await;

    let one = render(
        &budget_detail(repeating()),
        &context(FileMode::EditOne, false),
    );
    assert!(one.contains("Start:"), "{one}");
    let opened: Vec<String> = seen.lock().unwrap().iter().map(|s| s.1.clone()).collect();
    assert_eq!(opened, [one]);
    let shown = flow.shown();
    assert!(!shown.contains("For: the whole series"), "{shown}");
    flow.press(KeyCode::Char('y')).await;
    let [request] = flow.fake.update_requests().try_into().unwrap();
    let etag = Some(ETAG.into());
    assert_eq!((request.scope, request.base_etag), (WriteScope::One, etag));
    let words = "saved your changes to \"Budget sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn a_saved_file_with_an_error_shows_it_alone_saves_nothing_and_e_reopens_it() {
    let mut flow = budget_chosen().await;
    let seen = editor_edits(&flow, add_repeat);

    flow.press(KeyCode::Char('e')).await;

    let edited = add_repeat(&seen.lock().unwrap()[0].1);
    let line = edited.lines().position(|l| l == "Repeat: weekly").unwrap() + 1;
    let shown = flow.shown();
    for part in [
        "┌ Save changes".to_string(),
        format!("Line {line}: {NO_REPEAT_CHANGE}"),
        "e edit   Esc discard".to_string(),
    ] {
        assert!(shown.contains(&part), "{part}: {shown}");
    }
    assert!(!shown.contains("y save"), "{shown}");
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(flow.fake.update_requests().len(), 0, "y saves nothing");
    flow.press(KeyCode::Char('e')).await;
    let files: Vec<_> = seen.lock().unwrap().iter().map(|s| s.0.clone()).collect();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0], files[1], "e opens the same file");
    flow.press(KeyCode::Esc).await;
    assert!(flow.shown().contains("Discard these changes?"));
    flow.press(KeyCode::Char('y')).await;
    assert!(flow.files().is_empty(), "{:?}", flow.files());
}

#[tokio::test]
async fn a_changes_file_that_is_not_text_shows_the_changes_box_with_why_and_saves_nothing() {
    let mut flow = budget_chosen().await;
    flow.editor.set(|path| {
        std::fs::write(path, b"Title: Caf\xe9\n").map_err(|e| e.to_string())?;
        Ok(0)
    });

    flow.press(KeyCode::Char('e')).await;

    let shown = flow.shown();
    for part in [
        "┌ Save changes",
        "Could not read the event file back: ",
        "e edit   Esc discard",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(flow.fake.update_requests().len(), 0, "y saves nothing");
}

#[tokio::test]
async fn the_delete_box_leaves_the_accounts_own_address_out_of_the_guests_told() {
    let mut flow = chosen(budget(), with_own_address(budget()), None).await;

    flow.press(KeyCode::Char('x')).await;

    let shown = flow.shown();
    let words = "2 guests are told it is cancelled.";
    assert!(shown.contains(words), "{shown}");
}

#[tokio::test]
async fn the_change_notes_leave_the_accounts_own_address_out_of_the_guests_told() {
    let mut flow = chosen(budget(), with_own_address(budget()), None).await;
    editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;

    let shown = flow.shown();
    let words = "Saving sends the change to 2 guests.";
    assert!(shown.contains(words), "{shown}");
}

#[tokio::test]
async fn the_deleted_notice_lasts_as_long_as_undo_does() {
    let mut flow = boxed(budget()).await;
    flow.press(KeyCode::Char('y')).await;

    past_a_plain_notice(&mut flow);

    assert_eq!(flow.notice(), Some("deleted \"Budget sync\" · z undoes"));
}

#[tokio::test]
async fn the_saved_notice_lasts_as_long_as_undo_does() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Char('y')).await;

    past_a_plain_notice(&mut flow);

    let words = "saved your changes to \"Budget sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn a_title_with_a_format_character_reaches_the_saved_notice_escaped() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, |text| {
        text.replace("Title: Budget sync", "Title: Budget \u{202e}sync")
    });

    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Char('y')).await;

    let words = "saved your changes to \"Budget \\u{202e}sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn an_old_value_with_a_control_character_is_drawn_escaped_in_the_box() {
    let bell = EventSummary {
        location: Some("Room\u{7}4".to_string().into()),
        ..budget()
    };
    let mut flow = chosen(bell.clone(), budget_detail(bell), None).await;
    editor_edits(&flow, where_room_5);

    flow.press(KeyCode::Char('e')).await;

    let shown = flow.shown();
    assert!(shown.contains("Where: Room 5 (was Room\\u{7}4)"), "{shown}");
}

#[tokio::test]
async fn once_a_waiting_new_events_file_is_open_the_reading_notice_is_gone() {
    let mut flow = new_event_chosen().await;
    editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;

    assert!(flow.shown().contains("Where: Room 5"), "{}", flow.shown());
    assert_ne!(flow.notice(), Some(READING));
}

/// A removal a later deletion replaced gives no notice of its own, but a doubt it leaves always
/// warns, and `z` still takes back the deletion.
#[tokio::test]
async fn a_replaced_removal_answered_last_in_doubt_warns_and_z_still_undoes_the_deletion() {
    let setup = Setup {
        events: vec![provisional(WriteState::Queued), retro()],
        calendars: vec![work_calendar(None)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.press(KeyCode::Char('J')).await;
    assert_eq!(flow.screen.choice.id, Some(-NEW_ROW));
    flow.press(KeyCode::Char('x')).await;
    let removal = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    flow.fake.set_event(budget_detail(retro()));
    flow.press(KeyCode::Char('J')).await;
    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(flow.notice(), Some("deleted \"Retro review\" · z undoes"));
    flow.fake.undo_answer(Ok(undone(true)));

    for result in answers(removal).await {
        flow.screen.update(Msg::Task(result));
    }

    assert_eq!(flow.notice(), Some(UNDO_DOUBT));
    let newest = flow.screen.status.errors().last().map(|e| e.text.clone());
    assert_eq!(newest.as_deref(), Some(UNDO_DOUBT));
    flow.press(KeyCode::Char('z')).await;
    let [deletion] = flow.fake.delete_requests().try_into().unwrap();
    let queued = RowToken {
        row: QUEUED_ROW,
        client_token: deletion.client_token,
    };
    assert_eq!(flow.fake.undo_requests().last(), Some(&vec![queued]));
}

/// Budget sync with its deletion waiting to be sent, as a sync draws it.
fn deletion_waiting() -> EventSummary {
    EventSummary {
        write: Some(WriteMark {
            row: row(DELETE_ROW),
            kind: WriteKind::Delete,
            state: WriteState::Queued,
        }),
        ..budget()
    }
}

/// A newer `e` or `x` drops the read still out even when it is refused, as it is once a sync
/// shows the event's deletion waiting: the older read's late answer opens nothing.
#[tokio::test]
async fn a_refused_e_or_x_drops_the_read_still_out_so_its_late_answer_opens_nothing() {
    for (first, second) in [('e', 'e'), ('e', 'x'), ('x', 'e'), ('x', 'x')] {
        let case = format!("{first} then {second}");
        let mut flow = budget_chosen().await;
        let seen = editor_edits(&flow, to_room_5);
        let read = flow.screen.update(Msg::Key(key(KeyCode::Char(first))));
        flow.fake.set_events(vec![deletion_waiting()], false);
        pass_completes(&mut flow.screen, 2).await;

        flow.press(KeyCode::Char(second)).await;

        assert_eq!(flow.notice(), Some(DELETE_WAITING), "{case}");
        let more = answered(&mut flow, read).await;
        let opens = more.iter().any(|e| matches!(e, Effect::RunEditor { .. }));
        assert!(!opens, "{case}: {more:?}");
        assert!(flow.screen.modal.is_none(), "{case}: no box");
        assert_eq!(flow.files(), Vec::<PathBuf>::new(), "{case}");
        assert!(seen.lock().unwrap().is_empty(), "{case}: no editor ran");
    }
}

/// A sign-in shown while `x`'s read is out keeps its keys: the late answer opens no box.
#[tokio::test]
async fn a_sign_in_shown_while_xs_read_is_out_keeps_its_keys() {
    let mut flow = budget_chosen().await;
    let read = flow.screen.update(Msg::Key(key(KeyCode::Char('x'))));
    let begun = BeginResponse {
        id: PendingId("p1".into()),
        kind: PendingKind::Login,
        url: "https://accounts.example.com/sign-in".into(),
        opened: true,
    };
    let account = "work".into();
    let event = CalendarEvent::Begun {
        account,
        result: Ok(begun),
    };
    flow.screen.update(Msg::Task(TaskResult::Calendar(event)));

    let more = answered(&mut flow, read).await;

    assert!(more.is_empty(), "{more:?}");
    assert!(flow.screen.modal.is_none(), "no delete box");
    assert!(flow.screen.sign_in.is_some(), "the sign-in is still shown");
    assert!(!flow.stage().contains("Reading"), "{}", flow.stage());
}

/// Two waiting new events taken back with no read between: the older removal's answer, which
/// comes first, gives no notice; only the newer one's does, and it names its own event.
#[tokio::test]
async fn an_older_removal_answered_first_says_nothing_and_the_newer_names_its_event() {
    let other = EventSummary {
        id: -OTHER_NEW,
        write: Some(WriteMark {
            row: row(OTHER_NEW),
            kind: WriteKind::Create,
            state: WriteState::Queued,
        }),
        ..retro()
    };
    let setup = Setup {
        events: vec![provisional(WriteState::Queued), other],
        calendars: vec![work_calendar(None)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.press(KeyCode::Char('J')).await;
    flow.press(KeyCode::Char('x')).await;
    let older = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    flow.press(KeyCode::Char('J')).await;
    assert_eq!(flow.screen.choice.id, Some(-OTHER_NEW));
    flow.press(KeyCode::Char('x')).await;
    let newer = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));

    answered(&mut flow, older).await;

    assert_eq!(flow.notice(), None, "the older answer says nothing");
    answered(&mut flow, newer).await;
    let removed = "removed the new event \"Retro review\"";
    assert_eq!(flow.notice(), Some(removed));
    let rows = [NEW_ROW, OTHER_NEW].map(|id| FakeEventWrite::RemoveNew { row: row(id) });
    assert_eq!(flow.fake.event_writes(), rows);
}
