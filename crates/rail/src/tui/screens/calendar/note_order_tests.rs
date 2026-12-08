//! Note rows in the lists and the details: a list with notes in sizes too small for it; the kept
//! notes among the events (an all-day one after the all-day group, a timed one by its start and
//! after an event that starts with it, and the reply's order sorted); a day note's tab expanded;
//! the kept row muted and untitled; the details' header colours and a kept note's time, and the
//! kept note's summary escaped; the note mark's colour off the chosen row; the empty line under
//! a note-only day's rows; and the chooser's kept rows, in the list's order and with its times.

use crossterm::event::KeyCode;
use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::config::TimeFormat;
use rail_core::ops::{DayNoteLine, EventNoteLine, EventSummary, NoteTarget, NoteWhen, NotesReply};
use ratatui::style::Color;

use super::CalendarScreen;
use super::day_list::DayList;
use super::day_list_tests::{draw, list, texts};
use super::fixtures::{Setup, all_day, at, buffer, day_note, event_note, note_body, rows, timed};
use super::inspector_fixtures::{
    INNER_TOP, RULE, TEXT_LEFT, beside, budget_sync, details, inspector,
};
use super::new_event_tests::{Flow, flow_with};
use super::note_details_tests::{BUDGET_NOTE, budget_body, note_targets, typed};
use super::note_kept_tests::chooser_rows;
use super::note_rows::DayNotes;
use super::notes_tests::{noted, october_notes};
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;
use crate::tui::text::width;
use crate::tui::theme::Theme;

/// The inspector's inner columns and list rows at 150×40.
const COLS: u16 = 42;
const ROWS: u16 = 12;
/// Wide enough for `(no title)` before `(not in Rail now)` in a kept row.
const WIDE: u16 = 45;
const WEDNESDAY: &str = "2025-10-08";
const H24: TimeFormat = TimeFormat::H24;
const NOT_IN_RAIL: &str = "(not in Rail now)";

fn wednesday() -> Date {
    date(2025, 10, 8)
}

/// A note kept from `summary`, an event no longer in Rail, starting at `wall` (UTC) on Wednesday.
pub(super) fn kept_at(note_id: i64, wall: &str, summary: &str) -> EventNoteLine {
    let starts_at = at("UTC", &format!("{WEDNESDAY}T{wall}"));
    let when = NoteWhen::Timed { starts_at };
    event_note(note_id, None, summary, when, "Bring the contract.")
}

/// A note kept from `summary`, an all-day event on Wednesday no longer in Rail.
fn kept_all_day(note_id: i64, summary: &str) -> EventNoteLine {
    let when = NoteWhen::AllDay {
        start_date: WEDNESDAY.into(),
    };
    event_note(note_id, None, summary, when, "Book the train.")
}

/// Wednesday's list of `events` with its own `note` and the notes kept from its events.
fn with_notes<'a>(
    events: &'a [&'a EventSummary],
    note: Option<&'a DayNoteLine>,
    kept: &'a [&'a EventNoteLine],
) -> DayList<'a> {
    let notes = DayNotes {
        day: note,
        kept,
        ..DayNotes::default()
    };
    DayList {
        notes,
        ..list(wednesday(), events)
    }
}

/// `list`'s rows at 150×40, trimmed.
fn drawn(list: &DayList<'_>) -> Vec<String> {
    texts(&draw(list, COLS, ROWS, H24))
}

/// Where the first of `rows` holding `text` is.
fn row_of(rows: &[String], text: &str) -> Option<usize> {
    rows.iter().position(|row| row.contains(text))
}

/// The screen with `notes`, beside the grid.
async fn beside_with(notes: NotesReply) -> CalendarScreen {
    let setup = Setup {
        notes,
        ..Setup::october()
    };
    beside(setup).await.0
}

fn kept_reply(events: Vec<EventNoteLine>) -> NotesReply {
    NotesReply {
        days: Vec::new(),
        events,
        truncated: false,
    }
}

/// The kept rows of Day's list at 90×24, from after the mark to `(not in Rail now)`, with single
/// spaces.
fn listed_kept(screen: &CalendarScreen) -> Vec<String> {
    let drawn = rows(screen, 90, 24);
    let kept = drawn.iter().filter_map(|row| {
        let (_, after) = row.split_once('✎')?;
        let end = after.find(NOT_IN_RAIL)? + NOT_IN_RAIL.len();
        Some(
            after[..end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        )
    });
    kept.collect()
}

/// `keys` pressed in turn.
async fn pressed(flow: &mut Flow, keys: &str) {
    for c in keys.chars() {
        let code = if c == '\r' {
            KeyCode::Enter
        } else {
            KeyCode::Char(c)
        };
        flow.press(code).await;
    }
}

/// The foreground of the cell `x` columns into the inspector's text on its inner row `y`, at
/// 150×40.
fn inspector_fg(screen: &CalendarScreen, x: usize, y: usize) -> Option<Color> {
    let (Ok(x), Ok(y)) = (u16::try_from(TEXT_LEFT + x), u16::try_from(INNER_TOP + y)) else {
        return None;
    };
    buffer(screen, 150, 40).cell((x, y)).map(|cell| cell.fg)
}

#[test]
fn tiny_note_lists_draw_what_fits() {
    let standup = timed(18, "UTC", "2025-10-08T09:30", "2025-10-08T09:45", "Standup");
    let events = [&standup];
    let note = day_note(WEDNESDAY, "Bring the budget sheet.");
    let kept = kept_at(3, "11:00", "Vendor sync");
    let kept_notes = [&kept];
    let day = with_notes(&events, Some(&note), &kept_notes);

    let none = texts(&draw(&day, COLS, 0, H24));
    let one = texts(&draw(&day, COLS, 1, H24));
    let narrow = draw(&day, 2, ROWS, H24);

    assert_eq!(none, Vec::<String>::new(), "no rows, no lines");
    assert_eq!(one, ["WED 8 OCT"]);
    assert!(narrow.iter().all(|line| width(&line.to_string()) <= 2));
}

/// The all-day event, the all-day kept note after its group, then the 08:00 kept note before the
/// 09:00 event.
#[test]
fn kept_notes_sit_among_the_events_by_start() {
    let offsite = all_day(1, "2025-10-08", "2025-10-09", "Offsite");
    let standup = timed(18, "UTC", "2025-10-08T09:00", "2025-10-08T09:15", "Standup");
    let events = [&offsite, &standup];
    let (train, early) = (kept_all_day(4, "Train"), kept_at(3, "08:00", "Early"));
    let kept = [&train, &early];

    let rows = drawn(&with_notes(&events, None, &kept));

    let expected = [
        "WED 8 OCT",
        " ●  all day     Offsite",
        "  ✎ all day     Train (not in Rail now)",
        "  ✎ 08:00       Early (not in Rail now)",
        " ●  09:00-09:15 Standup",
    ];
    assert_eq!(rows, expected);
}

/// The reply gives Wednesday's 11:00 kept note before its all-day one: the all-day one is listed
/// first, before Budget sync, and the 11:00 one after it.
#[tokio::test]
async fn kept_notes_from_the_reply_are_listed_all_day_first_then_by_start() {
    let notes = kept_reply(vec![
        kept_at(3, "11:00", "Vendor sync"),
        kept_all_day(4, "Train"),
    ]);
    let mut screen = beside_with(notes).await;

    typed(&mut screen, "hh").await;

    let shown = inspector(&screen);
    let all_day = row_of(&shown, "✎ all day");
    let budget = row_of(&shown, "Budget sync");
    let timed = row_of(&shown, "✎ 11:00");
    assert!(
        all_day.is_some() && all_day < budget && budget < timed,
        "{shown:?}"
    );
}

/// An event from Tuesday 22:00 to Wednesday 02:00 starts on another day, so on Wednesday the
/// all-day kept note comes after it.
#[test]
fn a_kept_note_comes_after_an_event_running_on_from_the_day_before() {
    let late = timed(
        30,
        "UTC",
        "2025-10-07T22:00",
        "2025-10-08T02:00",
        "Late shift",
    );
    let events = [&late];
    let train = kept_all_day(4, "Train");
    let kept = [&train];

    let rows = drawn(&with_notes(&events, None, &kept));

    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[1].contains("Late shift"), "{rows:?}");
    assert_eq!(rows[2], "  ✎ all day     Train (not in Rail now)");
}

/// A kept note at 08:00 comes after Budget sync, which starts at 08:00 too.
#[test]
fn a_kept_note_comes_after_an_event_with_the_same_start() {
    let budget = timed(
        5,
        "UTC",
        "2025-10-08T08:00",
        "2025-10-08T08:45",
        "Budget sync",
    );
    let events = [&budget];
    let early = kept_at(3, "08:00", "Early");
    let kept = [&early];

    let rows = drawn(&with_notes(&events, None, &kept));

    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[1].contains("Budget sync"), "{rows:?}");
    assert_eq!(rows[2], "  ✎ 08:00       Early (not in Rail now)");
}

/// In Agenda, Saturday's note `a\tb` has its tab expanded as the details expand it.
#[tokio::test]
async fn agendas_day_note_row_expands_its_tab() {
    let notes = NotesReply {
        days: vec![day_note("2025-10-11", "a\tb")],
        events: Vec::new(),
        truncated: false,
    };
    let mut screen = Setup {
        notes,
        ..Setup::october()
    }
    .shown()
    .await;

    typed(&mut screen, "A").await;

    let shown = rows(&screen, 90, 24);
    assert!(row_of(&shown, "a       b").is_some(), "{shown:?}");
    assert_eq!(row_of(&shown, "a\\tb"), None, "{shown:?}");
}

/// Agenda from Wednesday: every cell of Vendor sync's kept row is muted.
#[tokio::test]
async fn agendas_kept_row_is_muted_throughout() {
    let mut screen = noted().shown().await;
    typed(&mut screen, "hhA").await;

    let shown = rows(&screen, 90, 24);
    let row = row_of(&shown, "Vendor sync (not in Rail now)");

    let Some(y) = row else {
        panic!("no kept row: {shown:?}");
    };
    let text = &shown[y];
    let from = text.chars().position(|c| c == '✎').unwrap_or_default();
    let to = from + width(text.trim()) - 1;
    let muted = Theme::default().muted.fg;
    let drawn = buffer(&screen, 90, 24);
    let line = u16::try_from(y).unwrap_or_default();
    let cells = (from..to).filter_map(|x| drawn.cell((u16::try_from(x).ok()?, line)));
    let fgs: Vec<Option<Color>> = cells.map(|cell| Some(cell.fg)).collect();
    assert!(
        !fgs.is_empty() && fgs.iter().all(|fg| *fg == muted),
        "{fgs:?}"
    );
}

/// A kept note whose event had no title reads `(no title)`, as the command line prints it.
#[test]
fn an_untitled_kept_note_reads_no_title() {
    let untitled = kept_at(3, "11:00", "");
    let kept = [&untitled];

    let rows = texts(&draw(&with_notes(&[], None, &kept), WIDE, ROWS, H24));

    assert_eq!(rows[1], "  ✎ 11:00       (no title) (not in Rail now)");
}

/// `Your note:` is in the text colour; only the states under it are muted.
#[tokio::test]
async fn the_note_blocks_header_is_in_the_text_colour() {
    let (mut screen, fake) = beside(noted()).await;
    fake.set_event(budget_sync());
    fake.set_note(Some(budget_body(BUDGET_NOTE)));
    typed(&mut screen, "hhJ").await;

    let shown = details(&inspector(&screen));
    let at = shown.iter().position(|row| row == "Your note (a edits):");

    let Some(at) = at else {
        panic!("no note block: {shown:?}");
    };
    let text = Theme::default().text.fg.unwrap_or(Color::Reset);
    assert_eq!(inspector_fg(&screen, 0, RULE + 1 + at), Some(text));
}

/// With a 12h clock, a note kept from a 09:00 event says `9:00a` in the details, with no space.
#[tokio::test]
async fn a_kept_notes_details_header_has_its_12h_time_without_padding() {
    let setup = Setup {
        clock: Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12),
        notes: kept_reply(vec![kept_at(3, "09:00", "Vendor sync")]),
        ..Setup::october()
    };
    let (mut screen, _) = beside(setup).await;

    typed(&mut screen, "hh").await;

    let shown = details(&inspector(&screen));
    let header = "Vendor sync, 9:00a (not in Rail now):";
    let first: Vec<&str> = shown.iter().take(3).map(String::as_str).collect();
    assert_eq!(first, ["a writes a note for this day.", "", header]);
}

/// The standup chosen on Friday: Lunch's note mark, off the chosen row, is accent.
#[tokio::test]
async fn the_note_mark_off_the_chosen_row_is_accent() {
    let (mut screen, _) = beside(noted()).await;
    typed(&mut screen, "J").await;

    let shown = inspector(&screen);
    let row = row_of(&shown, "Lunch");

    let Some(y) = row else {
        panic!("no Lunch row: {shown:?}");
    };
    let x = shown[y].chars().position(|c| c == '✎');
    let accent = Theme::default().accent.fg.unwrap_or(Color::Reset);
    let fg = x.and_then(|x| inspector_fg(&screen, x, y));
    assert_eq!(fg, Some(accent), "{}", shown[y]);
}

/// Saturday has only its note: beside the grid and in Day, its note row has the empty line under
/// it.
#[tokio::test]
async fn a_day_with_only_a_note_keeps_the_empty_line_under_its_row() {
    let (mut screen, _) = beside(noted()).await;
    typed(&mut screen, "l").await;
    let listed = inspector(&screen);
    typed(&mut screen, "d").await;
    let day = rows(&screen, 90, 24);

    let expected = [
        "SAT 11 OCT",
        "  ✎ note        Call the plumber.",
        "No events. n adds one.",
    ];
    assert_eq!(listed.get(..3), Some(&expected.map(String::from)[..]));
    let at = row_of(&day, "Call the plumber.");
    let under = at.and_then(|at| day.get(at + 1)).map(|row| row.trim());
    assert_eq!(under, Some("No events. n adds one."), "{day:?}");
}

/// A kept note's summary from the provider is escaped in the details, and nothing raw is drawn.
#[tokio::test]
async fn a_kept_notes_summary_is_escaped_in_the_details() {
    let notes = kept_reply(vec![kept_at(3, "11:00", "Off\u{202e}site\u{1b}")]);
    let mut screen = beside_with(notes).await;

    typed(&mut screen, "hh").await;

    let joined = details(&inspector(&screen)).join(" ");
    let header = "Off\\u{202e}site\\u{1b}, 11:00 (not in Rail now):";
    assert!(joined.contains(header), "{joined}");
    let drawn = rows(&screen, 150, 40);
    let raw = drawn.iter().any(|row| row.contains(['\u{202e}', '\u{1b}']));
    assert!(!raw, "a raw control or format character is drawn");
}

/// Wednesday with its own note, Vendor sync's kept note at 11:00 and Offsite's all-day one after
/// it in the reply: the chooser lists the kept notes as the day list does, all day first, and
/// each row reads its own note.
#[tokio::test]
async fn the_choosers_kept_rows_follow_the_list_and_each_reads_its_own_note() {
    let mut notes = october_notes();
    notes.events.push(kept_all_day(4, "Offsite"));
    let mut flow = flow_with(Setup {
        notes,
        ..Setup::october()
    })
    .await;
    flow.editor_writes("Book the train.", 0);
    pressed(&mut flow, "hhd").await;
    let listed = listed_kept(&flow.screen);

    flow.fake
        .set_note(Some(note_body("Book the train.", Some(4), Some("Offsite"))));
    pressed(&mut flow, "a").await;
    let offered = chooser_rows(&flow);
    pressed(&mut flow, "j\r").await;
    let offsite = note_targets(&flow.fake).last().cloned();
    flow.fake.set_note(Some(note_body(
        "Book the train.",
        Some(3),
        Some("Vendor sync"),
    )));
    pressed(&mut flow, "ajj\r").await;

    let kept = [
        "all day Offsite (not in Rail now)",
        "11:00 Vendor sync (not in Rail now)",
    ];
    assert_eq!(
        offered.get(1..3),
        Some(&kept.map(String::from)[..]),
        "{offered:?}"
    );
    assert_eq!(listed, kept);
    assert_eq!(offsite, Some(NoteTarget::Note { id: 4 }));
    let vendor = NoteTarget::Note { id: 3 };
    assert_eq!(note_targets(&flow.fake).last(), Some(&vendor));
}

/// With a 12h clock in Los Angeles, a note kept from a 16:00 UTC event says `9:00a` in the
/// chooser, with no space before it, as the day list says it.
#[tokio::test]
async fn the_choosers_kept_row_has_the_lists_12h_time_without_padding() {
    let zone = TimeZone::get("America/Los_Angeles").expect("zone");
    let mut flow = flow_with(Setup {
        clock: Clock::fixed_with(NOW, zone, TimeFormat::H12),
        notes: kept_reply(vec![kept_at(3, "16:00", "Vendor sync")]),
        ..Setup::october()
    })
    .await;
    pressed(&mut flow, "hhd").await;
    let listed = listed_kept(&flow.screen);

    pressed(&mut flow, "a").await;

    let offered = chooser_rows(&flow);
    assert_eq!(
        offered.get(1).map(String::as_str),
        Some("9:00a Vendor sync (not in Rail now)")
    );
    let time = |row: &str| row.split(' ').next().map(str::to_string);
    let listed_time = listed.first().and_then(|row| time(row));
    assert_eq!(listed_time.as_deref(), Some("9:00a"), "{listed:?}");
    assert_eq!(offered.get(1).and_then(|row| time(row)), listed_time);
}
