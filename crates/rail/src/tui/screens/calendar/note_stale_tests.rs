//! A save's other answers: the note changed or removed meanwhile (the Changed and Removed boxes,
//! their yes and no), a removal that meets either, a failure that keeps the text, and a box an
//! answer needs taking the place of one already open while other answers leave it.

use std::path::{Path, PathBuf};

use crossterm::event::KeyCode;
use rail_core::ops::notes::digest;
use rail_core::ops::{NoteBase, NoteSetOutcome, NoteSetReply, OpError};

use super::edit_tests::answers;
use super::fixtures::note_body;
use super::new_event_tests::Flow;
use super::note_outcome_tests::{
    DAY_NOTE, NOTHING_SAVED, box_lines, budget_noted, friday, from, note_files,
};
use crate::tui::app::{Effect, Msg, TaskResult};
use crate::tui::data::{CalendarEvent, NoteEvent};
use crate::tui::modals::Modal;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::key;

/// Budget sync's note file by the note's own id, and by the event's.
const NOTE_FILE: &str = "note-5.txt";
const EVENT_FILE: &str = "event-30.txt";
const MINE: &str = "Mine.";
const THEIRS: &str = "Theirs.";
const CHANGED: &str = "The note changed while you were writing.";
const REMOVED: &str = "The note was removed while you were writing.";
const OVER: &str =
    "Yes saves yours over it; no keeps what you wrote for the next time you edit this note.";
const AS_NEW: &str =
    "Yes saves yours as a new note; no keeps what you wrote for the next time you edit this note.";

/// `Stale`, the note now being `current`.
fn stale(current: Option<&str>) -> NoteSetReply {
    let current = current.map(|text| note_body(text, None, None));
    let outcome = NoteSetOutcome::Stale { current };
    NoteSetReply { outcome }
}

/// The bases of the saves sent, oldest first.
fn bases(flow: &Flow) -> Vec<NoteBase> {
    let sets = flow.fake.note_sets().into_iter();
    sets.map(|set| set.base).collect()
}

/// The id of the one save sent.
fn the_save_id(flow: &Flow) -> u64 {
    let sets = flow.fake.note_sets();
    assert_eq!(sets.len(), 1, "one save went out: {sets:?}");
    sets[0].id
}

/// Save `id` answered by hand.
fn save_answer(id: u64, result: Result<NoteSetReply, OpError>) -> Msg {
    let event = NoteEvent::NoteSet { id, result };
    Msg::Task(TaskResult::Calendar(CalendarEvent::Notes(event)))
}

#[tokio::test]
async fn a_note_changed_meanwhile_asks_and_yes_saves_yours_over_it() {
    let mut flow = friday(true).await;
    flow.fake.note_set_answer(Ok(stale(Some(THEIRS))));
    flow.editor_writes(MINE, 0);

    flow.press(KeyCode::Char('a')).await;

    assert!(
        flow.shown().contains("The note changed"),
        "{}",
        flow.shown()
    );
    assert_eq!(box_lines(&flow), [CHANGED, OVER]);
    assert_eq!(note_files(&flow).len(), 1, "the text waits in its file");
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(bases(&flow), [from(DAY_NOTE), from(THEIRS)]);
    assert_eq!(
        flow.notice(),
        Some("saved the note for Fri 10 Oct · z undoes")
    );
    assert_eq!(note_files(&flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_note_changed_once_more_asks_again() {
    let mut flow = friday(true).await;
    flow.fake.note_set_answer(Ok(stale(Some(THEIRS))));
    flow.fake.note_set_answer(Ok(stale(Some("Theirs again."))));
    flow.editor_writes(MINE, 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('y')).await;

    assert_eq!(box_lines(&flow), [CHANGED, OVER]);
    flow.press(KeyCode::Char('y')).await;
    let again = from("Theirs again.");
    assert_eq!(bases(&flow), [from(DAY_NOTE), from(THEIRS), again]);
}

#[tokio::test]
async fn a_note_removed_meanwhile_asks_and_yes_saves_yours_as_a_new_note() {
    let mut flow = friday(true).await;
    flow.fake.note_set_answer(Ok(stale(None)));
    flow.editor_writes(MINE, 0);

    flow.press(KeyCode::Char('a')).await;

    assert!(
        flow.shown().contains("The note was removed"),
        "{}",
        flow.shown()
    );
    assert_eq!(box_lines(&flow), [REMOVED, AS_NEW]);
    flow.press(KeyCode::Char('y')).await;
    assert_eq!(bases(&flow), [from(DAY_NOTE), NoteBase::Empty]);
    assert_eq!(
        flow.notice(),
        Some("added a note for Fri 10 Oct · z undoes")
    );
}

#[tokio::test]
async fn no_to_either_box_keeps_what_you_wrote_for_the_next_edit() {
    for current in [Some(THEIRS), None] {
        let mut flow = friday(true).await;
        flow.fake.note_set_answer(Ok(stale(current)));
        flow.editor_writes(MINE, 0);
        flow.press(KeyCode::Char('a')).await;

        flow.press(KeyCode::Char('n')).await;

        assert_eq!(flow.notice(), Some(NOTHING_SAVED), "{current:?}");
        assert_eq!(note_files(&flow).len(), 1, "{current:?}");
        let seen = flow.editor_writes(MINE, 0);
        flow.press(KeyCode::Char('a')).await;
        let opened = seen.lock().unwrap();
        let texts: Vec<&str> = opened.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, [MINE], "the text left opens again: {current:?}");
    }
}

#[tokio::test]
async fn a_removal_that_meets_a_change_removes_nothing_and_deletes_the_empty_file() {
    for current in [Some(THEIRS), None] {
        let mut flow = budget_noted().await;
        flow.editor_writes("", 0);
        flow.press(KeyCode::Char('a')).await;
        flow.fake.note_set_answer(Ok(stale(current)));

        flow.press(KeyCode::Char('y')).await;

        let words = "The note changed while you were writing, so nothing was removed.";
        assert_eq!(flow.notice(), Some(words), "{current:?}");
        assert_eq!(note_files(&flow), Vec::<PathBuf>::new(), "{current:?}");
        assert!(flow.screen.modal.is_none(), "{current:?}");
    }
}

#[tokio::test]
async fn a_failed_save_keeps_the_text_and_says_it_opens_next_time() {
    let mut flow = friday(false).await;
    let error = OpError::internal("the store is busy");
    flow.fake.note_set_answer(Err(error.clone()));
    flow.editor_writes(MINE, 0);

    flow.press(KeyCode::Char('a')).await;

    let line = error_line(&error);
    let words = format!(
        "Could not save the note: {line}. What you wrote opens the next time you edit this note."
    );
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
    assert_eq!(note_files(&flow).len(), 1);
}

#[tokio::test]
async fn a_box_the_answer_needs_takes_the_place_of_an_open_palette() {
    let mut flow = friday(false).await;
    flow.fake.hold_note_set();
    flow.editor_writes(MINE, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char(':')).await;
    let id = the_save_id(&flow);

    flow.screen.update(save_answer(id, Ok(stale(None))));

    assert_eq!(box_lines(&flow), [REMOVED, AS_NEW]);
}

#[tokio::test]
async fn an_answer_that_needs_no_box_leaves_an_open_palette_alone() {
    let saved = NoteSetOutcome::Saved {
        digest: digest(MINE),
    };
    let busy = OpError::internal("the store is busy");
    for result in [Ok(NoteSetReply { outcome: saved }), Err(busy)] {
        let mut flow = friday(false).await;
        flow.fake.hold_note_set();
        flow.editor_writes(MINE, 0);
        flow.press(KeyCode::Char('a')).await;
        flow.press(KeyCode::Char(':')).await;
        let id = the_save_id(&flow);

        flow.screen.update(save_answer(id, result));

        assert!(matches!(flow.screen.modal, Some(Modal::Palette(_))));
        assert_ne!(flow.notice(), Some("Saving the note…"));
    }
}

/// Budget sync's note, read with its own id, opens in `note-5.txt`; an answer naming no note id
/// moves the text to `event-30.txt` before its box asks, and either box's yes deletes the file
/// there, leaving nothing under the old name.
#[tokio::test]
async fn yes_to_either_box_deletes_the_file_under_the_name_it_moved_to() {
    for current in [Some(THEIRS), None] {
        let mut flow = budget_noted().await;
        flow.fake.note_set_answer(Ok(stale(current)));
        let seen = flow.editor_writes(MINE, 0);
        flow.press(KeyCode::Char('a')).await;
        let moved = note_files(&flow);

        flow.press(KeyCode::Char('y')).await;

        let opened = seen.lock().unwrap()[0].0.clone();
        assert!(opened.ends_with(NOTE_FILE), "{current:?}: {opened:?}");
        assert_eq!(moved, [opened.with_file_name(EVENT_FILE)], "{current:?}");
        assert_eq!(note_files(&flow), Vec::<PathBuf>::new(), "{current:?}");
    }
}

/// A move the destination blocks, here a folder made while the editor ran, leaves the text
/// under its old name, and the box still asks.
#[tokio::test]
async fn a_move_that_fails_leaves_the_text_under_its_old_name_and_the_box_asks() {
    let mut flow = budget_noted().await;
    flow.fake.note_set_answer(Ok(stale(None)));
    flow.editor.set(|path: &Path| {
        std::fs::create_dir(path.with_file_name(EVENT_FILE)).map_err(|e| e.to_string())?;
        std::fs::write(path, MINE).map_err(|e| e.to_string())?;
        Ok(0)
    });

    flow.press(KeyCode::Char('a')).await;

    assert_eq!(box_lines(&flow), [REMOVED, AS_NEW]);
    let old = flow.screen.ctx.paths.notes_dir().join(NOTE_FILE);
    assert_eq!(std::fs::read_to_string(old).ok().as_deref(), Some(MINE));
}

/// While the Changed box asks, the flow's `Debug` names the stage, and neither the text typed
/// nor its file.
#[tokio::test]
async fn the_flows_debug_while_a_box_asks_holds_neither_the_text_nor_the_file() {
    let mut flow = budget_noted().await;
    flow.fake.note_set_answer(Ok(stale(Some(THEIRS))));
    flow.editor_writes(MINE, 0);
    flow.press(KeyCode::Char('a')).await;

    let debug = format!("{:?}", flow.screen.note_flow);

    assert_eq!(note_files(&flow).len(), 1, "the text waits in its file");
    assert!(debug.contains("Asking"), "{debug}");
    assert!(!debug.contains(MINE), "{debug}");
    assert!(!debug.contains(EVENT_FILE), "{debug}");
}

/// While the editor has the note, the flow's `Debug` holds neither the file's name nor the note.
#[tokio::test]
async fn the_flows_debug_while_the_editor_runs_holds_neither_the_file_nor_the_note() {
    let mut flow = budget_noted().await;
    let read = flow.screen.update(Msg::Key(key(KeyCode::Char('a'))));
    let given = answers(read).await.into_iter();

    let effects: Vec<Effect> = given
        .flat_map(|done| flow.screen.update(Msg::Task(done)))
        .collect();
    let debug = format!("{:?}", flow.screen.note_flow);

    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::RunEditor { .. }))
    );
    assert!(debug.contains("Editor"), "{debug}");
    assert!(!debug.contains(NOTE_FILE), "{debug}");
    assert!(!debug.contains("Ask for Q4"), "{debug}");
}
