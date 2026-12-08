//! The details' note reads: a reply that clears the choice reads the day's note; a read after a
//! failed one says it is reading; the block waits for a new range's notes and comes back without
//! a second read; and a new day shows its details from the top. Then what holds already: a held
//! note stays while it is read again and gives way to a new subject's read; an older answer is
//! dropped; a good notes reply leaves another read's notice; the title's order; a line whose
//! `more` changes reads again; nothing is read while the calendar is hidden; a good or missing
//! answer takes the block away; and with the daemon lost a new day shows no note.

use crossterm::event::KeyCode;
use jiff::civil::Date;
use rail_core::ops::{CalendarEventsResponse, NoteBody, NoteTarget, NotesReply, OpError};

use super::CalendarScreen;
use super::fixtures::{Setup, day_note, note_body, october, press, rows};
use super::inspector_fixtures::{beside, budget_sync, details, inspector};
use super::note_details_tests::{BUDGET_NOTE, block, budget_body, note_targets, typed};
use super::notes_tests::{answer, note_reads, noted, october_notes, pass};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{
    CalendarEvent, DaemonEvent, FakeCalendar, FakeNoteRead, FakeRead, NoteEvent,
};
use crate::tui::screen::Screen;
use crate::tui::test_util::settle;

const BUDGET_SYNC: i64 = 5;
const STORE_BUSY: &str = "the store is busy";
const WEDNESDAY: &str = "2025-10-08";
const FRIDAY: &str = "2025-10-10";
/// Wednesday's note as `calendar.note` gives it, and its block in the details.
const WEDNESDAY_NOTE: &str = "Bring the budget sheet.\nAnd the pens.";
const WEDNESDAY_BLOCK: [&str; 3] = [
    "Your note for Wed 8 Oct (a edits):",
    "Bring the budget sheet.",
    "And the pens.",
];
/// The details' last row with nothing chosen and the grid focused.
const HOW_TO_CHOOSE: &str = "J or K chooses an event; Enter opens it.";

fn day(day: &str) -> NoteTarget {
    NoteTarget::Day { day: day.into() }
}

fn event(id: i64) -> NoteTarget {
    NoteTarget::Event { id }
}

/// `calendar.note` answers Wednesday's note.
fn wednesday_note(fake: &FakeCalendar) {
    fake.set_note(Some(note_body(WEDNESDAY_NOTE, None, None)));
}

/// `msg`, as the screen gets it, and what it sets off.
async fn deliver(screen: &mut CalendarScreen, msg: Msg) {
    let effects = screen.update(msg);
    settle(screen, effects).await;
}

fn calendar(event: CalendarEvent) -> Msg {
    Msg::Task(TaskResult::Calendar(event))
}

/// The newest `calendar.notes` request: its number and days.
fn last_notes(fake: &FakeCalendar) -> (u64, (Date, Date)) {
    let reads = note_reads(fake);
    let notes = reads.iter().rev().find_map(|read| match read {
        FakeNoteRead::Notes { id, range, .. } => Some((*id, *range)),
        FakeNoteRead::Note { .. } => None,
    });
    notes.expect("a notes read")
}

/// The newest `calendar.events` request: its number and days.
fn last_events(fake: &FakeCalendar) -> (u64, (Date, Date)) {
    let reads = fake.reads.lock().unwrap();
    let events = reads.iter().rev().find_map(|read| match read {
        FakeRead::Events { id, range, .. } => Some((*id, *range)),
        FakeRead::List { .. } | FakeRead::Event { .. } => None,
    });
    events.expect("an events read")
}

/// The numbers of the `calendar.note` requests, oldest first.
fn note_ids(fake: &FakeCalendar) -> Vec<u64> {
    let reads = note_reads(fake);
    let ids = reads.iter().filter_map(|read| match read {
        FakeNoteRead::Note { id, .. } => Some(*id),
        FakeNoteRead::Notes { .. } => None,
    });
    ids.collect()
}

/// `calendar.note`'s answer to request `id`, by hand.
fn note_answer(id: u64, note: NoteBody) -> Msg {
    let result = Ok(Some(note));
    calendar(CalendarEvent::Notes(NoteEvent::Note { id, result }))
}

fn wednesday_block() -> Vec<String> {
    WEDNESDAY_BLOCK.map(String::from).to_vec()
}

/// Budget sync, chosen, is gone from the daemon: the choice clears, and Wednesday's note is read
/// and drawn.
#[tokio::test]
async fn an_event_read_that_clears_the_choice_reads_the_days_note() {
    let (mut screen, fake) = beside(noted()).await;
    fake.missing_event();
    wednesday_note(&fake);

    typed(&mut screen, "hhJ").await;

    let targets = [day(WEDNESDAY), event(BUDGET_SYNC), day(WEDNESDAY)];
    assert_eq!(note_targets(&fake), targets);
    let shown = details(&inspector(&screen));
    assert_eq!(shown.get(..3), Some(&wednesday_block()[..]));
}

/// A pass's events reply without Budget sync clears the choice, and Wednesday's note is read.
#[tokio::test]
async fn an_events_reply_that_clears_the_choice_reads_the_days_note() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    typed(&mut screen, "hhJ").await;
    fake.hold_reads();
    pass(&mut screen, 2).await;
    let (notes_id, notes_range) = last_notes(&fake);
    let (events_id, range) = last_events(&fake);
    let events = october().into_iter().filter(|e| e.id != BUDGET_SYNC);
    let reply = CalendarEventsResponse {
        events: events.collect(),
        truncated: false,
    };

    deliver(&mut screen, answer(notes_id, notes_range, october_notes())).await;
    let result = Ok(reply);
    let events = CalendarEvent::Events {
        id: events_id,
        range,
        result,
    };
    deliver(&mut screen, calendar(events)).await;

    let targets = [
        day(WEDNESDAY),
        event(BUDGET_SYNC),
        event(BUDGET_SYNC),
        day(WEDNESDAY),
    ];
    assert_eq!(note_targets(&fake), targets);
}

/// Budget sync's note failed to read; read again after a pass, it says it is reading.
#[tokio::test]
async fn a_note_read_again_after_a_failed_read_says_it_is_reading() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.fail_note(STORE_BUSY);
    typed(&mut screen, "hhJ").await;
    fake.set_note(Some(budget_body(BUDGET_NOTE)));
    fake.hold_reads();

    pass(&mut screen, 2).await;

    assert_eq!(
        block(&screen, 3),
        ["Your note (a edits):", "Reading your note…", ""]
    );
}

/// While the week's notes are read, Wednesday's block waits for them; their reply brings it back
/// without a second `calendar.note`.
#[tokio::test]
async fn the_days_note_waits_for_the_new_ranges_notes() {
    let (mut screen, fake) = beside(noted()).await;
    wednesday_note(&fake);
    typed(&mut screen, "hh").await;
    fake.hold_reads();

    typed(&mut screen, "w").await;
    let waiting = details(&inspector(&screen));
    let (id, range) = last_notes(&fake);
    deliver(&mut screen, answer(id, range, october_notes())).await;

    let blocked = waiting.iter().any(|row| row.starts_with("Your note for"));
    assert!(!blocked, "{waiting:?}");
    let shown = details(&inspector(&screen));
    assert_eq!(shown.get(..3), Some(&wednesday_block()[..]));
    assert_eq!(note_targets(&fake), [day(WEDNESDAY)]);
}

/// Nothing chosen, Wednesday's long note scrolled to its end in the focused details, then the
/// grid's `l`: Thursday's details show from their top.
#[tokio::test]
async fn a_new_day_shows_its_details_from_the_top() {
    let (mut screen, fake) = beside(noted()).await;
    let lines: Vec<String> = (1..=40).map(|n| format!("line {n}")).collect();
    fake.set_note(Some(note_body(&lines.join("\n"), None, None)));
    typed(&mut screen, "hh").await;
    press(&mut screen, KeyCode::Tab).await;
    // A draw gives the scroll keys the details' height.
    rows(&screen, 150, 40);
    press(&mut screen, KeyCode::End).await;
    press(&mut screen, KeyCode::Tab).await;

    typed(&mut screen, "l").await;

    assert_eq!(
        details(&inspector(&screen)),
        ["a writes a note for this day.", "", HOW_TO_CHOOSE]
    );
}

/// In Agenda over a month without events, Saturday's long note scrolled to its end in the
/// focused details, then `l` to Sunday, which also has only a note: nothing is chosen before or
/// after, and Sunday's details show from their top.
#[tokio::test]
async fn in_agenda_a_new_day_with_only_a_note_shows_its_details_from_the_top() {
    let days = vec![
        day_note("2025-10-11", "line 1"),
        day_note("2025-10-12", "line 1"),
    ];
    let notes = NotesReply {
        days,
        events: Vec::new(),
        truncated: false,
    };
    let setup = Setup {
        notes,
        ..Setup::on("2025-10-10", Vec::new())
    };
    let (mut screen, fake) = beside(setup).await;
    let lines: Vec<String> = (1..=40).map(|n| format!("line {n}")).collect();
    fake.set_note(Some(note_body(&lines.join("\n"), None, None)));
    typed(&mut screen, "lA").await;
    press(&mut screen, KeyCode::Tab).await;
    // A draw gives the scroll keys the details' height.
    rows(&screen, 150, 40);
    press(&mut screen, KeyCode::End).await;
    press(&mut screen, KeyCode::Tab).await;

    typed(&mut screen, "l").await;

    let shown = inspector(&screen);
    assert_eq!(
        shown.first().map(String::as_str),
        Some("Your note for Sun 12 Oct (a edits):")
    );
}

/// Budget sync's note stays drawn while a pass reads it again.
#[tokio::test]
async fn a_held_note_stays_drawn_while_it_is_read_again() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.set_note(Some(budget_body(BUDGET_NOTE)));
    typed(&mut screen, "hhJ").await;
    fake.hold_reads();

    pass(&mut screen, 2).await;

    let targets = [day(WEDNESDAY), event(BUDGET_SYNC), event(BUDGET_SYNC)];
    assert_eq!(note_targets(&fake), targets, "the second read is out");
    let block_rows = ["Your note (a edits):", "Ask for Q4.", "Then hiring."];
    assert_eq!(block(&screen, 3), block_rows);
}

/// Wednesday, Budget sync, then Wednesday again with every read held: Budget sync's late answer
/// is dropped, and the newest read's answer is drawn.
#[tokio::test]
async fn an_answer_to_an_older_note_read_is_dropped() {
    let (mut screen, fake) = beside(noted()).await;
    fake.hold_reads();
    typed(&mut screen, "hhJ").await;
    press(&mut screen, KeyCode::Esc).await;
    let ids = note_ids(&fake);
    let &[_, budget, wednesday] = ids.as_slice() else {
        panic!("three note reads: {ids:?}");
    };

    deliver(&mut screen, note_answer(budget, budget_body(BUDGET_NOTE))).await;
    let stale = details(&inspector(&screen));
    let note = note_body(WEDNESDAY_NOTE, None, None);
    deliver(&mut screen, note_answer(wednesday, note)).await;

    let targets = [day(WEDNESDAY), event(BUDGET_SYNC), day(WEDNESDAY)];
    assert_eq!(note_targets(&fake), targets);
    let reading = ["Your note for Wed 8 Oct (a edits):", "Reading your note…"].map(String::from);
    assert_eq!(stale.get(..2), Some(&reading[..]));
    let shown = details(&inspector(&screen));
    assert_eq!(shown.get(..3), Some(&wednesday_block()[..]));
}

/// A pass's events read fails and its notes read works: the events' notice stays in the bar.
#[tokio::test]
async fn a_good_notes_reply_leaves_another_reads_notice_in_the_bar() {
    let (mut screen, fake) = beside(noted()).await;
    fake.hold_reads();
    pass(&mut screen, 2).await;
    let (events_id, range) = last_events(&fake);
    let (notes_id, notes_range) = last_notes(&fake);
    let result = Err(OpError::internal(STORE_BUSY));
    let failed = CalendarEvent::Events {
        id: events_id,
        range,
        result,
    };

    deliver(&mut screen, calendar(failed)).await;
    deliver(&mut screen, answer(notes_id, notes_range, october_notes())).await;

    let words = format!("Could not read the calendar: {STORE_BUSY}");
    assert_eq!(screen.status.notice(), Some(words.as_str()));
}

/// November with no events and its notes not read: the title says both, in that order.
#[tokio::test]
async fn a_range_with_no_events_and_no_notes_read_says_both_in_order() {
    let (mut screen, fake) = noted().shown_with_fake().await;
    fake.set_events(Vec::new(), false);
    fake.fail_notes(STORE_BUSY);

    press(&mut screen, KeyCode::PageDown).await;

    let title = rows(&screen, 90, 24).swap_remove(0);
    let words = "November 2025 · no events · notes not read";
    assert!(title.contains(words), "{title}");
}

/// Wednesday's note read; the week's notes say no more follows its first line, and it is read
/// again.
#[tokio::test]
async fn a_notes_reply_changing_only_whether_more_follows_reads_the_note_again() {
    let (mut screen, fake) = beside(noted()).await;
    typed(&mut screen, "hh").await;
    let mut notes = october_notes();
    let wednesday = notes.days.first_mut().expect("Wednesday's note");
    wednesday.more = false;
    fake.set_notes(notes);

    typed(&mut screen, "w").await;

    assert_eq!(note_targets(&fake), [day(WEDNESDAY), day(WEDNESDAY)]);
}

/// A notes reply giving Friday a note comes while mail is shown: nothing is read until the
/// calendar shows again.
#[tokio::test]
async fn no_note_is_read_while_the_calendar_is_hidden_and_its_return_reads_it() {
    let (mut screen, fake) = beside(noted()).await;
    fake.hold_reads();
    pass(&mut screen, 2).await;
    let (id, range) = last_notes(&fake);
    let mut notes = october_notes();
    notes.days.push(day_note(FRIDAY, "Pay the rent."));
    screen.hidden();

    deliver(&mut screen, answer(id, range, notes)).await;
    let hidden = note_targets(&fake);
    let effects = screen.showing();
    settle(&mut screen, effects).await;

    assert_eq!(hidden, Vec::<NoteTarget>::new());
    assert_eq!(note_targets(&fake), [day(FRIDAY)]);
}

/// Wednesday's note shown, then `J` with every read held: Budget sync's block says it is
/// reading, not Wednesday's text.
#[tokio::test]
async fn a_new_subjects_note_says_it_is_reading_not_the_last_ones_text() {
    let (mut screen, fake) = beside(noted()).await;
    wednesday_note(&fake);
    typed(&mut screen, "hh").await;
    fake.hold_reads();

    typed(&mut screen, "J").await;

    assert_eq!(
        block(&screen, 3),
        ["Your note (a edits):", "Reading your note…", ""]
    );
}

/// Budget sync's note failed to read; the next pass finds none, and the block goes.
#[tokio::test]
async fn a_good_answer_after_a_failed_read_takes_the_block_away() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.fail_note(STORE_BUSY);
    typed(&mut screen, "hhJ").await;
    let failed = block(&screen, 2);
    fake.set_note(None);

    pass(&mut screen, 2).await;

    assert_eq!(
        failed,
        ["Your note (a edits):", "Could not read your note."]
    );
    assert_eq!(block(&screen, 1), Vec::<String>::new());
}

/// Budget sync's note shown, then gone from the daemon at the next pass: the block goes, with no
/// notice.
#[tokio::test]
async fn a_note_gone_at_a_re_read_takes_the_block_away_without_a_notice() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.set_note(Some(budget_body(BUDGET_NOTE)));
    typed(&mut screen, "hhJ").await;
    let shown = block(&screen, 2);
    fake.missing_note();

    pass(&mut screen, 2).await;

    assert_eq!(shown, ["Your note (a edits):", "Ask for Q4."]);
    assert_eq!(block(&screen, 1), Vec::<String>::new());
    assert_eq!(screen.status.notice(), None);
}

/// With the daemon lost the grid still moves and nothing is read: Thursday shows no note block
/// and none of Wednesday's text.
#[tokio::test]
async fn with_the_daemon_lost_a_new_day_shows_no_note_of_the_day_before() {
    let (mut screen, fake) = beside(noted()).await;
    wednesday_note(&fake);
    typed(&mut screen, "hh").await;
    let before = details(&inspector(&screen));
    screen.daemon(&DaemonEvent::Lost(OpError::internal("gone")));

    typed(&mut screen, "l").await;

    assert_eq!(before.get(..3), Some(&wednesday_block()[..]));
    let shown = details(&inspector(&screen));
    let block_drawn = shown.iter().any(|row| row.starts_with("Your note for"));
    assert!(!block_drawn, "{shown:?}");
    let drawn = |line: &str| shown.iter().any(|row| row.contains(line));
    assert!(!WEDNESDAY_NOTE.lines().any(drawn), "{shown:?}");
}
