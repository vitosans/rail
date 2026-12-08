//! The grid in the calendar's frame: Month in both glyph sets, a month of six weeks and one of
//! four, 12-hour times, days not synced, the read states, the header's title and the hint bar,
//! the rules joined to the pane's box, each slot's colour, and sizes too small for the grid.

use std::sync::Arc;

use crossterm::event::KeyCode;
use jiff::tz::{Offset, TimeZone};
use rail_core::config::{Icons, TimeFormat};
use ratatui::style::Color;

use super::CalendarScreen;
use super::fixtures::{
    Answers, BLUE, Setup, WIDE, all_day, buffer, calendar, press, rows, statuses, timed,
};
use super::notes_tests::noted;
use crate::tui::clock::Clock;
use crate::tui::data::{DaemonEvent, FakeCalendar};
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, calendar_ctx, settle, snapshot, work_and_home};
use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

/// The Month grid's cases: both glyph sets, a month of six weeks and one of four, 12-hour
/// times, and days not synced.
fn month_cases() -> [(&'static str, Setup); 6] {
    let ascii = Setup {
        icons: Icons::Ascii,
        ..Setup::october()
    };
    let twelve = Setup {
        clock: Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12),
        ..Setup::october()
    };
    let march = vec![
        timed(1, "UTC", "2026-03-10T09:00", "2026-03-10T10:00", "Dentist"),
        all_day(2, "2026-03-30", "2026-04-02", "Trip"),
    ];
    let february = vec![timed(
        1,
        "UTC",
        "2027-02-10T09:00",
        "2027-02-10T10:00",
        "Review",
    )];
    let not_synced = Setup {
        calendars: vec![calendar(
            1,
            "work",
            Some(BLUE),
            ("2025-10-06", "2025-10-20"),
        )],
        ..Setup::october()
    };
    [
        ("month_unicode", Setup::october()),
        ("month_ascii", ascii),
        ("month_six_weeks", Setup::on("2026-03-10", march)),
        ("month_four_weeks", Setup::on("2027-02-10", february)),
        ("month_12h", twelve),
        ("month_not_synced", not_synced),
    ]
}

#[tokio::test]
async fn the_month_grid_in_each_case_at_90_by_24() {
    for (name, setup) in month_cases() {
        let screen = setup.shown().await;
        insta::assert_snapshot!(
            format!("calendar_{name}_90x24"),
            snapshot(90, 24, |frame| screen.view(frame, &Theme::default()))
        );
    }
}

/// The same cases boxed, with the inspector beside the grid listing the cursor's day.
#[tokio::test]
async fn the_month_grid_in_each_case_at_150_by_40() {
    for (name, setup) in month_cases() {
        let screen = setup.shown().await;
        insta::assert_snapshot!(
            format!("calendar_{name}_150x40"),
            snapshot(150, 40, |frame| screen.view(frame, &Theme::default()))
        );
    }
}

#[tokio::test]
async fn the_header_names_the_month_or_week_and_the_bar_gives_the_grid_keys() {
    let mut screen = Setup::october().shown().await;
    let month = rows(&screen, 90, 24);
    assert_eq!(
        month[0].trim_end().split("  ").next(),
        Some("▍Calendar · October 2025")
    );
    assert!(
        month[23]
            .starts_with("C mail  Enter open  n new  a note  w week  t today  g d go to  ? help"),
        "{}",
        month[23]
    );
    press(&mut screen, KeyCode::Char('w')).await;
    let week = rows(&screen, 90, 24);
    assert!(
        week[0].contains("Calendar · 6 Oct to 12 Oct 2025"),
        "{}",
        week[0]
    );
    assert!(
        week[23]
            .starts_with("C mail  Enter open  n new  a note  m month  t today  g d go to  ? help"),
        "{}",
        week[23]
    );
}

#[tokio::test]
async fn a_read_still_out_says_reading_and_no_day_says_not_synced() {
    let fake = Arc::new(FakeCalendar::default());
    fake.hold_reads();
    let mut screen = CalendarScreen::new(calendar_ctx(fake), work_and_home());
    screen.daemon(&DaemonEvent::Connected(statuses()));
    let effects = screen.start();
    settle(&mut screen, effects).await;
    let shown = rows(&screen, 90, 24).join("\n");
    assert!(
        shown.contains("Calendar · October 2025 · reading…"),
        "{shown}"
    );
    assert!(
        !shown.contains("not synced"),
        "the windows are not read yet: {shown}"
    );
}

/// At 150×40 the grid is boxed beside the inspector's 44 columns: its vertical rules meet the
/// box's top and bottom lines, and its week rules the sides; the inspector lists the cursor's
/// day in its own box.
#[tokio::test]
async fn the_rules_join_the_box_and_the_inspector_fills_its_columns() {
    let screen = Setup::october().shown().await;
    let rows = rows(&screen, 150, 40);
    let cell = |row: usize, col: usize| rows[row].chars().nth(col).expect("on screen");
    for col in [15, 30, 45, 60, 75, 90] {
        assert_eq!(cell(3, col), '┬', "top, column {col}");
        assert_eq!(cell(36, col), '┴', "bottom, column {col}");
    }
    let joined: Vec<usize> = (4..36).filter(|&row| cell(row, 0) == '├').collect();
    assert_eq!(joined, [11, 18, 24, 30], "a weekday row, 6+6+5+5+5 rows");
    for row in joined {
        assert_eq!(cell(row, 105), '┤', "row {row}");
    }
    let inspector = |row: usize| {
        let text: String = rows[row].chars().skip(106).collect();
        text.trim_end().to_string()
    };
    assert_eq!(inspector(3), format!("┌{}┐", "─".repeat(42)));
    assert_eq!(
        inspector(4),
        format!("│FRI 10 OCT, TODAY{}│", " ".repeat(25))
    );
    assert_eq!(inspector(36), format!("└{}┘", "─".repeat(42)));
}

#[tokio::test]
async fn cells_that_hold_a_time_show_it_in_either_format() {
    let h24 = Setup::october().shown().await;
    let shown = rows(&h24, 150, 40).join("\n");
    assert!(shown.contains("●08:00 Design…"), "{shown}");
    let h12 = Setup {
        clock: Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12),
        ..Setup::october()
    }
    .shown()
    .await;
    let shown = rows(&h12, 150, 40).join("\n");
    assert!(shown.contains("● 8:00a Desig…"), "{shown}");
}

/// The slot takes the calendar's `#rrggbb` with 24-bit colour; otherwise, or when the colour is
/// missing or malformed, the account's; an event whose calendar was not listed, the muted one.
#[tokio::test]
async fn each_slot_takes_its_calendars_colour_or_its_accounts() {
    // At 90×24 the first event line is row 3; Wednesday 1 October starts at column 26 and
    // Friday 3 October at column 52.
    let (offsite, unlisted) = ((26, 3), (52, 3));
    let mut stray = all_day(2, "2025-10-03", "2025-10-04", "Stray");
    stray.calendar_id = 9;
    let with = |depth, color: Option<&str>| Setup {
        depth,
        events: vec![
            all_day(1, "2025-10-01", "2025-10-03", "Offsite"),
            stray.clone(),
        ],
        calendars: vec![calendar(1, "work", color, WIDE)],
        ..Setup::october()
    };
    let cases = [
        (
            with(ColorDepth::TrueColor, Some(BLUE)),
            Color::Rgb(0x42, 0x85, 0xf4),
        ),
        (with(ColorDepth::Ansi, Some(BLUE)), Color::Cyan),
        (with(ColorDepth::TrueColor, Some("#4285")), Color::Cyan),
        (with(ColorDepth::TrueColor, None), Color::Cyan),
    ];
    let muted = Theme::default().muted.fg.unwrap_or(Color::Reset);
    for (setup, expected) in cases {
        let screen = setup.shown().await;
        let drawn = buffer(&screen, 90, 24);
        assert_eq!(drawn[offsite].symbol(), "●");
        assert_eq!(drawn[offsite].fg, expected);
        assert_eq!(drawn[unlisted].symbol(), "●");
        assert_eq!(drawn[unlisted].fg, muted);
    }
}

/// A clock whose zone, two hours east of UTC, has no IANA name for `calendar.events`.
fn nameless_zone() -> Clock {
    let offset = Offset::from_hours(2).expect("a valid offset");
    Clock::fixed(NOW, TimeZone::fixed(offset))
}

/// The grid's read states, none alike: a read still out, a month with no events, a failed
/// read, an answer cut short, and a zone with no IANA name, which reads nothing.
fn read_states() -> [(&'static str, Setup); 5] {
    let with = |answers| Setup {
        answers,
        ..Setup::october()
    };
    [
        ("reading", with(Answers::Held)),
        (
            "empty",
            Setup {
                events: Vec::new(),
                ..Setup::october()
            },
        ),
        ("read_failed", with(Answers::Failed("the store is busy"))),
        ("truncated", with(Answers::Truncated)),
        (
            "no_zone_name",
            Setup {
                clock: nameless_zone(),
                ..Setup::october()
            },
        ),
    ]
}

#[tokio::test]
async fn the_month_in_each_read_state_at_90_by_24() {
    for (name, setup) in read_states() {
        let screen = setup.shown().await;
        insta::assert_snapshot!(
            format!("calendar_month_{name}_90x24"),
            snapshot(90, 24, |frame| screen.view(frame, &Theme::default()))
        );
    }
}

/// The same states boxed, with the inspector beside the grid where the grid is drawn.
#[tokio::test]
async fn the_month_in_each_read_state_at_150_by_40() {
    for (name, setup) in read_states() {
        let screen = setup.shown().await;
        insta::assert_snapshot!(
            format!("calendar_month_{name}_150x40"),
            snapshot(150, 40, |frame| screen.view(frame, &Theme::default()))
        );
    }
}

/// With no zone name nothing is read, so in place of a grid the body says how to start Rail,
/// in the error style; the header names no month and the bar offers no grid keys.
#[tokio::test]
async fn a_zone_without_an_iana_name_says_how_to_start_rail_in_place_of_the_grid() {
    let screen = Setup {
        clock: nameless_zone(),
        ..Setup::october()
    }
    .shown()
    .await;
    let shown = rows(&screen, 90, 24);
    assert_eq!(shown[0].trim_end().split("  ").next(), Some("▍Calendar"));
    assert_eq!(
        shown[1].trim_end(),
        "Rail can't tell your time zone's name."
    );
    assert_eq!(
        shown[2].trim_end(),
        "Start it with `TZ` set, for example `TZ=Europe/Berlin`."
    );
    let error = Theme::default().error.fg.unwrap_or(Color::Reset);
    assert_eq!(buffer(&screen, 90, 24)[(0, 1)].fg, error);
    assert!(shown[23].starts_with("C mail  ? help"), "{}", shown[23]);
}

#[tokio::test]
async fn both_views_draw_at_sizes_too_small_for_the_grid() {
    let mut screen = noted().shown().await;
    for view in ['m', 'w'] {
        press(&mut screen, KeyCode::Char(view)).await;
        for (width, height) in [(0, 24), (1, 24), (90, 3), (3, 2), (20, 5), (0, 0)] {
            rows(&screen, width, height);
        }
    }
}
