//! Agenda with notes: a day with only notes gets a heading over its rows; with nothing chosen the
//! cursor's day has a heading holding the cursor in `selected`, even a day with nothing on it, and
//! the list scrolls to keep that heading in view; `l` onto a day with only notes chooses nothing;
//! the empty words show only while the window has no notes either; and the snapshots.

use crossterm::event::KeyCode;
use jiff::civil::{Date, date};
use rail_core::config::Icons;
use rail_core::ops::{EventSummary, NoteWhen, NotesReply};
use ratatui::style::{Color, Modifier};

use super::CalendarScreen;
use super::fixtures::{
    Setup, at, buffer, day_note, event_note, note_body, october, press, rows, timed,
};
use super::inspector_fixtures::{SIZES, Shot};
use super::notes_tests::{Prepare, noted};
use crate::tui::data::FakeCalendar;
use crate::tui::theme::Theme;

const FRIDAY: Date = date(2025, 10, 10);
const SATURDAY: Date = date(2025, 10, 11);
const SUNDAY_26: Date = date(2025, 10, 26);
/// Friday's standup in October's events.
const FRIDAY_STANDUP: i64 = 20;
/// The body's rows at 24 rows: the terminal's less the header and the hint bar.
const BODY_ROWS: usize = 22;

async fn typed(screen: &mut CalendarScreen, text: &str) {
    for key in text.chars() {
        press(screen, KeyCode::Char(key)).await;
    }
}

/// The body's rows at 90 × 24, trimmed.
fn body(screen: &CalendarScreen) -> Vec<String> {
    let rows = rows(screen, 90, 24);
    let body = rows.iter().skip(1).take(BODY_ROWS);
    body.map(|row| row.trim_end().to_string()).collect()
}

/// The body's rows at 90 × 24, trimmed, the blank rows under the list left out.
fn agenda(screen: &CalendarScreen) -> Vec<String> {
    body(screen)
        .into_iter()
        .filter(|row| !row.is_empty())
        .collect()
}

/// The cursor's day and the chosen event.
fn chosen(screen: &CalendarScreen) -> (Option<Date>, Option<i64>) {
    (screen.nav.cursor, screen.choice.id)
}

/// The notes of an empty October holding only `reply`'s, in Agenda from Friday 10.
async fn empty_with(reply: NotesReply) -> CalendarScreen {
    let mut screen = Setup {
        notes: reply,
        ..Setup::on("2025-10-10", Vec::new())
    }
    .shown()
    .await;
    typed(&mut screen, "A").await;
    screen
}

/// A standup at 09:00 on `day` of October.
fn standup(id: i64, day: u8) -> EventSummary {
    let start = format!("2025-10-{day:02}T09:00");
    let end = format!("2025-10-{day:02}T09:15");
    timed(id, "UTC", &start, &end, "Standup")
}

/// From Wednesday 8 with nothing chosen: Saturday 11, with only its note, has a heading over
/// the note's row, in date order.
#[tokio::test]
async fn a_day_with_only_notes_gets_a_heading_over_its_rows() {
    let mut screen = noted().shown().await;

    typed(&mut screen, "hhA").await;

    let expected = [
        "▸WED 8 OCT",
        "  ✎ note        Bring the budget sheet. …",
        " ?✎ 08:00-08:45 Budget sync",
        " ●  09:00-09:15 Standup",
        "  ✎ 11:00       Vendor sync (not in Rail now)",
        " THU 9 OCT",
        " ✗  08:00-08:45 Vendor call",
        " ●  09:00-09:15 Standup",
        " FRI 10 OCT, TODAY",
        " ●  09:00-09:15 Standup",
        " ●✎ 12:00-13:00 Lunch",
        " ●  14:00-15:00 Retro",
        " ●  16:00-17:00 Drinks",
        " SAT 11 OCT",
        "  ✎ note        Call the plumber.",
    ];
    assert_eq!(agenda(&screen), expected);
}

/// The cursor heading is `▸` (ASCII `>`) and the whole line `selected`; Thursday's heading stays
/// muted and bold after its blank column; once an event is chosen no heading holds the cursor.
#[tokio::test]
async fn with_nothing_chosen_the_cursor_heading_holds_the_cursor_in_selected() {
    let theme = Theme::default();
    let selected = (
        theme.selected.fg.unwrap_or(Color::Reset),
        theme.selected.bg.unwrap_or(Color::Reset),
    );
    let muted = theme.muted.fg.unwrap_or(Color::Reset);
    let mut screen = noted().shown().await;
    let ascii = Setup {
        icons: Icons::Ascii,
        ..noted()
    };
    let mut plain = ascii.shown().await;

    typed(&mut screen, "hhA").await;
    typed(&mut plain, "hhA").await;

    let drawn = buffer(&screen, 90, 24);
    let line: Vec<(Color, Color)> = (0..90)
        .map(|x| (drawn[(x, 1)].fg, drawn[(x, 1)].bg))
        .collect();
    assert_eq!(line, vec![selected; 90]);
    assert_eq!((drawn[(0, 1)].symbol(), drawn[(1, 1)].symbol()), ("▸", "W"));
    assert_eq!(buffer(&plain, 90, 24)[(0, 1)].symbol(), ">");
    let thursday = &drawn[(1, 6)];
    assert_eq!((drawn[(0, 6)].symbol(), thursday.symbol()), (" ", "T"));
    assert_eq!(thursday.fg, muted);
    assert!(thursday.modifier.contains(Modifier::BOLD));
    typed(&mut screen, "j").await;
    let headings = agenda(&screen);
    assert_eq!(headings.first().map(String::as_str), Some(" WED 8 OCT"));
}

/// `l` from Friday's standup goes to Saturday, which has only a note: nothing is chosen and the
/// cursor is there, its heading the cursor heading. Saturday is the last day listed, so `l` then
/// stays, and `h` goes back to Friday's first event.
#[tokio::test]
async fn l_onto_a_day_with_only_notes_chooses_nothing_and_takes_the_cursor_there() {
    let mut screen = noted().shown().await;
    typed(&mut screen, "hhAll").await;
    assert_eq!(chosen(&screen), (Some(FRIDAY), Some(FRIDAY_STANDUP)));

    typed(&mut screen, "l").await;

    assert_eq!(chosen(&screen), (Some(SATURDAY), None));
    assert!(agenda(&screen).contains(&"▸SAT 11 OCT".to_string()));
    typed(&mut screen, "l").await;
    assert_eq!(chosen(&screen), (Some(SATURDAY), None), "l stops");
    typed(&mut screen, "h").await;
    assert_eq!(chosen(&screen), (Some(FRIDAY), Some(FRIDAY_STANDUP)));
}

/// Today is Sunday 5 October, a day with nothing on it: `t` from Monday's window starts the
/// window on today, whose cursor heading comes before Monday's.
#[tokio::test]
async fn t_onto_an_empty_today_gives_it_the_cursor_heading() {
    let mut screen = Setup::on("2025-10-05", october()).shown().await;
    typed(&mut screen, "lA").await;

    typed(&mut screen, "t").await;

    let shown = agenda(&screen);
    let first = ["▸SUN 5 OCT, TODAY".to_string(), " MON 6 OCT".to_string()];
    assert_eq!(shown.get(..2), Some(&first[..]), "{shown:#?}");
}

/// A window with no events but a day note, or a kept note, lists that day under the cursor
/// heading and does not say it has no events.
#[tokio::test]
async fn the_empty_words_show_only_while_the_window_has_no_notes_either() {
    let day = NotesReply {
        days: vec![day_note("2025-10-13", "Call the plumber.")],
        events: Vec::new(),
        truncated: false,
    };
    let when = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-14T11:00"),
    };
    let kept = NotesReply {
        days: Vec::new(),
        events: vec![event_note(3, None, "Vendor sync", when, "Bring it.")],
        truncated: false,
    };
    let cases = [
        (day, [" MON 13 OCT", "  ✎ note        Call the plumber."]),
        (
            kept,
            [
                " TUE 14 OCT",
                "  ✎ 11:00       Vendor sync (not in Rail now)",
            ],
        ),
    ];
    for (reply, rows) in cases {
        let screen = empty_with(reply).await;

        let mut expected = vec!["▸FRI 10 OCT, TODAY"];
        expected.extend(rows);
        assert_eq!(agenda(&screen), expected);
    }
}

/// A standup each day from 13 to 24 October makes 35 lines from Wednesday 8, and a note on
/// Sunday 26 puts its heading on line 36: `End` chooses Friday 24's standup, `l` then goes to
/// Sunday with nothing chosen, and its heading is drawn.
#[tokio::test]
async fn with_nothing_chosen_the_list_scrolls_to_keep_the_cursor_heading_in_view() {
    let mut events = october();
    events.extend((13..=24).map(|day| standup(i64::from(day) + 40, day)));
    let notes = NotesReply {
        days: vec![day_note("2025-10-26", "Pack for the trip.")],
        events: Vec::new(),
        truncated: false,
    };
    let mut screen = Setup {
        events,
        notes,
        ..Setup::october()
    }
    .shown()
    .await;
    typed(&mut screen, "hhA").await;
    press(&mut screen, KeyCode::End).await;

    typed(&mut screen, "l").await;

    assert_eq!(chosen(&screen), (Some(SUNDAY_26), None));
    let shown = body(&screen);
    assert!(shown.contains(&"▸SUN 26 OCT".to_string()), "{shown:#?}");
}

/// Saturday's own note, as `calendar.note` gives it.
fn saturday_noted(fake: &FakeCalendar) {
    fake.set_note(Some(note_body("Call the plumber.", None, None)));
}

/// Agenda from Wednesday 8 with the cursor on Saturday 11, a day with only a note, in both glyph
/// sets; and on Sunday 5, today and a day with nothing on it, before Monday's events.
#[tokio::test]
async fn agenda_with_notes_and_the_cursor_on_an_empty_day_at_both_sizes() {
    let saturday: Vec<KeyCode> = "hhAlll".chars().map(KeyCode::Char).collect();
    let today = [KeyCode::Char('A')];
    for (width, height) in SIZES {
        let ascii = Setup {
            icons: Icons::Ascii,
            ..noted()
        };
        let shots: [(&str, Setup, Prepare, &[KeyCode]); 3] = [
            ("notes_unicode", noted(), saturday_noted, &saturday),
            ("notes_ascii", ascii, saturday_noted, &saturday),
            (
                "empty_cursor",
                Setup::on("2025-10-05", october()),
                |_| {},
                &today,
            ),
        ];
        for (name, setup, prepare, keys) in shots {
            let shot = Shot {
                prepare,
                ..Shot::new(setup, keys)
            };
            insta::assert_snapshot!(
                format!("calendar_agenda_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
    }
}
