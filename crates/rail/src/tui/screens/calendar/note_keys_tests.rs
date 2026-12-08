//! The keys the user binds, as the note words name them: the details' lines, the grid's and the
//! Event view's hint rows, a save's notice and the Remove box name the keys in force; and `a` in
//! Day, in Agenda and over the grid after `Esc` writes the note of what the details show.

use std::sync::Arc;

use crossterm::event::KeyCode;

use super::details_mark_tests::keymap_from;
use super::fixtures::{Setup, press, rows};
use super::inspector_fixtures::{beside, budget_sync, details, inspector};
use super::new_event_tests::{Seen, flow_with};
use super::note_details_tests::{BUDGET_NOTE, block, budget_body, typed};
use super::note_outcome_tests::{DAY_NOTE, box_lines, budget_noted, friday};
use super::notes_tests::noted;

const NOTE_ON_N: &str = "[keys]\n\"calendar.note\" = \"N\"\n";
const UNDO_ON_U: &str = "[keys]\n\"global.undo\" = \"U\"\n";
/// Friday's standup, the event `J` chooses first on Friday in each view.
const STANDUP: i64 = 20;
const FRIDAY_FILE: &str = "day-2025-10-10.txt";

/// The names of the files the editor was opened on, oldest first.
fn opened(seen: &Seen) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let names = seen.iter().filter_map(|(path, _)| path.file_name());
    names
        .map(|name| name.to_string_lossy().into_owned())
        .collect()
}

/// `[keys] "calendar.note" = "N"`: Friday, with no note and nothing chosen, offers `N`, and
/// Budget sync's note, once read, says `N` edits it.
#[tokio::test]
async fn the_details_name_the_note_key_in_force() {
    let (mut screen, fake) = beside(noted()).await;
    screen.set_keymap(Arc::new(keymap_from(NOTE_ON_N)));
    fake.set_event(budget_sync());
    fake.set_note(Some(budget_body(BUDGET_NOTE)));

    let friday = details(&inspector(&screen));
    typed(&mut screen, "hhJ").await;

    let offer = friday.first().map(String::as_str);
    assert_eq!(offer, Some("N writes a note for this day."), "{friday:?}");
    assert_eq!(block(&screen, 1), ["Your note (N edits):"]);
}

/// `[keys] "calendar.note" = "N"`: the grid's hint row, and the Event view's once `Tab` focuses
/// the inspector, offer `N note`.
#[tokio::test]
async fn the_hint_rows_name_the_note_key_in_force() {
    let (mut screen, _) = beside(noted()).await;
    screen.set_keymap(Arc::new(keymap_from(NOTE_ON_N)));

    let grid = rows(&screen, 90, 24).swap_remove(23);
    press(&mut screen, KeyCode::Tab).await;
    let event = rows(&screen, 90, 24).swap_remove(23);

    assert!(grid.contains("N note"), "{grid}");
    assert!(event.starts_with("J/K event  N note"), "{event}");
}

/// `[keys] "global.undo" = "U"`: a save's notice offers `U`.
#[tokio::test]
async fn a_saves_notice_names_the_undo_key_in_force() {
    let mut flow = friday(false).await;
    flow.screen.set_keymap(Arc::new(keymap_from(UNDO_ON_U)));
    flow.editor_writes(DAY_NOTE, 0);

    flow.press(KeyCode::Char('a')).await;

    let words = "added a note for Fri 10 Oct · U undoes";
    assert_eq!(flow.notice(), Some(words));
}

/// `[keys] "global.undo" = "U"`: the Remove box says `U` undoes the removal.
#[tokio::test]
async fn the_remove_box_names_the_undo_key_in_force() {
    let mut flow = budget_noted().await;
    flow.screen.set_keymap(Arc::new(keymap_from(UNDO_ON_U)));
    flow.editor_writes("", 0);

    flow.press(KeyCode::Char('a')).await;

    let line = "Rail keeps no other copy; U undoes the removal right after.";
    let lines = box_lines(&flow);
    assert_eq!(lines.last().map(String::as_str), Some(line), "{lines:?}");
}

/// In Day and in Agenda, `a` writes Friday's note with nothing chosen, and the standup's once
/// `J` chooses it.
#[tokio::test]
async fn a_in_day_and_agenda_writes_the_days_note_or_the_chosen_events() {
    for view in ['d', 'A'] {
        let mut flow = flow_with(Setup::october()).await;
        let seen = flow.editor_writes("", 0);
        flow.press(KeyCode::Char(view)).await;

        flow.press(KeyCode::Char('a')).await;
        flow.press(KeyCode::Char('J')).await;
        assert_eq!(flow.screen.choice.id, Some(STANDUP), "{view}");
        flow.press(KeyCode::Char('a')).await;

        let standup = format!("event-{STANDUP}.txt");
        assert_eq!(opened(&seen), [FRIDAY_FILE, standup.as_str()], "{view}");
    }
}

/// Over the grid, `Esc` clears the choice `J` made, so `a` writes the day's note.
#[tokio::test]
async fn over_the_grid_j_then_esc_then_a_writes_the_days_note() {
    let mut flow = flow_with(Setup::october()).await;
    let seen = flow.editor_writes("", 0);
    flow.press(KeyCode::Char('J')).await;
    assert_eq!(flow.screen.choice.id, Some(STANDUP));

    flow.press(KeyCode::Esc).await;
    flow.press(KeyCode::Char('a')).await;

    assert_eq!(opened(&seen), [FRIDAY_FILE]);
}
