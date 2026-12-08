//! `a` with nothing chosen on a day that has kept notes: the chooser opens first, the day's own
//! note on its first row, then each kept note; `Enter` reads the chosen row's note afresh and
//! edits it as `a` would, a kept note by its own id, and closing the box sends nothing. A kept
//! note's change is saved by its id and `z` takes it back; its removal asks in the kept words
//! and cannot be undone. Replies that land while the box is open or the chosen note is read,
//! in whatever order they come.

use std::path::PathBuf;

use crossterm::event::KeyCode;
use jiff::civil::Date;
use rail_core::ops::{
    NoteBase, NoteBody, NoteSetOutcome, NoteSetReply, NoteTarget, NoteWhen, NotesReply, OpError,
};

use super::fixtures::{Setup, at, event_note, note_body, rows};
use super::new_event_tests::{Flow, Seen, flow_with};
use super::note_details_tests::note_targets;
use super::note_order_tests::kept_at;
use super::note_outcome_tests::{box_lines, from, note_files};
use super::note_save_tests::deliver;
use super::notes_tests::{noted, october_notes, pass};
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::data::{CalendarEvent, FakeNoteRead, NoteEvent};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;

const WEDNESDAY: &str = "2025-10-08";
/// Vendor sync's kept note, its own id and its text as stored.
const KEPT: i64 = 3;
const KEPT_TEXT: &str = "Bring the contract.\nAnd the budget.";
const CHANGED: &str = "Bring the contract.\nAnd the NDA.";
const DAY_ROW: &str = "The note for this day: Bring the budget sheet. …";
const VENDOR_ROW: &str = "11:00 Vendor sync (not in Rail now)";
const HINT: &str = "Enter edit   j/k move   Esc cancel";
const KEPT_LINE: &str = "Rail keeps no other copy, and a kept note cannot be brought back.";
const LEFTOVER: &str = "opened the text from your last editor session";
/// The box's first column at 90 columns, where its border is drawn.
const BOX_LEFT: usize = 17;
const TEXT_COLS: usize = 54;

fn kept_body(text: &str) -> NoteBody {
    note_body(text, Some(KEPT), Some("Vendor sync"))
}

fn kept_target() -> NoteTarget {
    NoteTarget::Note { id: KEPT }
}

/// Wednesday 8 under the cursor, nothing chosen: its day note and Vendor sync's kept note held,
/// and Vendor sync's note stored.
async fn wednesday() -> Flow {
    let mut flow = flow_with(noted()).await;
    flow.fake.set_note(Some(kept_body(KEPT_TEXT)));
    flow.press(KeyCode::Char('h')).await;
    flow.press(KeyCode::Char('h')).await;
    flow
}

/// Wednesday's chooser open, then `keys`.
async fn chosen(keys: &[KeyCode]) -> Flow {
    let mut flow = wednesday().await;
    flow.press(KeyCode::Char('a')).await;
    for code in keys {
        flow.press(*code).await;
    }
    flow
}

/// The chooser's rows inside its border at 90×24, trimmed; none when no chooser is open.
pub(super) fn chooser_rows(flow: &Flow) -> Vec<String> {
    if !matches!(flow.screen.modal, Some(Modal::NoteChoice(_))) {
        return Vec::new();
    }
    let drawn = rows(&flow.screen, 90, 24);
    let top = drawn.iter().position(|row| row.contains("┌ Notes on"));
    let inside = drawn.iter().skip(top.map_or(drawn.len(), |top| top + 1));
    let boxed = inside.take_while(|row| row.chars().nth(BOX_LEFT) == Some('│'));
    let text = boxed.map(|row| {
        row.chars()
            .skip(BOX_LEFT + 1)
            .take(TEXT_COLS)
            .collect::<String>()
    });
    text.map(|row| row.trim_end().to_string()).collect()
}

/// The names of the files the editor was opened on, oldest first.
fn opened(seen: &Seen) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let names = seen.iter().filter_map(|(path, _)| path.file_name());
    names
        .map(|name| name.to_string_lossy().into_owned())
        .collect()
}

/// The newest `calendar.note` request's number.
fn last_read(flow: &Flow) -> u64 {
    let reads = flow.fake.note_reads.lock().unwrap();
    let note = reads.iter().rev().find_map(|read| match read {
        FakeNoteRead::Note { id, .. } => Some(*id),
        FakeNoteRead::Notes { .. } => None,
    });
    note.expect("a note read")
}

/// The newest `calendar.notes` request's number and days.
fn last_notes(flow: &Flow) -> (u64, (Date, Date)) {
    let reads = flow.fake.note_reads.lock().unwrap();
    let notes = reads.iter().rev().find_map(|read| match read {
        FakeNoteRead::Notes { id, range, .. } => Some((*id, *range)),
        FakeNoteRead::Note { .. } => None,
    });
    notes.expect("a notes read")
}

fn note_answer(id: u64, result: Result<Option<NoteBody>, OpError>) -> Msg {
    Msg::Task(TaskResult::Calendar(CalendarEvent::Notes(
        NoteEvent::Note { id, result },
    )))
}

/// The saves sent, oldest first: each target, text length and base.
fn sent(flow: &Flow) -> Vec<(NoteTarget, usize, NoteBase)> {
    let sets = flow.fake.note_sets().into_iter();
    sets.map(|set| (set.target, set.text_len, set.base))
        .collect()
}

fn notes_dir(flow: &Flow) -> PathBuf {
    flow.screen.ctx.paths.notes_dir()
}

#[tokio::test]
async fn a_day_with_a_kept_note_opens_the_chooser_and_reads_nothing() {
    let mut flow = wednesday().await;
    let before = note_targets(&flow.fake).len();

    flow.press(KeyCode::Char('a')).await;

    assert!(
        flow.shown().contains("┌ Notes on Wed 8 Oct "),
        "{}",
        flow.shown()
    );
    assert_eq!(chooser_rows(&flow), [DAY_ROW, VENDOR_ROW, "", HINT]);
    assert_eq!(note_targets(&flow.fake).len(), before, "nothing is read");
    assert_eq!(flow.notice(), None);
}

/// Behaviour from before the chooser, pinned beside it: Friday has no kept note, and a chosen
/// event on Wednesday is its own subject.
#[tokio::test]
async fn a_day_without_a_kept_note_or_a_chosen_event_writes_its_own_note_with_no_chooser() {
    let mut friday = flow_with(noted()).await;
    friday.press(KeyCode::Char('a')).await;
    let day = NoteTarget::Day {
        day: "2025-10-10".into(),
    };
    assert_eq!(note_targets(&friday.fake).last(), Some(&day));
    assert_eq!(chooser_rows(&friday), Vec::<String>::new());

    let mut flow = wednesday().await;
    flow.press(KeyCode::Char('J')).await;
    flow.press(KeyCode::Char('a')).await;
    let event = NoteTarget::Event { id: 5 };
    assert_eq!(note_targets(&flow.fake).last(), Some(&event));
    assert_eq!(chooser_rows(&flow), Vec::<String>::new());
}

/// A save out answers `a` before the chooser would open.
#[tokio::test]
async fn the_save_guard_answers_before_the_chooser_opens() {
    let mut flow = flow_with(noted()).await;
    flow.fake.hold_note_set();
    flow.editor_writes("Call the plumber.", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('h')).await;
    flow.press(KeyCode::Char('h')).await;

    flow.press(KeyCode::Char('a')).await;

    assert!(flow.screen.modal.is_none(), "{}", flow.shown());
    assert_eq!(flow.notice(), Some("Finish the note being saved first."));
}

#[tokio::test]
async fn j_then_enter_reads_the_kept_note_by_its_id_and_edits_its_own_file() {
    let mut flow = wednesday().await;
    let seen = flow.editor_writes(KEPT_TEXT, 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('j')).await;
    flow.press(KeyCode::Enter).await;

    assert_eq!(note_targets(&flow.fake).last(), Some(&kept_target()));
    assert_eq!(opened(&seen), [format!("note-{KEPT}.txt")]);
    let before = seen.lock().unwrap()[0].1.clone();
    assert_eq!(before.trim_end(), KEPT_TEXT);
    assert!(flow.screen.modal.is_none());
}

#[tokio::test]
async fn enter_on_the_first_row_reads_and_edits_the_days_own_note() {
    let mut flow = wednesday().await;
    flow.fake.set_note(Some(note_body(
        "Bring the budget sheet.\nAnd pens.",
        None,
        None,
    )));
    let seen = flow.editor_writes("Bring the budget sheet.\nAnd pens.", 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Enter).await;

    let day = NoteTarget::Day {
        day: WEDNESDAY.into(),
    };
    assert_eq!(note_targets(&flow.fake).last(), Some(&day));
    assert_eq!(opened(&seen), [format!("day-{WEDNESDAY}.txt")]);
}

#[tokio::test]
async fn esc_or_q_closes_the_chooser_and_sends_nothing() {
    for code in [KeyCode::Esc, KeyCode::Char('q')] {
        let mut flow = chosen(&[]).await;
        let before = note_targets(&flow.fake).len();

        flow.press(code).await;

        assert!(flow.screen.modal.is_none(), "{code:?}");
        assert_eq!(note_targets(&flow.fake).len(), before, "{code:?}");
        let debug = format!("{:?}", flow.screen.note_flow);
        assert!(debug.contains("Idle"), "{code:?}: {debug}");
        flow.press(KeyCode::Char('a')).await;
        assert_eq!(chooser_rows(&flow)[1], VENDOR_ROW, "it opens again");
    }
}

/// While the notes are marked not read and hold no day note, the first row makes no claim.
#[tokio::test]
async fn the_first_row_says_none_yet_only_while_the_notes_are_read() {
    let when = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-10T11:00"),
    };
    let notes = NotesReply {
        days: Vec::new(),
        events: vec![event_note(
            KEPT,
            None,
            "Vendor sync",
            when,
            "Bring the contract.",
        )],
        truncated: false,
    };
    let mut flow = flow_with(Setup {
        notes,
        ..Setup::october()
    })
    .await;
    flow.press(KeyCode::Char('a')).await;
    assert_eq!(chooser_rows(&flow)[0], "The note for this day (none yet)");
    flow.press(KeyCode::Esc).await;

    flow.fake.fail_notes("the store is busy");
    pass(&mut flow.screen, 2).await;
    flow.press(KeyCode::Char('a')).await;

    assert_eq!(
        chooser_rows(&flow)[..2],
        ["The note for this day", VENDOR_ROW]
    );
}

/// The kept note of an all-day Offsite on Friday 2 January 2026.
fn new_year_offsite() -> NotesReply {
    let when = NoteWhen::AllDay {
        start_date: "2026-01-02".into(),
    };
    NotesReply {
        days: Vec::new(),
        events: vec![event_note(KEPT, None, "Offsite", when, "Book the room.")],
        truncated: false,
    }
}

/// 31 December 2025 under the cursor, with `new_year_offsite`'s note.
async fn new_years_eve() -> Flow {
    let notes = new_year_offsite();
    flow_with(Setup {
        notes,
        ..Setup::on("2025-12-31", Vec::new())
    })
    .await
}

#[tokio::test]
async fn the_choosers_title_carries_the_year_of_a_day_in_another_year() {
    let mut flow = new_years_eve().await;
    flow.press(KeyCode::Char('l')).await;
    flow.press(KeyCode::Char('l')).await;

    flow.press(KeyCode::Char('a')).await;

    assert!(
        flow.shown().contains("┌ Notes on Fri 2 Jan 2026 "),
        "{}",
        flow.shown()
    );
    assert_eq!(chooser_rows(&flow)[1], "all day Offsite (not in Rail now)");
}

/// Right after a move into January, before its notes are read, `a` on a day with a kept note
/// reads the day's own note without asking, and the notes reply that comes next opens no chooser.
#[tokio::test]
async fn before_a_new_months_notes_are_read_a_writes_the_days_own_note() {
    let mut flow = new_years_eve().await;
    flow.fake.hold_reads();
    flow.press(KeyCode::Char('l')).await;
    flow.press(KeyCode::Char('l')).await;

    flow.press(KeyCode::Char('a')).await;

    let day = NoteTarget::Day {
        day: "2026-01-02".into(),
    };
    assert_eq!(note_targets(&flow.fake).last(), Some(&day));
    let (id, range) = last_notes(&flow);
    let reply = super::notes_tests::answer(id, range, new_year_offsite());
    deliver(&mut flow, reply).await;
    assert_eq!(chooser_rows(&flow), Vec::<String>::new());
}

/// The list's kept row and the chooser's carry the same mark.
#[tokio::test]
async fn the_choosers_mark_is_the_lists() {
    let mut flow = wednesday().await;
    flow.press(KeyCode::Char('d')).await;
    let list = rows(&flow.screen, 90, 24);
    let row = list.iter().find(|row| row.contains("Vendor sync")).unwrap();
    let mark = |row: &str| {
        row.split("Vendor sync")
            .nth(1)
            .unwrap()
            .trim_end()
            .to_string()
    };

    flow.press(KeyCode::Char('a')).await;

    assert!(!mark(row).is_empty(), "{row}");
    assert_eq!(mark(&chooser_rows(&flow)[1]), mark(row));
}

#[tokio::test]
async fn a_leftover_of_the_kept_note_opens_in_its_place_with_the_notice() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    let dir = notes_dir(&flow);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note-3.txt"), "Mine from before.\n").unwrap();
    flow.fake.hold_reads();
    flow.press(KeyCode::Enter).await;

    let answer = note_answer(last_read(&flow), Ok(Some(kept_body(KEPT_TEXT))));
    let effects = flow.screen.update(answer);

    let path = effects.iter().find_map(|effect| match effect {
        Effect::RunEditor { path, .. } => Some(path.clone()),
        _ => None,
    });
    assert_eq!(path, Some(dir.join("note-3.txt")));
    assert_eq!(flow.notice(), Some(LEFTOVER));
}

#[tokio::test]
async fn an_offered_note_gone_by_its_read_says_so_and_opens_no_editor() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    let seen = flow.editor_writes(CHANGED, 0);
    flow.fake.missing_note();

    flow.press(KeyCode::Enter).await;

    let gone = OpError::not_found("no stored event has that id");
    let words = format!("Could not read the note: {}", error_line(&gone));
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert_eq!(opened(&seen), Vec::<String>::new());
    assert!(format!("{:?}", flow.screen.note_flow).contains("Idle"));
}

#[tokio::test]
async fn a_kept_note_changed_meanwhile_asks_and_saves_over_it_by_its_id() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    flow.editor_writes(CHANGED, 0);
    let current = Some(kept_body("Theirs."));
    let outcome = NoteSetOutcome::Stale { current };
    flow.fake.note_set_answer(Ok(NoteSetReply { outcome }));

    flow.press(KeyCode::Enter).await;

    assert_eq!(note_files(&flow), [notes_dir(&flow).join("note-3.txt")]);
    flow.press(KeyCode::Char('y')).await;
    let len = CHANGED.len();
    let first = (kept_target(), len, from(KEPT_TEXT));
    assert_eq!(sent(&flow), [first, (kept_target(), len, from("Theirs."))]);
}

#[tokio::test]
async fn a_kept_note_removed_while_written_keeps_the_text_and_names_its_file() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    flow.editor_writes(CHANGED, 0);
    flow.fake
        .note_set_answer(Err(OpError::not_found("no note k3")));

    flow.press(KeyCode::Enter).await;

    let path = notes_dir(&flow).join("note-3.txt");
    assert_eq!(note_files(&flow), std::slice::from_ref(&path));
    let words = format!(
        "The note was removed while you were writing, so it cannot be saved. What you wrote is in \
         {}.",
        path.display()
    );
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert_eq!(sent(&flow).len(), 1, "a kept note is not tried again");
}

#[tokio::test]
async fn a_kept_change_is_saved_by_its_id_and_z_takes_it_back() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    flow.editor_writes(CHANGED, 0);

    flow.press(KeyCode::Enter).await;

    let words = "saved your note on \"Vendor sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
    flow.press(KeyCode::Char('z')).await;
    let save = (kept_target(), CHANGED.len(), from(KEPT_TEXT));
    let undo = (kept_target(), KEPT_TEXT.len(), from(CHANGED));
    assert_eq!(sent(&flow), [save, undo]);
}

#[tokio::test]
async fn a_kept_removal_asks_without_the_retry_line_and_cannot_be_undone() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Enter).await;

    let first = "Your note on \"Vendor sync\": Bring the contract.";
    assert_eq!(box_lines(&flow), [first, KEPT_LINE]);
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.notice(), Some("removed your note on \"Vendor sync\""));
    flow.press(KeyCode::Char('z')).await;
    assert_eq!(flow.notice(), Some("Nothing to undo."));
    assert_eq!(sent(&flow), [(kept_target(), 0, from(KEPT_TEXT))]);
}

#[tokio::test]
async fn no_to_a_kept_removal_removes_nothing() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Enter).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some("Nothing was removed."));
    assert_eq!(sent(&flow), []);
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
}

/// The flow's `Debug` names the offered notes by their days and ids, never their words.
#[tokio::test]
async fn the_flows_debug_names_the_offered_notes_and_no_words() {
    let flow = chosen(&[]).await;

    let debug = format!("{:?}", flow.screen.note_flow);

    assert!(debug.contains("Choosing"), "{debug}");
    assert!(debug.contains(&format!("Day({WEDNESDAY})")), "{debug}");
    assert!(debug.contains("Note(3)"), "{debug}");
    for words in ["Vendor", "Bring the", "budget", "Wed 8 Oct"] {
        assert!(!debug.contains(words), "{words}: {debug}");
    }
}

/// A notes reply that drops Vendor sync's note and puts another before it, landing while the
/// box is open, shifts neither its rows nor what they offer.
#[tokio::test]
async fn a_notes_reply_while_the_chooser_is_open_shifts_neither_rows_nor_targets() {
    let mut flow = chosen(&[]).await;
    flow.fake.hold_reads();
    pass(&mut flow.screen, 2).await;
    let (id, range) = last_notes(&flow);
    let mut reply = october_notes();
    reply.events.retain(|note| note.note_id != KEPT);
    let board = kept_at(9, "09:00", "Board review");
    reply.events.insert(0, board);

    deliver(&mut flow, super::notes_tests::answer(id, range, reply)).await;

    let held = flow.screen.shown_notes().map(|held| &held.reply.events);
    assert!(held.is_some_and(|e| e.iter().map(|n| n.note_id).eq([9, 1, 2])));
    assert_eq!(chooser_rows(&flow), [DAY_ROW, VENDOR_ROW, "", HINT]);
    flow.press(KeyCode::Char('j')).await;
    flow.press(KeyCode::Enter).await;
    assert_eq!(note_targets(&flow.fake).last(), Some(&kept_target()));
}

/// The kept note's read out: a move off the day before its answer drops it; the answer first
/// opens the editor.
#[tokio::test]
async fn a_move_off_the_day_drops_the_kept_read_only_before_its_answer() {
    for move_first in [true, false] {
        let mut flow = chosen(&[KeyCode::Char('j')]).await;
        let seen = flow.editor_writes(KEPT_TEXT, 0);
        flow.fake.hold_reads();
        flow.press(KeyCode::Enter).await;
        let answer = note_answer(last_read(&flow), Ok(Some(kept_body(KEPT_TEXT))));

        if move_first {
            flow.press(KeyCode::Char('l')).await;
            deliver(&mut flow, answer).await;
        } else {
            deliver(&mut flow, answer).await;
            flow.press(KeyCode::Char('l')).await;
        }

        let want: Vec<String> = if move_first {
            Vec::new()
        } else {
            vec![format!("note-{KEPT}.txt")]
        };
        assert_eq!(opened(&seen), want, "move first: {move_first}");
    }
}

#[tokio::test]
async fn a_kept_reads_answer_under_a_box_is_dropped() {
    let mut flow = chosen(&[KeyCode::Char('j')]).await;
    let seen = flow.editor_writes(KEPT_TEXT, 0);
    flow.fake.hold_reads();
    flow.press(KeyCode::Enter).await;
    flow.press(KeyCode::Char(':')).await;

    let answer = note_answer(last_read(&flow), Ok(Some(kept_body(KEPT_TEXT))));
    deliver(&mut flow, answer).await;

    assert_eq!(opened(&seen), Vec::<String>::new());
    assert!(matches!(flow.screen.modal, Some(Modal::Palette(_))));
}

/// Friday's read, dropped by the move to Wednesday, answers while Wednesday's chooser is open.
#[tokio::test]
async fn an_earlier_reads_answer_leaves_the_chooser_and_its_rows() {
    let mut flow = flow_with(noted()).await;
    flow.fake.hold_reads();
    flow.press(KeyCode::Char('a')).await;
    let friday = last_read(&flow);
    flow.press(KeyCode::Char('h')).await;
    flow.press(KeyCode::Char('h')).await;
    flow.press(KeyCode::Char('a')).await;

    deliver(&mut flow, note_answer(friday, Ok(None))).await;

    assert_eq!(chooser_rows(&flow), [DAY_ROW, VENDOR_ROW, "", HINT]);
    flow.press(KeyCode::Char('j')).await;
    flow.press(KeyCode::Enter).await;
    assert_eq!(note_targets(&flow.fake).last(), Some(&kept_target()));
}

/// `z`'s save, sent before the chooser opened, answers while it is open.
#[tokio::test]
async fn an_undo_answer_while_the_chooser_is_open_leaves_it_open() {
    let mut flow = flow_with(noted()).await;
    flow.editor_writes("Call the plumber.", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.fake.hold_note_set();
    flow.press(KeyCode::Char('z')).await;
    let undo = flow.fake.note_sets().last().unwrap().id;
    flow.press(KeyCode::Char('h')).await;
    flow.press(KeyCode::Char('h')).await;
    flow.press(KeyCode::Char('a')).await;

    let outcome = NoteSetOutcome::Removed;
    let result = Ok(NoteSetReply { outcome });
    let done = CalendarEvent::Notes(NoteEvent::NoteSet { id: undo, result });
    deliver(&mut flow, Msg::Task(TaskResult::Calendar(done))).await;

    assert_eq!(chooser_rows(&flow), [DAY_ROW, VENDOR_ROW, "", HINT]);
    assert_eq!(flow.notice(), Some("undone"));
    flow.press(KeyCode::Enter).await;
    let (day, targets) = (WEDNESDAY.to_string(), note_targets(&flow.fake));
    assert_eq!(targets.last(), Some(&NoteTarget::Day { day }));
}
