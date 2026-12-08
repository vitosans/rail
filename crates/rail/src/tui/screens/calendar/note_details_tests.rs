//! The details' note: read with `calendar.note` for the chosen event or, with nothing chosen,
//! the cursor's day, only once the shown range's notes are held and give it a note; read again
//! for a new subject, after a pass, and when a notes reply gives the subject a note it had not;
//! never while the details are hidden. Then its block: after `Join:` and before the attendees,
//! its lines escaped with their breaks kept, while it is read, after its read failed, gone from
//! the daemon, given by a notes reply; with nothing chosen the day's note and its kept notes over
//! how to choose; and the blocks' snapshots.

use crossterm::event::KeyCode;
use rail_core::ops::{EventNoteLine, NoteTarget, NoteWhen, NotesReply};
use ratatui::style::Color;

use super::CalendarScreen;
use super::fixtures::{Answers, Setup, at, buffer, day_note, event_note, note_body, press, rows};
use super::inspector_fixtures::{
    INNER_TOP, RULE, SIZES, Shot, TEXT_LEFT, beside, budget_sync, details, inspector,
};
use super::notes_tests::{Prepare, noted, october_notes, pass, wednesday_noted};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{CalendarEvent, FakeCalendar, FakeNoteRead, NoteEvent};
use crate::tui::screen::Screen;
use crate::tui::test_util::settle;
use crate::tui::theme::Theme;

const BUDGET_SYNC: i64 = 5;
const FRIDAY_STANDUP: i64 = 20;
const STORE_BUSY: &str = "the store is busy";
/// Budget sync's note as `calendar.note` gives it.
pub(super) const BUDGET_NOTE: &str = "Ask for Q4.\nThen hiring.";

pub(super) async fn typed(screen: &mut CalendarScreen, text: &str) {
    for key in text.chars() {
        press(screen, KeyCode::Char(key)).await;
    }
}

/// What each `calendar.note` the fake was asked for named.
pub(super) fn note_targets(fake: &FakeCalendar) -> Vec<NoteTarget> {
    let reads = fake.note_reads.lock().unwrap();
    let notes = reads.iter().filter_map(|read| match read {
        FakeNoteRead::Note { target, .. } => Some(target.clone()),
        FakeNoteRead::Notes { .. } => None,
    });
    notes.collect()
}

fn day(day: &str) -> NoteTarget {
    NoteTarget::Day { day: day.into() }
}

fn event(id: i64) -> NoteTarget {
    NoteTarget::Event { id }
}

/// From Friday, `hh` reaches Wednesday 8, whose day note is read with nothing chosen; `J`
/// chooses Budget sync, whose note is read; the next `J` chooses a standup with no note, and
/// nothing is read for it.
#[tokio::test]
async fn the_details_read_the_chosen_events_note_and_with_nothing_chosen_the_days() {
    let (mut screen, fake) = beside(noted()).await;

    typed(&mut screen, "hhJJ").await;

    assert_eq!(note_targets(&fake), [day("2025-10-08"), event(BUDGET_SYNC)]);
}

/// Every read held: nothing is read for Friday until its notes come, and then its note is.
#[tokio::test]
async fn the_details_read_no_note_until_the_ranges_notes_are_held() {
    let held = Setup {
        answers: Answers::Held,
        ..Setup::october()
    };
    let (mut screen, fake) = beside(held).await;
    typed(&mut screen, "lh").await;
    assert_eq!(note_targets(&fake), [], "the notes are not read yet");
    let reply = NotesReply {
        days: vec![day_note("2025-10-10", "Pay the rent.")],
        events: Vec::new(),
        truncated: false,
    };
    let range = screen.shown_range().unwrap();
    let event = NoteEvent::Notes {
        id: 1,
        range,
        result: Ok(reply),
    };

    let effects = screen.update(Msg::Task(TaskResult::Calendar(CalendarEvent::Notes(event))));
    settle(&mut screen, effects).await;

    assert_eq!(note_targets(&fake), [day("2025-10-10")]);
}

/// Friday's standup, chosen, has no note; the week's read gives it one, and it is read.
#[tokio::test]
async fn a_notes_reply_giving_the_chosen_event_a_note_reads_it() {
    let (mut screen, fake) = beside(noted()).await;
    typed(&mut screen, "J").await;
    assert_eq!(note_targets(&fake), [], "the standup has no note");
    let mut notes = october_notes();
    let starts_at = at("UTC", "2025-10-10T09:00");
    let when = NoteWhen::Timed { starts_at };
    notes.events.push(event_note(
        4,
        Some(FRIDAY_STANDUP),
        "Standup",
        when,
        "Demo first.",
    ));
    fake.set_notes(notes);

    typed(&mut screen, "w").await;

    assert_eq!(note_targets(&fake), [event(FRIDAY_STANDUP)]);
}

/// Wednesday's note and Budget sync's, Budget sync's again after a pass, then Saturday's once
/// `l` reaches it, the choice cleared on the way.
#[tokio::test]
async fn the_details_read_the_note_again_for_a_new_subject_and_after_a_pass() {
    let (mut screen, fake) = beside(noted()).await;
    typed(&mut screen, "hhJ").await;

    pass(&mut screen, 2).await;
    typed(&mut screen, "lll").await;

    let expected = [
        day("2025-10-08"),
        event(BUDGET_SYNC),
        event(BUDGET_SYNC),
        day("2025-10-11"),
    ];
    assert_eq!(note_targets(&fake), expected);
}

/// At 90 columns the details show only in the opened inspector: until `Enter`, nothing is read.
#[tokio::test]
async fn hidden_details_read_no_note() {
    let (mut screen, fake) = noted().shown_with_fake().await;
    rows(&screen, 90, 24);

    typed(&mut screen, "hhJ").await;
    assert_eq!(note_targets(&fake), [], "the details are hidden");
    press(&mut screen, KeyCode::Enter).await;

    assert_eq!(note_targets(&fake), [event(BUDGET_SYNC)]);
}

/// Budget sync's note body, as `calendar.note` gives `text`.
pub(super) fn budget_body(text: &str) -> rail_core::ops::NoteBody {
    note_body(text, Some(1), Some("Budget sync"))
}

/// The details' rows beside the grid from `Your note:`, `count` of them.
pub(super) fn block(screen: &CalendarScreen, count: usize) -> Vec<String> {
    let shown = details(&inspector(screen));
    let from = shown.iter().position(|row| row.starts_with("Your note"));
    let rows = shown
        .into_iter()
        .skip(from.unwrap_or(usize::MAX))
        .take(count);
    rows.collect()
}

#[tokio::test]
async fn the_chosen_events_note_comes_after_join_and_before_the_attendees() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.set_note(Some(budget_body(BUDGET_NOTE)));

    typed(&mut screen, "hhJ").await;

    let shown = details(&inspector(&screen));
    let join = shown.iter().position(|row| row.starts_with("Join: "));
    let after: Vec<&str> = (shown.iter())
        .skip(join.map_or(usize::MAX, |at| at + 1))
        .map(String::as_str)
        .collect();
    let note = ["Your note:", "Ask for Q4.", "Then hiring.", ""];
    assert_eq!(after.get(..note.len()), Some(&note[..]));
    let attendees = after.get(note.len()).copied().unwrap_or_default();
    assert!(attendees.starts_with("Attendees: 3"), "{after:?}");
}

/// Split on its line breaks first, so a control character shows as its escape and the breaks
/// stay; tabs are expanded to the next stop, not escaped. The details' wrap drops a line's
/// leading spaces, as it does a description's, so the second tab shows the expansion.
#[tokio::test]
async fn the_notes_lines_keep_their_breaks_with_tabs_expanded_and_controls_escaped() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.set_note(Some(budget_body("Ask\u{1b} for Q4.\n\tline\ttwo")));

    typed(&mut screen, "hhJ").await;

    let rows = ["Your note:", "Ask\\u{1b} for Q4.", "line    two", ""];
    assert_eq!(block(&screen, 4), rows);
}

/// While it is read the block says so, muted, before the attendees' read says the same; a failed
/// read says so in the block and in the bar.
#[tokio::test]
async fn a_note_being_read_or_not_read_says_so_in_its_block() {
    let (mut reading, held) = beside(noted()).await;
    held.hold_reads();
    typed(&mut reading, "hhJ").await;
    let (mut failed, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.fail_note(STORE_BUSY);
    typed(&mut failed, "hhJ").await;

    let read_out = [
        "Your note:",
        "Reading your note…",
        "",
        "Reading the attendees and description…",
    ];
    assert_eq!(block(&reading, 4), read_out);
    assert_eq!(
        block(&failed, 3),
        ["Your note:", "Could not read your note.", ""]
    );
    let notice = failed.status.notice().map(str::to_string);
    assert_eq!(
        notice,
        Some(format!("Could not read your note: {STORE_BUSY}"))
    );
    let shown = details(&inspector(&reading));
    let at = shown.iter().position(|row| row == "Reading your note…");
    let row = INNER_TOP + RULE + 1 + at.unwrap_or_default();
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);
    let cell = (u16::try_from(TEXT_LEFT), u16::try_from(row));
    let (Ok(x), Ok(y)) = cell else {
        panic!("the inspector's cell is off the screen");
    };
    assert_eq!(buffer(&reading, 150, 40)[(x, y)].fg, muted);
}

/// A note whose event the daemon no longer has: no block and no notice, as for its event.
#[tokio::test]
async fn a_note_gone_from_the_daemon_draws_nothing_and_says_nothing() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.missing_note();

    typed(&mut screen, "hhJ").await;

    assert_eq!(block(&screen, 1), Vec::<String>::new());
    assert_eq!(screen.status.notice(), None);
}

/// Friday's standup has no note and no block; once a notes reply gives it one, the block shows,
/// its blank line the details' last and so not drawn.
#[tokio::test]
async fn a_notes_reply_giving_the_chosen_event_a_note_shows_its_block() {
    let (mut screen, fake) = beside(noted()).await;
    typed(&mut screen, "J").await;
    let before = block(&screen, 3);
    let mut notes = october_notes();
    let when = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-10T09:00"),
    };
    let standup = event_note(4, Some(FRIDAY_STANDUP), "Standup", when, "Demo first.");
    notes.events.push(standup);
    fake.set_notes(notes);
    fake.set_note(Some(note_body("Demo first.", Some(4), Some("Standup"))));

    pass(&mut screen, 2).await;

    assert_eq!(before, Vec::<String>::new());
    assert_eq!(block(&screen, 3), ["Your note:", "Demo first."]);
}

/// With nothing chosen on Wednesday: its note, the note kept from Vendor sync, then how to
/// choose.
#[tokio::test]
async fn with_nothing_chosen_the_details_show_the_days_note_and_its_kept_notes() {
    let (mut screen, fake) = beside(noted()).await;
    let text = "Bring the budget sheet.\nAnd the pens.";
    fake.set_note(Some(note_body(text, None, None)));

    typed(&mut screen, "hh").await;

    let expected = [
        "Your note for Wed 8 Oct:",
        "Bring the budget sheet.",
        "And the pens.",
        "",
        "Vendor sync, 11:00 (not in Rail now):",
        "Bring the contract.",
        "",
        "J or K chooses an event; Enter opens it.",
    ];
    assert_eq!(details(&inspector(&screen)), expected);
}

/// A kept note's first line has its tabs expanded (the wrap drops its leading spaces), its
/// controls escaped and ` …` when more follows; an all-day one says `all day`.
#[tokio::test]
async fn a_kept_notes_first_line_in_the_details_is_expanded_escaped_and_marked_when_cut() {
    let when = NoteWhen::AllDay {
        start_date: "2025-10-08".into(),
    };
    let kept = EventNoteLine {
        more: true,
        ..event_note(9, None, "Offsite", when, "\tBook\tthe train.\u{1b}")
    };
    let notes = NotesReply {
        days: Vec::new(),
        events: vec![kept],
        truncated: false,
    };
    let (mut screen, _) = beside(Setup {
        notes,
        ..Setup::october()
    })
    .await;

    typed(&mut screen, "hh").await;

    let shown = details(&inspector(&screen));
    let block = [
        "Offsite, all day (not in Rail now):",
        "Book    the train.\\u{1b} …",
        "",
    ];
    let first: Vec<&str> = shown.iter().take(block.len()).map(String::as_str).collect();
    assert_eq!(first, block);
}

/// Budget sync's note while it is read and after its read failed, opened at 90×24 and beside the
/// grid; and Wednesday's note with its kept note, nothing chosen.
#[tokio::test]
async fn the_details_note_states_at_both_sizes() {
    let chosen = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Enter];
    let wednesday = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Tab];
    for (width, height) in SIZES {
        let shots: [(&str, Prepare, &[KeyCode]); 3] = [
            ("note_reading", FakeCalendar::hold_reads, &chosen),
            ("note_failed", fail_budget_note, &chosen),
            ("day_notes", wednesday_noted, &wednesday),
        ];
        for (name, prepare, keys) in shots {
            let shot = Shot {
                prepare,
                ..Shot::new(noted(), keys)
            };
            insta::assert_snapshot!(
                format!("calendar_inspector_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}

/// Budget sync's details as `calendar.event` gives them, and its note's read failing.
fn fail_budget_note(fake: &FakeCalendar) {
    fake.set_event(budget_sync());
    fake.fail_note(STORE_BUSY);
}
