//! What `a` does once the editor exits: nothing written, no change, a note emptied (the Remove
//! box), a failed exit (the Keep box), a file that does not read back (the Edit-again box), and
//! a save from the read's base; each box's yes and no; and a save's `Saved` or `Removed` answer.

use std::fs;
use std::path::PathBuf;

use crossterm::event::KeyCode;
use jiff::civil::date;
use rail_core::ops::notes::digest;
use rail_core::ops::{EventSummary, MAX_NOTE_BYTES, NOTE_TOO_LARGE, NoteBase, NoteTarget};

use super::edit_tests::{budget, budget_chosen, budget_detail, chosen};
use super::fixtures::{Setup, note_body};
use super::new_event_tests::{Flow, flow_with};
use crate::tui::data::{FakeNoteRead, FakeNoteSet};
use crate::tui::modals::Modal;

const SAVING: &str = "Saving the note…";
pub(super) const NOTHING_SAVED: &str = "Nothing was saved.";
const FRIDAY: &str = "2025-10-10";
/// The event `budget_chosen` chooses.
const BUDGET: i64 = 30;
/// Budget sync's note, as stored.
pub(super) const BUDGET_NOTE: &str = "Ask for Q4.\nThen hiring.";
/// Friday's note, as stored.
pub(super) const DAY_NOTE: &str = "Call the plumber.";
const REMOVE_LINE: &str = "Rail keeps no other copy; z undoes the removal right after.";

/// Budget sync chosen, its note stored.
pub(super) async fn budget_noted() -> Flow {
    let flow = budget_chosen().await;
    let note = note_body(BUDGET_NOTE, Some(5), Some("Budget sync"));
    flow.fake.set_note(Some(note));
    flow
}

/// Friday under the cursor, nothing chosen; its note stored when `noted`.
pub(super) async fn friday(noted: bool) -> Flow {
    let flow = flow_with(Setup::october()).await;
    if noted {
        flow.fake.set_note(Some(note_body(DAY_NOTE, None, None)));
    }
    flow
}

/// The note files on disk.
pub(super) fn note_files(flow: &Flow) -> Vec<PathBuf> {
    match fs::read_dir(flow.screen.ctx.paths.notes_dir()) {
        Ok(entries) => entries.map(|entry| entry.unwrap().path()).collect(),
        Err(_) => Vec::new(),
    }
}

/// The open box's lines.
pub(super) fn box_lines(flow: &Flow) -> Vec<String> {
    match &flow.screen.modal {
        Some(Modal::Confirm(confirm)) => confirm.lines().to_vec(),
        _ => panic!("no box is open:\n{}", flow.shown()),
    }
}

/// How many `calendar.notes` reads went out.
fn notes_reads(flow: &Flow) -> usize {
    let reads = flow.fake.note_reads.lock().unwrap();
    let notes = reads
        .iter()
        .filter(|read| matches!(read, FakeNoteRead::Notes { .. }));
    notes.count()
}

/// The one save sent, with its request number left out.
fn the_save(flow: &Flow) -> (NoteTarget, usize, NoteBase) {
    let [
        FakeNoteSet {
            target,
            text_len,
            base,
            ..
        },
    ] = &flow.fake.note_sets()[..]
    else {
        panic!("one save: {:?}", flow.fake.note_sets());
    };
    (target.clone(), *text_len, base.clone())
}

fn day() -> NoteTarget {
    NoteTarget::Day { day: FRIDAY.into() }
}

pub(super) fn from(text: &str) -> NoteBase {
    NoteBase::Digest {
        digest: digest(text),
    }
}

#[tokio::test]
async fn a_new_day_note_is_saved_from_an_empty_base_while_saving_shows() {
    let mut flow = friday(false).await;
    flow.fake.hold_note_set();
    flow.editor_writes("Call the plumber.\n\n", 0);

    flow.press(KeyCode::Char('a')).await;

    assert_eq!(the_save(&flow), (day(), DAY_NOTE.len(), NoteBase::Empty));
    assert_eq!(flow.notice(), Some(SAVING));
    assert_eq!(
        note_files(&flow).len(),
        1,
        "the file stays until the answer"
    );
}

#[tokio::test]
async fn a_changed_event_note_is_saved_from_the_reads_digest() {
    let mut flow = budget_noted().await;
    flow.fake.hold_note_set();
    let text = "Ask for Q4.\nThen hiring.\nAnd travel.";
    flow.editor_writes(text, 0);

    flow.press(KeyCode::Char('a')).await;

    let target = NoteTarget::Event { id: BUDGET };
    assert_eq!(the_save(&flow), (target, text.len(), from(BUDGET_NOTE)));
}

#[tokio::test]
async fn a_saved_note_deletes_its_file_says_so_and_reads_the_notes_again() {
    let cases = [
        (
            friday(false).await,
            "added a note for Fri 10 Oct · z undoes",
        ),
        (
            friday(true).await,
            "saved the note for Fri 10 Oct · z undoes",
        ),
        (
            budget_chosen().await,
            "added a note to \"Budget sync\" · z undoes",
        ),
        (
            budget_noted().await,
            "saved your note on \"Budget sync\" · z undoes",
        ),
    ];
    for (mut flow, words) in cases {
        let before = notes_reads(&flow);
        flow.editor_writes("Something new.", 0);

        flow.press(KeyCode::Char('a')).await;

        assert_eq!(flow.notice(), Some(words));
        assert_eq!(note_files(&flow), Vec::<PathBuf>::new(), "{words}");
        assert_eq!(notes_reads(&flow), before + 1, "{words}");
    }
}

#[tokio::test]
async fn nothing_written_in_a_new_note_adds_nothing() {
    let mut flow = friday(false).await;

    flow.press(KeyCode::Char('a')).await;

    assert_eq!(
        flow.notice(),
        Some("Nothing written, so no note was added.")
    );
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.note_sets(), []);
}

#[tokio::test]
async fn a_note_unchanged_but_for_line_ends_and_trailing_space_saves_nothing() {
    let mut flow = friday(true).await;
    flow.editor_writes("Call the plumber.\r\n\n   ", 0);

    flow.press(KeyCode::Char('a')).await;

    assert_eq!(flow.notice(), Some("No changes, so nothing was saved."));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.note_sets(), []);
}

#[tokio::test]
async fn an_emptied_note_asks_before_it_is_removed() {
    let mut flow = budget_noted().await;
    flow.editor_writes("  \n", 0);

    flow.press(KeyCode::Char('a')).await;

    assert!(flow.shown().contains("Remove note"), "{}", flow.shown());
    let first = "Your note on \"Budget sync\": Ask for Q4.";
    assert_eq!(box_lines(&flow), [first, REMOVE_LINE]);
    assert_eq!(flow.fake.note_sets(), []);

    let mut flow = friday(true).await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    let first = "The note for Fri 10 Oct: Call the plumber.";
    assert_eq!(box_lines(&flow), [first, REMOVE_LINE]);
}

#[tokio::test]
async fn yes_removes_the_note_from_the_reads_digest() {
    let mut flow = budget_noted().await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.fake.hold_note_set();

    flow.press(KeyCode::Char('y')).await;

    let target = NoteTarget::Event { id: BUDGET };
    assert_eq!(the_save(&flow), (target, 0, from(BUDGET_NOTE)));
    assert_eq!(flow.notice(), Some(SAVING));
    assert!(flow.screen.modal.is_none());
}

#[tokio::test]
async fn a_removed_note_deletes_its_file_and_says_so() {
    for (mut flow, words) in [
        (
            budget_noted().await,
            "removed your note on \"Budget sync\" · z undoes",
        ),
        (
            friday(true).await,
            "removed the note for Fri 10 Oct · z undoes",
        ),
    ] {
        flow.editor_writes("", 0);
        flow.press(KeyCode::Char('a')).await;

        flow.press(KeyCode::Char('y')).await;

        assert_eq!(flow.notice(), Some(words));
        assert_eq!(note_files(&flow), Vec::<PathBuf>::new(), "{words}");
    }
}

#[tokio::test]
async fn no_removes_nothing_and_deletes_the_emptied_file() {
    let mut flow = budget_noted().await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some("Nothing was removed."));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.note_sets(), []);
    assert!(flow.screen.modal.is_none());
}

#[tokio::test]
async fn a_failed_exit_asks_to_keep_the_text_and_yes_saves_it() {
    let mut flow = friday(false).await;
    flow.editor_writes(DAY_NOTE, 3);

    flow.press(KeyCode::Char('a')).await;

    assert!(
        flow.shown().contains("Keep what you wrote?"),
        "{}",
        flow.shown()
    );
    let lines = [
        "The editor exited with status 3.",
        "Yes saves the note; no discards what you wrote.",
    ];
    assert_eq!(box_lines(&flow), lines);
    assert_eq!(flow.fake.note_sets(), []);
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(the_save(&flow), (day(), DAY_NOTE.len(), NoteBase::Empty));
    assert_eq!(
        flow.notice(),
        Some("added a note for Fri 10 Oct · z undoes")
    );
}

#[tokio::test]
async fn no_to_keeping_the_text_saves_nothing_and_deletes_the_file() {
    let mut flow = friday(false).await;
    flow.editor_writes(DAY_NOTE, 3);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(NOTHING_SAVED));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.note_sets(), []);
}

#[tokio::test]
async fn a_note_that_does_not_read_back_asks_to_edit_it_again() {
    let mut flow = friday(false).await;
    let long = "x".repeat(MAX_NOTE_BYTES + 1);
    flow.editor_writes(long.clone(), 0);

    flow.press(KeyCode::Char('a')).await;

    assert!(flow.shown().contains("Edit again?"), "{}", flow.shown());
    let again = "Yes opens the same text again; no discards it.";
    assert_eq!(box_lines(&flow), [NOTE_TOO_LARGE, again]);
    let [path] = &note_files(&flow)[..] else {
        panic!("one file: {:?}", note_files(&flow));
    };
    let path = path.clone();
    let seen = flow.editor_writes(DAY_NOTE, 0);
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(
        *seen.lock().unwrap(),
        [(path, long)],
        "the same file, as left"
    );
    assert_eq!(the_save(&flow), (day(), DAY_NOTE.len(), NoteBase::Empty));
}

#[tokio::test]
async fn no_to_editing_again_saves_nothing_and_deletes_the_file() {
    let mut flow = friday(false).await;
    flow.editor_writes("x".repeat(MAX_NOTE_BYTES + 1), 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('n')).await;

    assert_eq!(flow.notice(), Some(NOTHING_SAVED));
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.note_sets(), []);
}

#[tokio::test]
async fn a_day_in_another_year_is_named_with_its_year() {
    let flow = friday(false).await;

    let words = |day| flow.screen.day_words(day);

    assert_eq!(words(date(2025, 10, 8)), "Wed 8 Oct");
    assert_eq!(words(date(2024, 10, 8)), "Tue 8 Oct 2024");
    assert_eq!(words(date(2026, 1, 2)), "Fri 2 Jan 2026");
}

/// A save for a day in another year names the day with its year in the notice too.
#[tokio::test]
async fn a_save_for_a_day_in_another_year_names_its_year_in_the_notice() {
    let mut flow = flow_with(Setup::on("2025-12-31", Vec::new())).await;
    flow.press(KeyCode::Char('l')).await;
    flow.press(KeyCode::Char('l')).await;
    assert_eq!(flow.screen.cursor(), Some(date(2026, 1, 2)));
    flow.editor_writes(DAY_NOTE, 0);

    flow.press(KeyCode::Char('a')).await;

    let words = "added a note for Fri 2 Jan 2026 · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

/// A note added to an event with no title names it as the details do.
#[tokio::test]
async fn a_note_added_to_an_untitled_event_names_it_no_title() {
    let untitled = EventSummary {
        summary: String::new().into(),
        ..budget()
    };
    let mut flow = chosen(untitled.clone(), budget_detail(untitled), None).await;
    flow.editor_writes(DAY_NOTE, 0);

    flow.press(KeyCode::Char('a')).await;

    let words = "added a note to \"(no title)\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn the_saving_states_debug_names_the_stage_and_lengths_never_the_text() {
    let mut flow = friday(false).await;
    flow.fake.hold_note_set();
    flow.editor_writes(DAY_NOTE, 0);
    flow.press(KeyCode::Char('a')).await;

    let printed = format!("{:?}", flow.screen.note_flow);

    assert!(printed.contains("Saving"), "{printed}");
    assert!(printed.contains(&DAY_NOTE.len().to_string()), "{printed}");
    assert!(!printed.contains("plumber"), "{printed}");
    assert!(!printed.contains("notes"), "no path: {printed}");
}
