//! The checks around `e`, `x`, `n` and `:errors` `e` that the main flows leave out: the
//! calendars not read yet, a zone without a name, an event whose calendar or account Rail does
//! not have (a stored event, a waiting new event, and a failed change reopened from `:errors`),
//! a body other than the events, `n` while a read is out, the target a box holds after the
//! choice changes, the Teams rule by account kind, a change mark that is not a deletion, and `z`
//! after a removal.

use std::path::PathBuf;

use crossterm::event::KeyCode;
use jiff::tz::{Offset, TimeZone};
use rail_core::config::AccountKind;
use rail_core::ops::{EventSummary, WriteKind, WriteMark, WriteState};

use super::choice_tests::pass_completes;
use super::delete_tests::{NEW_ROW, new_event_chosen, provisional};
use super::edit_tests::{
    BUDGET, READING, answers, budget, budget_chosen, budget_detail, chosen, editor_edits,
    to_room_5, work_calendar,
};
use super::fixtures::{Answers, Setup, WIDE, calendar};
use super::frame::Body;
use super::new_event::UNREAD;
use super::new_event_tests::{Flow, flow_with};
use super::reopen_tests::{
    FAILED_ROW, errors_offering_the_failed_change, failed_change, failed_chosen, new_change, row,
};
use super::undo::LastWrite;
use crate::tui::app::Msg;
use crate::tui::clock::Clock;
use crate::tui::data::{FakeEventWrite, FakeRead};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, key, settle};

/// The words for an event whose calendar or account Rail does not have.
const NOT_HELD: &str =
    "Rail does not have this event's calendar or account, so it cannot change it.";
/// The row of a write `z` holds that is not the new event's.
const OTHER_ROW: i64 = 3;

/// A clock in a zone with no IANA name.
fn nameless() -> Clock {
    let offset = Offset::from_hours(2).expect("a valid offset");
    Clock::fixed(NOW, TimeZone::fixed(offset))
}

/// Budget sync, repeating.
fn repeating() -> EventSummary {
    EventSummary {
        recurring: true,
        ..budget()
    }
}

/// How many `calendar.list` reads the screen has sent.
fn list_reads(flow: &Flow) -> usize {
    let reads = flow.fake.reads.lock().unwrap();
    let is_list = |read: &&FakeRead| matches!(read, FakeRead::List { .. });
    reads.iter().filter(is_list).count()
}

/// `event` drawn and chosen on a calendar `calendar.list` did not give: the list gave only
/// home's calendar.
async fn on_an_unlisted_calendar(event: EventSummary) -> Flow {
    let id = event.id;
    let setup = Setup {
        events: vec![event],
        calendars: vec![calendar(2, "home", None, WIDE)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.fake.set_event(budget_detail(budget()));
    flow.press(KeyCode::Char('J')).await;
    assert_eq!(flow.screen.choice.id, Some(id));
    flow
}

#[tokio::test]
async fn e_in_errors_after_the_list_failed_says_so_and_asks_for_the_list_again() {
    let mut flow = flow_with(Setup {
        answers: Answers::Failed("the store is busy"),
        ..Setup::october()
    })
    .await;
    errors_offering_the_failed_change(&mut flow).await;
    let lists = list_reads(&flow);

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));

    assert_eq!(flow.notice(), Some(UNREAD));
    settle(&mut flow.screen, effects).await;
    assert_eq!(list_reads(&flow), lists + 1, "the list asked for again");
    assert!(flow.sent_nothing(), "{:?}", flow.fake.event_writes());
}

#[tokio::test]
async fn e_in_errors_in_a_zone_without_a_name_refuses_and_reads_no_change() {
    let mut flow = failed_chosen(failed_change()).await;
    errors_offering_the_failed_change(&mut flow).await;
    flow.screen.ctx.clock = nameless();

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));

    assert_eq!(
        flow.notice(),
        Some("Rail can't tell your time zone's name.")
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert!(flow.sent_nothing(), "{:?}", flow.fake.event_writes());
}

#[tokio::test]
async fn e_on_an_event_whose_calendar_rail_lacks_says_so_after_the_read() {
    let mut flow = on_an_unlisted_calendar(budget()).await;
    let seen = editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;

    assert_eq!(flow.notice(), Some(NOT_HELD));
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn x_on_an_event_whose_calendar_rail_lacks_says_so_and_opens_no_box() {
    let mut flow = on_an_unlisted_calendar(budget()).await;

    flow.press(KeyCode::Char('x')).await;

    assert_eq!(flow.notice(), Some(NOT_HELD));
    assert!(flow.screen.modal.is_none(), "no delete box");
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
}

#[tokio::test]
async fn x_on_a_waiting_new_event_whose_calendar_rail_lacks_says_so_and_takes_nothing_back() {
    let mut flow = on_an_unlisted_calendar(provisional(WriteState::Queued)).await;

    flow.press(KeyCode::Char('x')).await;

    assert_eq!(flow.notice(), Some(NOT_HELD));
    assert!(flow.screen.modal.is_none(), "no remove box");
    assert!(flow.sent_nothing(), "{:?}", flow.fake.event_writes());
}

#[tokio::test]
async fn e_on_a_waiting_new_event_whose_calendar_rail_lacks_says_so_after_its_change_is_read() {
    let mut flow = on_an_unlisted_calendar(provisional(WriteState::Queued)).await;
    flow.fake.change_answer(Ok(new_change()));
    let seen = editor_edits(&flow, str::to_string);

    flow.press(KeyCode::Char('e')).await;

    let change = FakeEventWrite::Change { row: row(NEW_ROW) };
    assert_eq!(flow.fake.event_writes(), [change]);
    assert_eq!(flow.notice(), Some(NOT_HELD));
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn e_in_errors_on_a_failed_change_whose_calendar_rail_lacks_says_so_after_the_reads() {
    let mut flow = on_an_unlisted_calendar(budget()).await;
    flow.fake.change_answer(Ok(failed_change()));
    errors_offering_the_failed_change(&mut flow).await;
    let seen = editor_edits(&flow, str::to_string);

    flow.press(KeyCode::Char('e')).await;

    let change = FakeEventWrite::Change {
        row: row(FAILED_ROW),
    };
    let read = FakeEventWrite::ReadForWrite { event: BUDGET };
    assert_eq!(flow.fake.event_writes(), [change, read]);
    assert_eq!(flow.notice(), Some(NOT_HELD));
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

/// Before `calendar.list` answers, `e` and `x` say so; the list is asked for again only when
/// none is out. Budget sync is chosen by its id, as no read has drawn it.
#[tokio::test]
async fn e_and_x_before_the_list_answers_say_so_and_ask_again_only_when_none_is_out() {
    let cases = [
        (Answers::Held, 0),
        (Answers::Failed("the store is busy"), 1),
    ];
    for code in ['e', 'x'] {
        for (answers, again) in cases {
            let setup = Setup {
                events: vec![budget()],
                answers,
                ..Setup::october()
            };
            let mut flow = flow_with(setup).await;
            flow.screen.choice.id = Some(BUDGET);
            let lists = list_reads(&flow);

            let effects = flow.screen.update(Msg::Key(key(KeyCode::Char(code))));

            let case = format!("{code} {answers:?}");
            assert_eq!(flow.notice(), Some(UNREAD), "{case}");
            settle(&mut flow.screen, effects).await;
            assert_eq!(list_reads(&flow), lists + again, "{case}");
            assert!(
                flow.sent_nothing(),
                "{case}: {:?}",
                flow.fake.event_writes()
            );
        }
    }
}

#[tokio::test]
async fn e_and_x_over_a_body_other_than_the_events_do_nothing() {
    for code in ['e', 'x'] {
        let mut flow = budget_chosen().await;
        flow.screen.ctx.clock = nameless();
        assert_eq!(flow.screen.body(), Body::NoZoneName);

        let effects = flow.screen.update(Msg::Key(key(KeyCode::Char(code))));

        assert!(effects.is_empty(), "{code}: {effects:?}");
        assert_eq!(flow.notice(), None, "{code}");
        assert!(flow.screen.modal.is_none(), "{code}");
        assert!(
            flow.sent_nothing(),
            "{code}: {:?}",
            flow.fake.event_writes()
        );
    }
}

#[tokio::test]
async fn n_while_es_read_is_out_drops_it_and_the_picker_keeps_its_keys() {
    let setup = Setup {
        events: vec![budget()],
        calendars: vec![work_calendar(None), calendar(2, "home", None, WIDE)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.fake.set_event(budget_detail(budget()));
    flow.press(KeyCode::Char('J')).await;
    let seen = editor_edits(&flow, to_room_5);
    let read = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));

    flow.press(KeyCode::Char('n')).await;
    assert!(
        matches!(flow.screen.modal, Some(Modal::Picker(_))),
        "n opens the picker"
    );
    assert!(!flow.stage().contains("Reading"), "{}", flow.stage());
    let mut more = Vec::new();
    for result in answers(read).await {
        more.extend(flow.screen.update(Msg::Task(result)));
    }

    assert!(more.is_empty(), "{more:?}");
    assert!(
        matches!(flow.screen.modal, Some(Modal::Picker(_))),
        "the picker stays"
    );
    assert!(seen.lock().unwrap().is_empty(), "no editor ran");
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert_ne!(flow.notice(), Some(READING));
}

#[tokio::test]
async fn the_new_events_box_removes_the_row_it_was_opened_on_after_the_choice_clears() {
    let mut flow = new_event_chosen().await;
    flow.press(KeyCode::Char('x')).await;
    flow.fake.set_events(Vec::new(), false);
    pass_completes(&mut flow.screen, 2).await;
    assert_eq!(
        flow.screen.choice.id, None,
        "the re-read cleared the choice"
    );

    flow.press(KeyCode::Char('y')).await;

    let remove = FakeEventWrite::RemoveNew { row: row(NEW_ROW) };
    assert_eq!(flow.fake.event_writes(), [remove]);
}

#[tokio::test]
async fn the_scope_box_edits_the_event_it_was_opened_on_after_the_choice_clears() {
    let mut flow = chosen(repeating(), budget_detail(repeating()), None).await;
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;
    flow.fake.set_events(Vec::new(), false);
    pass_completes(&mut flow.screen, 2).await;
    assert_eq!(
        flow.screen.choice.id, None,
        "the re-read cleared the choice"
    );

    flow.press(KeyCode::Enter).await;
    flow.press(KeyCode::Char('y')).await;

    let updates = flow.fake.update_requests();
    let events: Vec<i64> = updates.iter().map(|update| update.event).collect();
    assert_eq!(events, [BUDGET]);
}

/// The description rule needs both: a Google event with a link, and a Microsoft 365 event
/// without one, take a description change.
#[tokio::test]
async fn a_description_change_is_refused_only_on_microsoft_365_with_a_meeting_link() {
    let meet = EventSummary {
        join_url: Some("https://meet.google.com/abc-defg-hij".to_string().into()),
        ..budget()
    };
    for (event, kind) in [(meet, AccountKind::Gmail), (budget(), AccountKind::M365)] {
        let mut flow = chosen(event.clone(), budget_detail(event), None).await;
        flow.screen.accounts[0].kind = kind;
        editor_edits(&flow, |text| {
            text.replace("Agenda to follow.", "New agenda.")
        });

        flow.press(KeyCode::Char('e')).await;
        flow.press(KeyCode::Char('y')).await;

        let updates = flow.fake.update_requests();
        assert_eq!(updates.len(), 1, "{kind:?}: {}", flow.shown());
    }
}

#[tokio::test]
async fn e_on_an_event_with_a_queued_change_reads_it_and_says_nothing_of_a_deletion() {
    let changed = EventSummary {
        write: Some(WriteMark {
            row: row(OTHER_ROW),
            kind: WriteKind::Update,
            state: WriteState::Queued,
        }),
        ..budget()
    };
    let mut flow = chosen(changed.clone(), budget_detail(changed), None).await;
    editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;

    let read = FakeEventWrite::ReadForWrite { event: BUDGET };
    assert_eq!(flow.fake.event_writes(), [read]);
    let waiting = "This event is waiting to be deleted; undo the delete first.";
    assert_ne!(flow.notice(), Some(waiting));
    assert!(flow.shown().contains("Save changes"), "{}", flow.shown());
}

#[tokio::test]
async fn a_removal_leaves_z_on_another_writes_row() {
    let mut flow = new_event_chosen().await;
    let tick = flow.screen.tick;
    flow.screen
        .answers
        .set_write(LastWrite::new(row(OTHER_ROW), None, tick));

    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;
    flow.press(KeyCode::Char('z')).await;

    let undos = flow.fake.undo_requests();
    assert_eq!(undos, [vec![row(NEW_ROW)], vec![row(OTHER_ROW)]]);
}
