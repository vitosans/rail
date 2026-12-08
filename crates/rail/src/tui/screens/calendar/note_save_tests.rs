//! A save that meets a missing event or note: a text goes to the event's note by its own id, a
//! removal asks again unless another box is open, and a text the next `a` cannot reach stays in
//! a file the notice names. The
//! keys that open a box or the editor wait for the save; a text the Removed or Changed box keeps
//! goes where the next `a` looks; and the save's answer and the notes reply after it arrive in
//! either order.

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::KeyCode;
use jiff::civil::date;
use rail_core::ops::notes::digest;
use rail_core::ops::{
    DayNoteLine, NoteBase, NoteSetOutcome, NoteSetReply, NoteTarget, NotesReply, OpError,
};
use rail_core::paths::Paths;

use super::edit_tests::budget_chosen;
use super::fixtures::{Setup, day_note, note_body, rows};
use super::new_event_tests::{Flow, flow_with};
use super::note_details_tests::block;
use super::note_edit_tests::sign_in_opened;
use super::note_outcome_tests::{
    BUDGET_NOTE, DAY_NOTE, NOTHING_SAVED, box_lines, budget_noted, friday, from, note_files,
};
use super::notes_tests::{answer, pass};
use super::reopen_tests::errors_offering_the_failed_change;
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{CalendarEvent, FakeNoteRead, NoteEvent};
use crate::tui::keys::Action;
use crate::tui::modals::{Modal, Target};
use crate::tui::screen::Screen;
use crate::tui::test_util::{key, settle_capturing};
use crate::tui::text::escape;

const SAVE_FIRST: &str = "Finish the note being saved first.";
const EVENT_GONE: &str = "The event is not in Rail now.";
const KEPT_LINE: &str = "Rail keeps no other copy, and a kept note cannot be brought back.";
/// A removal whose event left Rail while another box is open: nothing asks, nothing goes.
const GONE_UNDER_A_BOX: &str =
    "The event is not in Rail now, so nothing was removed. Edit its note again to remove it.";
/// The event `budget_chosen` chooses, and its note's own id in `budget_noted`.
const BUDGET: i64 = 30;
const NOTE: i64 = 5;
/// Budget sync's note with its second line changed.
const CHANGED: &str = "Ask for Q4.\nAnd travel.";
const SATURDAY: &str = "2025-10-11";
/// Saturday's note before and after `a`: the same first line, and more after it.
pub(super) const OLD: &str = "Call the plumber.\nThen hiring.";
pub(super) const NEW: &str = "Call the plumber.\nThen travel.";

fn event() -> NoteTarget {
    NoteTarget::Event { id: BUDGET }
}

fn kept() -> NoteTarget {
    NoteTarget::Note { id: NOTE }
}

/// `NotFound`, as for an event or a note the daemon no longer has.
fn gone() -> Result<NoteSetReply, OpError> {
    Err(OpError::not_found("no calendar event #30"))
}

fn saved(text: &str) -> NoteSetReply {
    let outcome = NoteSetOutcome::Saved {
        digest: digest(text),
    };
    NoteSetReply { outcome }
}

/// The targets and bases of the saves sent, oldest first.
fn saves(flow: &Flow) -> Vec<(NoteTarget, NoteBase)> {
    let sets = flow.fake.note_sets().into_iter();
    sets.map(|set| (set.target, set.base)).collect()
}

/// The one note file left.
fn the_file(flow: &Flow) -> PathBuf {
    let files = note_files(flow);
    let [path] = &files[..] else {
        panic!("one file: {files:?}");
    };
    path.clone()
}

/// `msg`, and every effect it gives run.
pub(super) async fn deliver(flow: &mut Flow, msg: Msg) {
    let effects = flow.screen.update(msg);
    settle_capturing(&mut flow.screen, effects, &Arc::default(), &flow.editor).await;
}

fn notes_event(event: NoteEvent) -> Msg {
    Msg::Task(TaskResult::Calendar(CalendarEvent::Notes(event)))
}

/// The newest request of each notes read: `calendar.notes`' number and days, and
/// `calendar.note`'s number.
fn last_notes(flow: &Flow) -> (u64, (jiff::civil::Date, jiff::civil::Date)) {
    let reads = flow.fake.note_reads.lock().unwrap();
    let notes = reads.iter().rev().find_map(|read| match read {
        FakeNoteRead::Notes { id, range, .. } => Some((*id, *range)),
        FakeNoteRead::Note { .. } => None,
    });
    notes.expect("a notes read")
}

pub(super) fn last_note(flow: &Flow) -> u64 {
    let reads = flow.fake.note_reads.lock().unwrap();
    let note = reads.iter().rev().find_map(|read| match read {
        FakeNoteRead::Note { id, .. } => Some(*id),
        FakeNoteRead::Notes { .. } => None,
    });
    note.expect("a note read")
}

#[tokio::test]
async fn a_text_for_an_event_no_longer_in_rail_goes_to_its_note_by_its_own_id() {
    let mut flow = budget_noted().await;
    flow.fake.note_set_answer(gone());
    flow.editor_writes(CHANGED, 0);

    flow.press(KeyCode::Char('a')).await;

    let base = from(BUDGET_NOTE);
    assert_eq!(saves(&flow), [(event(), base.clone()), (kept(), base)]);
    assert_eq!(
        flow.notice(),
        Some("saved your note on \"Budget sync\" · z undoes")
    );
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_removal_for_an_event_no_longer_in_rail_asks_again_in_the_kept_notes_words() {
    let mut flow = budget_noted().await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.fake.note_set_answer(gone());

    flow.press(KeyCode::Char('y')).await;

    let first = "Your note on \"Budget sync\": Ask for Q4.";
    assert_eq!(box_lines(&flow), [first, EVENT_GONE, KEPT_LINE]);
    assert_eq!(saves(&flow).len(), 1, "nothing sent again before a yes");
    flow.press(KeyCode::Char('y')).await;
    let base = from(BUDGET_NOTE);
    assert_eq!(saves(&flow), [(event(), base.clone()), (kept(), base)]);
    assert_eq!(flow.notice(), Some("removed your note on \"Budget sync\""));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn no_to_the_second_removal_removes_nothing_and_deletes_the_emptied_file() {
    let mut flow = budget_noted().await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.fake.note_set_answer(gone());
    flow.press(KeyCode::Char('y')).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some("Nothing was removed."));
    assert_eq!(saves(&flow).len(), 1);
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_removal_for_an_event_no_longer_in_rail_asks_nothing_over_an_open_box() {
    let mut flow = budget_noted().await;
    flow.fake.hold_note_set();
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('y')).await;
    flow.press(KeyCode::Char(':')).await;
    let id = flow.fake.note_sets()[0].id;

    let result = gone();
    deliver(&mut flow, notes_event(NoteEvent::NoteSet { id, result })).await;

    assert!(matches!(flow.screen.modal, Some(Modal::Palette(_))));
    assert_eq!(flow.notice(), Some(GONE_UNDER_A_BOX));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(saves(&flow).len(), 1);
}

/// Under a sign-in box, a key meant for it could answer yes, so nothing asks: the emptied file
/// goes and nothing is removed.
#[tokio::test]
async fn a_removal_for_an_event_no_longer_in_rail_asks_nothing_under_a_sign_in_box() {
    let mut flow = budget_noted().await;
    flow.fake.hold_note_set();
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('y')).await;
    sign_in_opened(&mut flow.screen);
    let id = flow.fake.note_sets()[0].id;

    let result = gone();
    deliver(&mut flow, notes_event(NoteEvent::NoteSet { id, result })).await;

    assert!(flow.screen.modal.is_none(), "{}", flow.shown());
    assert_eq!(flow.notice(), Some(GONE_UNDER_A_BOX));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(saves(&flow).len(), 1);
}

#[tokio::test]
async fn a_first_note_for_an_event_no_longer_in_rail_stays_in_the_file_the_notice_names() {
    let mut flow = budget_chosen().await;
    flow.fake.note_set_answer(gone());
    flow.editor_writes("Bring the slides.", 0);

    flow.press(KeyCode::Char('a')).await;

    let path = the_file(&flow).display().to_string();
    let words = format!(
        "The event is not in Rail now, so the note cannot be added. What you wrote is in {path}."
    );
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
    assert_eq!(saves(&flow), [(event(), NoteBase::Empty)]);
}

#[tokio::test]
async fn a_kept_note_removed_meanwhile_stays_in_the_file_the_notice_names() {
    let mut flow = budget_noted().await;
    flow.fake.note_set_answer(gone());
    flow.fake
        .note_set_answer(Err(OpError::not_found("no note k5")));
    flow.editor_writes(CHANGED, 0);

    flow.press(KeyCode::Char('a')).await;

    let path = the_file(&flow);
    assert!(path.ends_with("note-5.txt"), "{}", path.display());
    let words = format!(
        "The note was removed while you were writing, so it cannot be saved. What you wrote is in \
         {}.",
        path.display()
    );
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert_eq!(saves(&flow).len(), 2);
}

/// A text left in the event's file goes to the note's own file before the save goes again by
/// the note's id, so a second failure leaves it where the next edit of that note looks.
#[tokio::test]
async fn a_retry_by_the_notes_id_moves_the_text_to_the_notes_own_file() {
    let mut flow = budget_noted().await;
    let dir = flow.screen.ctx.paths.notes_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("event-30.txt"), "Mine.\n").unwrap();
    flow.fake.note_set_answer(gone());
    (flow.fake).note_set_answer(Err(OpError::internal("the store is busy")));
    flow.editor_writes("Mine.\n", 0);

    flow.press(KeyCode::Char('a')).await;

    assert_eq!(note_files(&flow), [dir.join("note-5.txt")]);
    let moved = std::fs::read_to_string(dir.join("note-5.txt")).unwrap();
    assert_eq!(moved.trim_end(), "Mine.");
    let words = "Could not save the note: the store is busy. What you wrote opens the next time you \
                 edit this note.";
    assert_eq!(flow.notice(), Some(words));
    let base = from(BUDGET_NOTE);
    assert_eq!(saves(&flow), [(event(), base.clone()), (kept(), base)]);
}

#[tokio::test]
async fn the_path_a_notice_names_is_escaped() {
    let mut flow = budget_chosen().await;
    let tmp = tempfile::tempdir().unwrap();
    flow.screen.ctx.paths = Paths::all_in(&tmp.path().join("odd\u{7}dir"));
    flow.fake.note_set_answer(gone());
    flow.editor_writes("Bring the slides.", 0);

    flow.press(KeyCode::Char('a')).await;

    let notice = flow.notice().unwrap_or_default().to_string();
    assert!(!notice.contains('\u{7}'), "{notice:?}");
    let path = escape(&the_file(&flow).display().to_string());
    assert!(notice.contains(&path), "{notice:?}");
}

#[tokio::test]
async fn while_a_note_saves_the_keys_that_open_a_box_or_the_editor_wait() {
    let mut flow = budget_noted().await;
    flow.fake.hold_note_set();
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    let reads = flow.fake.note_reads.lock().unwrap().len();

    for code in ['a', 'n', 'e', 'x', 'y'] {
        let effects = flow.screen.update(Msg::Key(key(KeyCode::Char(code))));

        assert!(effects.is_empty(), "{code}");
        assert_eq!(flow.notice(), Some(SAVE_FIRST), "{code}");
        assert!(flow.screen.modal.is_none(), "{code}");
    }
    let effects = flow.screen.run_palette(Target::Action(Action::CalendarNew));
    assert!(effects.is_empty());
    assert!(flow.screen.modal.is_none());
    assert_eq!(flow.fake.note_reads.lock().unwrap().len(), reads);
    assert_eq!(flow.fake.event_writes(), []);
    assert_eq!(saves(&flow).len(), 1);
}

#[tokio::test]
async fn while_a_note_saves_e_in_errors_waits_too() {
    let mut flow = budget_noted().await;
    flow.fake.hold_note_set();
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    errors_offering_the_failed_change(&mut flow).await;

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));

    assert!(effects.is_empty());
    assert_eq!(flow.notice(), Some(SAVE_FIRST));
    assert_eq!(flow.fake.event_writes(), []);
}

/// Over a body that shows no events, as while the calendars load, no key waits for the save:
/// `n` does there what it does over that body, nothing.
#[tokio::test]
async fn over_a_body_with_no_events_a_save_out_holds_no_key() {
    let mut flow = budget_noted().await;
    flow.fake.hold_note_set();
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.screen.read = false;

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('n'))));

    assert!(effects.is_empty());
    assert_eq!(flow.notice(), Some("Saving the note…"));
}

#[tokio::test]
async fn moves_do_not_wait_and_the_keys_work_again_once_the_save_answers() {
    let mut flow = friday(false).await;
    flow.fake.hold_note_set();
    flow.editor_writes(DAY_NOTE, 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('l')).await;

    assert_eq!(flow.screen.cursor(), Some(date(2025, 10, 11)));
    let id = flow.fake.note_sets()[0].id;
    deliver(&mut flow, save_saved(id, DAY_NOTE)).await;
    assert_eq!(
        flow.notice(),
        Some("added a note for Fri 10 Oct · z undoes")
    );
    flow.press(KeyCode::Char('a')).await;
    let saturday = NoteTarget::Day {
        day: SATURDAY.into(),
    };
    let reads = flow.fake.note_reads.lock().unwrap().clone();
    let reads_saturday = |read: &FakeNoteRead| match read {
        FakeNoteRead::Note { target, .. } => *target == saturday,
        FakeNoteRead::Notes { .. } => false,
    };
    assert!(reads.iter().any(reads_saturday), "{reads:?}");
}

#[tokio::test]
async fn no_to_the_removed_box_keeps_the_text_where_the_next_a_looks() {
    let mut flow = budget_noted().await;
    let outcome = NoteSetOutcome::Stale { current: None };
    flow.fake.note_set_answer(Ok(NoteSetReply { outcome }));
    flow.editor_writes("Mine.", 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(NOTHING_SAVED));
    assert!(the_file(&flow).ends_with("event-30.txt"));
    flow.fake.set_note(None);
    let seen = flow.editor_writes("Mine.", 0);
    flow.press(KeyCode::Char('a')).await;
    let opened = seen.lock().unwrap();
    let texts: Vec<&str> = opened.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts, ["Mine.\n"]);
}

#[tokio::test]
async fn no_to_the_changed_box_keeps_the_text_where_the_next_a_looks_for_the_new_note() {
    let mut flow = budget_noted().await;
    let current = Some(note_body("Theirs.", Some(9), Some("Budget sync")));
    let outcome = NoteSetOutcome::Stale {
        current: current.clone(),
    };
    flow.fake.note_set_answer(Ok(NoteSetReply { outcome }));
    flow.editor_writes("Mine.", 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(NOTHING_SAVED));
    let path = the_file(&flow);
    assert!(path.ends_with("note-9.txt"), "{}", path.display());
    flow.fake.set_note(current);
    let seen = flow.editor_writes("Mine.", 0);
    flow.press(KeyCode::Char('a')).await;
    let opened = seen.lock().unwrap();
    let texts: Vec<&str> = opened.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts, ["Mine.\n"]);
}

/// Saturday under the cursor beside the grid, its note `OLD` in the details, a change to `NEW`
/// saved and held, and the reads held from then on.
pub(super) async fn saturday_saving() -> Flow {
    let notes = saturday_notes();
    let mut flow = flow_with(Setup {
        notes,
        ..Setup::october()
    })
    .await;
    flow.fake.set_note(Some(note_body(OLD, None, None)));
    rows(&flow.screen, 150, 40);
    flow.press(KeyCode::Char('l')).await;
    assert_eq!(block_text(&flow), ["Call the plumber.", "Then hiring."]);
    flow.fake.hold_note_set();
    flow.editor_writes(NEW, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.fake.hold_reads();
    flow.fake.set_note(Some(note_body(NEW, None, None)));
    flow
}

/// Saturday's line in the notes, unchanged by the save.
fn saturday_notes() -> NotesReply {
    let saturday = DayNoteLine {
        more: true,
        ..day_note(SATURDAY, "Call the plumber.")
    };
    NotesReply {
        days: vec![saturday],
        events: Vec::new(),
        truncated: false,
    }
}

/// Save `id` answered `Saved` for `text`, by hand.
pub(super) fn save_saved(id: u64, text: &str) -> Msg {
    let result = Ok(saved(text));
    notes_event(NoteEvent::NoteSet { id, result })
}

/// `calendar.note` request `id` answered with `text`'s note, by hand.
pub(super) fn note_reply(id: u64, text: &str) -> Msg {
    let result = Ok(Some(note_body(text, None, None)));
    notes_event(NoteEvent::Note { id, result })
}

/// The newest `calendar.notes` request answered with Saturday's unchanged line, by hand.
pub(super) async fn notes_answered(flow: &mut Flow) {
    let (notes, range) = last_notes(flow);
    deliver(flow, answer(notes, range, saturday_notes())).await;
}

/// The text rows of the details' note block.
pub(super) fn block_text(flow: &Flow) -> Vec<String> {
    block(&flow.screen, 3).split_off(1)
}

#[tokio::test]
async fn a_save_answered_before_the_notes_reply_shows_the_new_note() {
    let mut flow = saturday_saving().await;
    let id = flow.fake.note_sets()[0].id;

    deliver(&mut flow, save_saved(id, NEW)).await;
    notes_answered(&mut flow).await;
    let note = last_note(&flow);
    deliver(&mut flow, note_reply(note, NEW)).await;

    assert_eq!(block_text(&flow), ["Call the plumber.", "Then travel."]);
}

/// How many reads of each kind went out: `calendar.notes`, then `calendar.note`.
fn read_counts(flow: &Flow) -> (usize, usize) {
    let reads = flow.fake.note_reads.lock().unwrap();
    let notes = reads
        .iter()
        .filter(|read| matches!(read, FakeNoteRead::Notes { .. }));
    let notes = notes.count();
    (notes, reads.len() - notes)
}

/// A removal answered `Removed` reads the range's notes again, and the details' note once they
/// answer.
#[tokio::test]
async fn a_removed_answer_reads_the_notes_again_and_then_the_details_note() {
    let mut flow = flow_with(Setup {
        notes: saturday_notes(),
        ..Setup::october()
    })
    .await;
    flow.fake.set_note(Some(note_body(OLD, None, None)));
    rows(&flow.screen, 150, 40);
    flow.press(KeyCode::Char('l')).await;
    flow.fake.hold_note_set();
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('y')).await;
    flow.fake.hold_reads();
    let (notes, note) = read_counts(&flow);
    let (id, outcome) = (flow.fake.note_sets()[0].id, NoteSetOutcome::Removed);

    let result = Ok(NoteSetReply { outcome });
    deliver(&mut flow, notes_event(NoteEvent::NoteSet { id, result })).await;
    let (sent, range) = (read_counts(&flow), last_notes(&flow).1);
    notes_answered(&mut flow).await;

    assert_eq!(
        sent,
        (notes + 1, note),
        "one notes read, and no note read yet"
    );
    assert_eq!(flow.screen.shown_range(), Some(range));
    assert_eq!(read_counts(&flow), (notes + 1, note + 1));
}

#[tokio::test]
async fn a_save_answered_after_the_notes_reply_shows_the_new_note() {
    let mut flow = saturday_saving().await;
    pass(&mut flow.screen, 2).await;
    notes_answered(&mut flow).await;
    let before_save = last_note(&flow);
    let id = flow.fake.note_sets()[0].id;

    deliver(&mut flow, save_saved(id, NEW)).await;
    deliver(&mut flow, note_reply(before_save, OLD)).await;
    notes_answered(&mut flow).await;
    let note = last_note(&flow);
    deliver(&mut flow, note_reply(note, NEW)).await;

    assert_eq!(block_text(&flow), ["Call the plumber.", "Then travel."]);
}
