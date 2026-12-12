//! `x` on the chosen event: the checks, the fresh read and the box it opens, the box's keys,
//! `calendar.delete` for the event the box was opened on, its answers' notices with only the
//! newest deletion's said, and hiding while the read is out. And a new event Rail is still
//! adding, taken back with `calendar.undo`, with the doubt it may leave listed in `:errors`.

use crossterm::event::KeyCode;
use rail_core::calendar::model::Response;
use rail_core::config::AccountKind;
use rail_core::ops::{
    CalendarDeleteRequest, CalendarInfo, CalendarUndoResponse, EventSummary, OpError, RowToken,
    UNDO_DOUBT, WriteKind, WriteMark, WriteScope, WriteState,
};

use super::choice_tests::pass_completes;
use super::edit_tests::{BUDGET, READING, answers, budget, budget_detail, chosen, work_calendar};
use super::fixtures::{Setup, organized, timed};
use super::new_event_tests::{Flow, flow_with};
use super::undo::LastWrite;
use crate::tui::app::{Effect, Msg};
use crate::tui::data::FakeEventWrite;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::key;

/// The new event Rail is still adding, drawn under the provisional id `-NEW_ROW`.
pub(super) const NEW_ROW: i64 = 7;
/// The row the fake queues every write as.
pub(super) const QUEUED_ROW: i64 = 1;
/// The second event of the day, after Budget sync, which the account organizes too.
const RETRO: i64 = 32;
const DELETE_HINT: &str = "y delete   n or Esc keep";
const REMOVE_HINT: &str = "y remove   n or Esc keep";
const TOO_LATE: &str =
    "Too late: Rail is adding this event now. Delete it once the next sync shows it.";
/// What `client_token` makes.
const TOKEN_CHARS: usize = 24;

fn row(row: i64) -> RowToken {
    RowToken {
        row,
        client_token: format!("token-{row}"),
    }
}

/// Budget sync as Rail draws it while adding it, its create in `state`.
pub(super) fn provisional(state: WriteState) -> EventSummary {
    EventSummary {
        id: -NEW_ROW,
        write: Some(WriteMark {
            row: row(NEW_ROW),
            kind: WriteKind::Create,
            state,
        }),
        ..budget()
    }
}

/// Retro review, today 17:00 to 17:30 UTC.
pub(super) fn retro() -> EventSummary {
    let at = timed(RETRO, "UTC", "2025-10-10T17:00", "2025-10-10T17:30", "");
    EventSummary {
        when: at.when,
        ..organized(RETRO, "Retro review")
    }
}

/// The undo answer naming the new event's row in `undone`, and in `in_doubt` when `doubt`.
pub(super) fn undone(doubt: bool) -> CalendarUndoResponse {
    CalendarUndoResponse {
        undone: vec![NEW_ROW],
        too_late: Vec::new(),
        in_doubt: if doubt { vec![NEW_ROW] } else { Vec::new() },
    }
}

/// The waiting new event chosen.
pub(super) async fn new_event_chosen() -> Flow {
    chosen(
        provisional(WriteState::Queued),
        budget_detail(budget()),
        None,
    )
    .await
}

/// `x` on the chosen event, its read answered and the box open.
pub(super) async fn boxed(event: EventSummary) -> Flow {
    let mut flow = chosen(event.clone(), budget_detail(event), None).await;
    flow.press(KeyCode::Char('x')).await;
    assert!(flow.shown().contains(DELETE_HINT), "{}", flow.shown());
    flow
}

/// `x` with `event` drawn and read, its calendar writable as `can_write` says: `words`, and
/// nothing read or sent.
async fn refused(event: EventSummary, can_write: bool, words: &str) {
    let setup = Setup {
        events: vec![event.clone()],
        calendars: vec![CalendarInfo {
            can_write,
            ..work_calendar(None)
        }],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.fake.set_event(budget_detail(event));
    flow.press(KeyCode::Char('J')).await;

    flow.press(KeyCode::Char('x')).await;

    assert_eq!(flow.notice(), Some(words));
    assert!(flow.sent_nothing(), "{:?}", flow.fake.event_writes());
    assert!(flow.screen.modal.is_none());
}

#[tokio::test]
async fn x_with_nothing_chosen_says_how_to_choose_and_reads_nothing() {
    let setup = Setup {
        events: vec![budget()],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;

    flow.press(KeyCode::Char('x')).await;

    assert_eq!(flow.notice(), Some("Choose an event first: J or K"));
    assert!(flow.sent_nothing());
}

#[tokio::test]
async fn x_runs_the_checks_with_their_words_and_sends_nothing() {
    let read_only = "work calendar (work) is read-only, so Rail cannot add or change its events.";
    refused(budget(), false, read_only).await;
    let guest = EventSummary {
        my_response: Response::Accepted,
        ..budget()
    };
    let answer_it = "You did not organize this event, so Rail cannot change or delete it; answer \
        it instead.";
    refused(guest, true, answer_it).await;
    let stranger = EventSummary {
        my_response: Response::None,
        ..budget()
    };
    let not_yours = "You did not organize this event, so Rail cannot change or delete it.";
    refused(stranger, true, not_yours).await;
    for state in [WriteState::Queued, WriteState::Sending] {
        let doomed = EventSummary {
            write: Some(WriteMark {
                row: row(4),
                kind: WriteKind::Delete,
                state,
            }),
            ..budget()
        };
        let waiting = "This event is waiting to be deleted; undo the delete first.";
        refused(doomed, true, waiting).await;
    }
}

#[tokio::test]
async fn x_reads_first_and_the_box_opens_on_the_answer_saying_who_is_told() {
    let mut flow = chosen(budget(), budget_detail(budget()), None).await;

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('x'))));
    assert_eq!(flow.notice(), Some(READING));
    assert!(flow.screen.modal.is_none(), "the box waits for the read");
    for result in answers(effects).await {
        flow.screen.update(Msg::Task(result));
    }

    assert_eq!(
        flow.fake.event_writes(),
        [FakeEventWrite::ReadForWrite { event: BUDGET }]
    );
    assert_eq!(flow.notice(), None);
    let shown = flow.shown();
    for row in [
        "Delete event",
        "Budget sync",
        "Fri 10 Oct 2025, 15:30 to 16:00",
        "Calendar: work calendar (work)",
        "2 guests are told it is cancelled.",
        DELETE_HINT,
    ] {
        assert!(shown.contains(row), "{row}: {shown}");
    }
    assert!(!shown.contains("s delete:"), "{shown}");
    assert!(flow.stage().contains("Delete"), "{}", flow.stage());
}

#[tokio::test]
async fn y_sends_the_deletion_with_grace_and_z_takes_it_back() {
    let mut flow = boxed(budget()).await;

    flow.press(KeyCode::Char('y')).await;

    let [request] = flow.fake.delete_requests().try_into().unwrap();
    let token = request.client_token.clone();
    assert_eq!(token.len(), TOKEN_CHARS);
    let expected = CalendarDeleteRequest {
        event: BUDGET,
        scope: WriteScope::One,
        grace: true,
        client_token: token.clone(),
    };
    assert!(request == expected, "{request:?}");
    assert_eq!(flow.notice(), Some("deleted \"Budget sync\" · z undoes"));
    assert!(flow.screen.modal.is_none());
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
    flow.press(KeyCode::Char('z')).await;
    let queued = RowToken {
        row: QUEUED_ROW,
        client_token: token,
    };
    assert_eq!(flow.fake.undo_requests(), [vec![queued]]);
}

#[tokio::test]
async fn a_repeating_event_offers_the_series_and_s_deletes_it_whole() {
    let repeating = EventSummary {
        recurring: true,
        ..budget()
    };
    let mut flow = boxed(repeating).await;
    let shown = flow.shown();
    assert!(shown.contains("s delete: this occurrence"), "{shown}");
    assert!(shown.contains("15:30 to 16:00, repeats"), "{shown}");

    flow.press(KeyCode::Char('s')).await;
    assert!(flow.shown().contains("s delete: the whole series"));
    flow.press(KeyCode::Char('y')).await;

    let [request] = flow.fake.delete_requests().try_into().unwrap();
    assert_eq!(request.scope, WriteScope::Series);
    let words = "deleted \"Budget sync\" for the series · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn n_q_and_esc_keep_the_event_and_send_nothing() {
    for code in [
        KeyCode::Char('n'),
        KeyCode::Char('N'),
        KeyCode::Char('q'),
        KeyCode::Esc,
    ] {
        let mut flow = boxed(budget()).await;
        assert!(flow.shown().contains("Delete event"), "{code:?}");

        flow.press(code).await;

        assert!(flow.screen.modal.is_none(), "{code:?}");
        assert!(flow.fake.delete_requests().is_empty(), "{code:?}");
        assert!(flow.stage().contains("Idle"), "{code:?}: {}", flow.stage());
    }
}

#[tokio::test]
async fn the_box_deletes_the_event_it_was_opened_on_after_the_choice_clears() {
    let mut flow = boxed(budget()).await;
    flow.fake.set_events(vec![retro()], false);
    pass_completes(&mut flow.screen, 2).await;
    assert_eq!(
        flow.screen.choice.id, None,
        "the re-read cleared the choice"
    );

    flow.press(KeyCode::Char('y')).await;

    let [request] = flow.fake.delete_requests().try_into().unwrap();
    assert_eq!(request.event, BUDGET);
}

#[tokio::test]
async fn hiding_the_screen_while_the_read_is_out_opens_no_box() {
    let mut flow = chosen(budget(), budget_detail(budget()), None).await;
    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('x'))));

    flow.screen.hidden();
    for result in answers(effects).await {
        flow.screen.update(Msg::Task(result));
    }

    assert!(flow.screen.modal.is_none());
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
    flow.screen.showing();
    flow.press(KeyCode::Char('x')).await;
    assert!(flow.shown().contains("Delete event"));
}

#[tokio::test]
async fn the_checks_run_again_on_the_fresh_read() {
    let fresh = EventSummary {
        my_response: Response::Tentative,
        ..budget()
    };
    let mut flow = chosen(budget(), budget_detail(fresh), None).await;

    flow.press(KeyCode::Char('x')).await;

    let words = "You did not organize this event, so Rail cannot change or delete it; answer it \
        instead.";
    assert_eq!(flow.notice(), Some(words));
    assert!(flow.screen.modal.is_none());
}

#[tokio::test]
async fn a_failed_read_says_why_and_opens_no_box() {
    let mut flow = chosen(budget(), budget_detail(budget()), None).await;
    flow.fake.fail_event("the store is busy");

    flow.press(KeyCode::Char('x')).await;

    let why = error_line(&OpError::internal("the store is busy"));
    let words = format!("Could not read the event: {why}");
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
    assert!(flow.screen.modal.is_none());
}

#[tokio::test]
async fn a_refused_deletion_says_why() {
    let mut flow = boxed(budget()).await;
    let refusal = OpError::invalid_input("This event is waiting to be deleted.");
    flow.fake.delete_answer(Err(refusal.clone()));

    flow.press(KeyCode::Char('y')).await;

    let words = format!("Could not delete the event: {}", error_line(&refusal));
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
    flow.press(KeyCode::Char('z')).await;
    assert_eq!(flow.notice(), Some("Nothing to undo."));
}

/// Budget sync and Retro review drawn, Budget sync's deletion sent but not answered, then
/// Retro review's: the first deletion's effects, and the second's.
async fn two_deletions() -> (Flow, Vec<Effect>, Vec<Effect>) {
    let setup = Setup {
        events: vec![budget(), retro()],
        calendars: vec![work_calendar(None)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.fake.set_event(budget_detail(budget()));
    flow.press(KeyCode::Char('J')).await;
    flow.press(KeyCode::Char('x')).await;
    let first = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    flow.fake.set_event(budget_detail(retro()));
    flow.press(KeyCode::Char('J')).await;
    assert_eq!(flow.screen.choice.id, Some(RETRO));
    flow.press(KeyCode::Char('x')).await;
    let second = flow.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    (flow, first, second)
}

/// The deletion `effects` start run, and each answer reaches the screen, which sends nothing
/// more for it: no undo either.
async fn answered_quietly(flow: &mut Flow, effects: Vec<Effect>) {
    for result in answers(effects).await {
        let more = flow.screen.update(Msg::Task(result));
        assert!(more.is_empty(), "an answer sends nothing: {more:?}");
    }
}

#[tokio::test]
async fn a_second_deletion_takes_the_first_ones_notice_and_its_undo() {
    let (mut flow, first, second) = two_deletions().await;
    let errors = flow.screen.status.errors().count();

    answered_quietly(&mut flow, first).await;
    assert_eq!(flow.notice(), None, "the first deletion says nothing");
    answered_quietly(&mut flow, second).await;

    assert_eq!(flow.notice(), Some("deleted \"Retro review\" · z undoes"));
    let requests = flow.fake.delete_requests();
    let events: Vec<i64> = requests.iter().map(|request| request.event).collect();
    assert_eq!(events, [BUDGET, RETRO], "both deletions reached the daemon");
    // `z` takes back the newest deletion only: the first stays queued, and `:errors` gains
    // nothing.
    flow.press(KeyCode::Char('z')).await;
    let queued = RowToken {
        row: QUEUED_ROW,
        client_token: requests[1].client_token.clone(),
    };
    assert_eq!(flow.fake.undo_requests(), [vec![queued]]);
    assert_eq!(flow.screen.status.errors().count(), errors);
}

#[tokio::test]
async fn a_first_deletion_answered_last_leaves_the_seconds_notice_and_undo() {
    let (mut flow, first, second) = two_deletions().await;
    let errors = flow.screen.status.errors().count();

    answered_quietly(&mut flow, second).await;
    answered_quietly(&mut flow, first).await;

    assert_eq!(flow.notice(), Some("deleted \"Retro review\" · z undoes"));
    // The fake records each request as its job runs, and the second ran first.
    let requests = flow.fake.delete_requests();
    let events: Vec<i64> = requests.iter().map(|request| request.event).collect();
    assert_eq!(events, [RETRO, BUDGET], "both deletions reached the daemon");
    flow.press(KeyCode::Char('z')).await;
    let queued = RowToken {
        row: QUEUED_ROW,
        client_token: requests[0].client_token.clone(),
    };
    assert_eq!(flow.fake.undo_requests(), [vec![queued]]);
    assert_eq!(flow.screen.status.errors().count(), errors);
}

#[tokio::test]
async fn a_replaced_deletion_that_is_refused_still_says_why() {
    let (mut flow, first, _second) = two_deletions().await;
    let refusal = OpError::invalid_input("The event changed since Rail read it.");
    flow.fake.delete_answer(Err(refusal.clone()));

    for result in answers(first).await {
        flow.screen.update(Msg::Task(result));
    }

    let words = format!("Could not delete the event: {}", error_line(&refusal));
    assert_eq!(flow.notice(), Some(words.as_str()));
}

#[tokio::test]
async fn x_on_a_waiting_new_event_opens_its_box_at_once_and_y_takes_it_back() {
    let mut flow = new_event_chosen().await;
    let errors = flow.screen.status.errors().count();

    flow.press(KeyCode::Char('x')).await;

    assert!(flow.sent_nothing(), "{:?}", flow.fake.event_writes());
    let shown = flow.shown();
    for row in [
        "Remove the new event",
        "Budget sync",
        "Fri 10 Oct 2025, 15:30 to 16:00",
        "Calendar: work calendar (work)",
        "Rail has not confirmed it with Google Calendar yet.",
        REMOVE_HINT,
    ] {
        assert!(shown.contains(row), "{row}: {shown}");
    }
    assert!(!shown.contains("s delete:"), "{shown}");
    flow.press(KeyCode::Char('s')).await;
    flow.press(KeyCode::Char('y')).await;
    let remove = FakeEventWrite::RemoveNew { row: row(NEW_ROW) };
    assert_eq!(flow.fake.event_writes(), [remove]);
    assert_eq!(flow.fake.undo_requests(), [vec![row(NEW_ROW)]]);
    assert_eq!(flow.notice(), Some("removed the new event \"Budget sync\""));
    assert_eq!(
        flow.screen.status.errors().count(),
        errors,
        "no :errors entry"
    );
}

#[tokio::test]
async fn the_new_events_box_names_microsoft_365_on_its_accounts() {
    let mut flow = new_event_chosen().await;
    flow.screen.accounts[0].kind = AccountKind::M365;

    flow.press(KeyCode::Char('x')).await;

    let shown = flow.shown();
    let words = "Rail has not confirmed it with Microsoft 365 yet.";
    assert!(shown.contains(words), "{shown}");
}

#[tokio::test]
async fn x_on_a_new_event_in_doubt_removes_it_and_lists_the_doubt_in_errors() {
    let mut flow = new_event_chosen().await;
    flow.fake.undo_answer(Ok(undone(true)));

    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.notice(), Some("removed the new event \"Budget sync\""));
    assert!(!flow.screen.status.notice_is_error());
    let newest = flow.screen.status.errors().last().map(|e| e.text.clone());
    assert_eq!(newest.as_deref(), Some(UNDO_DOUBT));
}

#[tokio::test]
async fn x_on_a_new_event_not_in_doubt_lists_nothing() {
    let mut flow = new_event_chosen().await;
    flow.fake.undo_answer(Ok(undone(false)));

    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.notice(), Some("removed the new event \"Budget sync\""));
    assert_eq!(flow.screen.status.errors().count(), 0);
}

#[tokio::test]
async fn removing_the_new_event_spends_the_undo_that_held_it() {
    let mut flow = new_event_chosen().await;
    let tick = flow.screen.tick;
    flow.screen
        .answers
        .set_write(LastWrite::new(row(NEW_ROW), None, tick));

    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;
    flow.press(KeyCode::Char('z')).await;

    assert_eq!(flow.notice(), Some("Nothing to undo."));
    assert_eq!(flow.fake.undo_requests(), [vec![row(NEW_ROW)]]);
}

#[tokio::test]
async fn a_removal_too_late_says_so() {
    let mut flow = new_event_chosen().await;
    let late = CalendarUndoResponse {
        undone: Vec::new(),
        too_late: vec![NEW_ROW],
        in_doubt: Vec::new(),
    };
    flow.fake.undo_answer(Ok(late));

    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.notice(), Some(TOO_LATE));
}

#[tokio::test]
async fn a_failed_removal_says_why() {
    let mut flow = new_event_chosen().await;
    let refusal = OpError::internal("the store is busy");
    flow.fake.undo_answer(Err(refusal.clone()));

    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;

    let words = format!("Could not remove the new event: {}", error_line(&refusal));
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
}

#[tokio::test]
async fn x_on_a_new_event_being_sent_or_sent_is_too_late_at_once() {
    for state in [WriteState::Sending, WriteState::Sent] {
        let mut flow = chosen(provisional(state), budget_detail(budget()), None).await;

        flow.press(KeyCode::Char('x')).await;

        assert_eq!(flow.notice(), Some(TOO_LATE), "{state:?}");
        assert!(flow.screen.modal.is_none(), "{state:?}");
        assert!(flow.sent_nothing(), "{state:?}");
    }
}

#[tokio::test]
async fn x_on_a_new_event_without_its_mark_says_rail_is_still_adding_it() {
    let unmarked = EventSummary {
        write: None,
        ..provisional(WriteState::Queued)
    };
    let mut flow = chosen(unmarked, budget_detail(budget()), None).await;

    flow.press(KeyCode::Char('x')).await;

    assert_eq!(flow.notice(), Some(rail_core::ops::PROVISIONAL));
    assert!(flow.screen.modal.is_none());
    assert!(flow.sent_nothing());
}

#[tokio::test]
async fn the_delete_flow_shows_in_debug_by_its_stage_alone() {
    let flow = boxed(budget()).await;

    let debug = flow.stage();

    assert!(debug.contains("Delete"), "{debug}");
    for secret in ["Budget", "sam@", "Agenda", "token"] {
        assert!(!debug.contains(secret), "{secret}: {debug}");
    }
}
