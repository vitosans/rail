//! Day: the cursor's day as a list, the all-day group first, then the timed events with the free
//! time between them as `free` rows, by time, a free row before an event that starts with it;
//! each state of the range's read; no free rows on a day not synced, cut short or shown from a
//! kept copy, nor where the times do not fit; and the free rows in muted. Then the note rows among
//! the events and the free rows, `j` and `k` passing over them, and a note's first line with its
//! tabs expanded and its controls escaped.

use crossterm::event::KeyCode;
use rail_core::calendar::model::Response;
use rail_core::ops::{NoteWhen, NotesReply};
use ratatui::style::Color;

use super::CalendarScreen;
use super::fixtures::{
    Answers, BLUE, Setup, at, buffer, calendar, day_note, event_note, press, rows, statuses, timed,
};
use super::notes_tests::noted;
use crate::tui::data::DaemonEvent;
use crate::tui::test_util::settle;
use crate::tui::theme::Theme;

/// The body's rows at 24 rows: the terminal's less the header and the hint bar.
const BODY_ROWS: usize = 22;
/// Friday 10 October, the test clock's day, with nothing chosen.
const FRIDAY: [&str; 9] = [
    "    07:00-09:00 free",
    " ●  09:00-09:15 Standup",
    "    09:15-12:00 free",
    " ●  12:00-13:00 Lunch",
    "    13:00-14:00 free",
    " ●  14:00-15:00 Retro",
    "    15:00-16:00 free",
    " ●  16:00-17:00 Drinks",
    "    17:00-18:00 free",
];
/// Friday's events alone, as a day with no free rows lists them.
const FRIDAY_EVENTS: [&str; 4] = [
    " ●  09:00-09:15 Standup",
    " ●  12:00-13:00 Lunch",
    " ●  14:00-15:00 Retro",
    " ●  16:00-17:00 Drinks",
];

async fn keys(screen: &mut CalendarScreen, text: &str) {
    for key in text.chars() {
        press(screen, KeyCode::Char(key)).await;
    }
}

/// The body's rows at `width` × 24, trimmed, the blank rows under the list left out.
fn day(screen: &CalendarScreen, width: u16) -> Vec<String> {
    let rows = rows(screen, width, 24);
    let body = rows.iter().skip(1).take(BODY_ROWS);
    let trimmed = body.map(|row| row.trim_end().to_string());
    trimmed.filter(|row| !row.is_empty()).collect()
}

/// Work's calendar pass completes once more, and the shown range is read again.
async fn pass_completes(screen: &mut CalendarScreen) {
    let mut status = statuses().remove(0);
    if let Some(calendar) = status.calendar.as_mut() {
        calendar.passes_completed += 1;
    }
    let effects = screen.daemon(&DaemonEvent::Progress(Box::new(status)));
    settle(screen, effects).await;
}

#[tokio::test]
async fn friday_lists_its_events_with_the_free_time_between_them_by_time() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, "d").await;
    assert_eq!(day(&screen, 90), FRIDAY);
}

#[tokio::test]
async fn the_all_day_group_comes_before_the_timed_events() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, "khd").await;
    assert_eq!(
        day(&screen, 90),
        [
            " ●  all day     Offsite",
            "    07:00-09:00 free",
            " ●  09:00-09:15 Standup",
            "    09:15-18:00 free",
        ]
    );
}

#[tokio::test]
async fn a_declined_event_comes_after_the_free_row_that_holds_it() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, "hd").await;
    assert_eq!(
        day(&screen, 90),
        [
            "    07:00-09:00 free",
            " ✗  08:00-08:45 Vendor call",
            " ●  09:00-09:15 Standup",
            "    09:15-18:00 free",
        ]
    );
}

#[tokio::test]
async fn a_free_row_comes_before_an_event_that_starts_with_it() {
    let mut skipped = timed(1, "UTC", "2025-10-10T07:00", "2025-10-10T08:00", "Skipped");
    skipped.my_response = Response::Declined;
    let planning = timed(2, "UTC", "2025-10-10T10:00", "2025-10-10T11:00", "Planning");
    let mut screen = Setup::on("2025-10-10", vec![planning, skipped])
        .shown()
        .await;
    keys(&mut screen, "d").await;
    assert_eq!(
        day(&screen, 90),
        [
            "    07:00-10:00 free",
            " ✗  07:00-08:00 Skipped",
            " ●  10:00-11:00 Planning",
            "    11:00-18:00 free",
        ]
    );
}

#[tokio::test]
async fn each_state_of_the_days_read_says_so() {
    let held = Setup {
        answers: Answers::Held,
        ..Setup::october()
    };
    let failed = Setup {
        answers: Answers::Failed("the store is busy"),
        ..Setup::october()
    };
    for (setup, keyed, said) in [
        (held, "d", "Reading…"),
        (failed, "d", "Not read."),
        (Setup::october(), "ld", "No events. n adds one."),
    ] {
        let mut screen = setup.shown().await;
        keys(&mut screen, keyed).await;
        assert_eq!(day(&screen, 90), [said]);
    }
}

#[tokio::test]
async fn a_day_not_synced_says_so_over_its_events_and_has_no_free_rows() {
    let before_friday = ("2025-01-01", "2025-10-10");
    let mut screen = Setup {
        calendars: vec![calendar(1, "work", Some(BLUE), before_friday)],
        ..Setup::october()
    }
    .shown()
    .await;
    keys(&mut screen, "d").await;
    let mut expected = vec!["Rail has not synced this day."];
    expected.extend(FRIDAY_EVENTS);
    assert_eq!(day(&screen, 90), expected);
}

#[tokio::test]
async fn a_read_cut_short_has_no_free_rows() {
    let mut screen = Setup {
        answers: Answers::Truncated,
        ..Setup::october()
    }
    .shown()
    .await;
    keys(&mut screen, "d").await;
    assert_eq!(day(&screen, 90), FRIDAY_EVENTS);
}

#[tokio::test]
async fn the_copy_kept_after_a_failed_read_has_no_free_rows() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    keys(&mut screen, "d").await;
    assert_eq!(day(&screen, 90), FRIDAY);
    fake.fail_reads("the store is busy");
    pass_completes(&mut screen).await;
    assert_eq!(day(&screen, 90), FRIDAY_EVENTS);
}

/// The free rows go with the range: at 22 columns a range keeps the summary its 6 columns, at 21
/// it drops, and the free rows with it.
#[tokio::test]
async fn the_free_rows_go_where_the_times_do_not_fit() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, "d").await;
    assert_eq!(
        day(&screen, 22).first().map(String::as_str),
        Some("    07:00-09:00 free")
    );
    assert_eq!(
        day(&screen, 21),
        [" ●  Standup", " ●  Lunch", " ●  Retro", " ●  Drinks"]
    );
}

#[tokio::test]
async fn the_free_rows_are_muted() {
    let mut screen = Setup::october().shown().await;
    keys(&mut screen, "d").await;
    let theme = Theme::default();
    let (muted, text) = (
        theme.muted.fg.unwrap_or(Color::Reset),
        theme.text.fg.unwrap_or(Color::Reset),
    );
    let drawn = buffer(&screen, 90, 24);
    let (free, standup) = (&drawn[(16, 1)], &drawn[(16, 2)]);
    assert_eq!((free.symbol(), standup.symbol()), ("f", "S"));
    assert_eq!(free.fg, muted);
    assert_eq!(drawn[(4, 1)].fg, muted, "its times");
    assert_eq!(standup.fg, text, "an event's summary");
}

/// Wednesday's note comes first; a kept note follows the event that starts with it, and a free
/// row comes before the kept note that starts with it.
#[tokio::test]
async fn the_note_rows_take_their_places_among_the_events_and_the_free_rows() {
    let timed = |wall: &str| NoteWhen::Timed {
        starts_at: at("UTC", wall),
    };
    let notes = NotesReply {
        days: vec![day_note("2025-10-08", "Bring the budget sheet.")],
        events: vec![
            event_note(1, Some(5), "Budget sync", timed("2025-10-08T08:00"), "Q4."),
            event_note(2, None, "Old standup", timed("2025-10-08T09:00"), "Gone."),
            event_note(
                3,
                None,
                "Vendor sync",
                timed("2025-10-08T09:15"),
                "Contract.",
            ),
        ],
        truncated: false,
    };
    let mut screen = Setup {
        notes,
        ..Setup::october()
    }
    .shown()
    .await;

    keys(&mut screen, "hhd").await;

    let rows = [
        "  ✎ note        Bring the budget sheet.",
        "    07:00-08:00 free",
        " ?✎ 08:00-08:45 Budget sync",
        "    08:45-09:00 free",
        " ●  09:00-09:15 Standup",
        "  ✎ 09:00       Old standup (not in Rail now)",
        "    09:15-18:00 free",
        "  ✎ 09:15       Vendor sync (not in Rail now)",
    ];
    assert_eq!(day(&screen, 90), rows);
}

/// `j` and `k` choose Wednesday's events only, passing over its note and its kept note.
#[tokio::test]
async fn in_day_j_and_k_choose_events_and_pass_over_note_rows() {
    let mut screen = noted().shown().await;
    keys(&mut screen, "hhd").await;
    let mut chosen = Vec::new();

    for key in ["j", "j", "j", "k", "k"] {
        keys(&mut screen, key).await;
        chosen.push(screen.choice.id);
    }

    assert_eq!(chosen, [Some(5), Some(18), Some(18), Some(5), Some(5)]);
}

#[tokio::test]
async fn a_notes_first_line_has_its_tabs_expanded_and_its_controls_escaped() {
    let notes = NotesReply {
        days: vec![day_note("2025-10-10", "\tline two\u{1b}")],
        events: Vec::new(),
        truncated: false,
    };
    let mut screen = Setup {
        notes,
        ..Setup::october()
    }
    .shown()
    .await;

    keys(&mut screen, "d").await;

    let row = "  ✎ note                line two\\u{1b}";
    assert_eq!(day(&screen, 90).first().map(String::as_str), Some(row));
}
