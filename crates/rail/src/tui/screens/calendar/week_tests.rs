//! The Week grid in the calendar's frame: both glyph sets and 12-hour time, the title row naming
//! each day with the Month day line's marks, a timed event on two lines where its column cannot
//! hold the time and on one where it can, and a full column ending in `+N more`.

use crossterm::event::KeyCode;
use jiff::tz::TimeZone;
use rail_core::config::{Icons, TimeFormat};
use ratatui::style::{Color, Modifier};

use super::CalendarScreen;
use super::fixtures::{Setup, all_day, buffer, october, press, rows, timed};
use crate::tui::clock::Clock;
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, snapshot};
use crate::tui::theme::Theme;

/// The first grid row at 90×24 (unboxed) and at 150×40 (boxed under a boxed header).
const TITLE_90: usize = 1;
const TITLE_150: u16 = 4;
/// Friday's first column at 150×40: the box's side, then four days of 14 and their rules.
const FRIDAY_150: u16 = 61;

/// The screen from `setup`, switched to the Week view, and the week's read answered.
async fn week(setup: Setup) -> CalendarScreen {
    let mut screen = setup.shown().await;
    press(&mut screen, KeyCode::Char('w')).await;
    screen
}

/// Day `day`'s column (Monday 0) in a drawn row, without its trailing spaces. At 150×40 the
/// box's side comes first, so Monday is `day` 1 there.
fn column(row: &str, day: usize) -> String {
    let text = row.split('│').nth(day).unwrap_or_default();
    text.trim_end().to_string()
}

/// Day `day`'s column in rows `from..to`.
fn column_rows(drawn: &[String], day: usize, from: usize, to: usize) -> Vec<String> {
    drawn[from..to].iter().map(|row| column(row, day)).collect()
}

/// The Week grid's cases: both glyph sets and 12-hour times.
fn week_cases() -> [(&'static str, Setup); 3] {
    let ascii = Setup {
        icons: Icons::Ascii,
        ..Setup::october()
    };
    let twelve = Setup {
        clock: Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H12),
        ..Setup::october()
    };
    [
        ("week_unicode", Setup::october()),
        ("week_ascii", ascii),
        ("week_12h", twelve),
    ]
}

#[tokio::test]
async fn the_week_grid_in_each_case_at_90_by_24() {
    for (name, setup) in week_cases() {
        let screen = week(setup).await;
        insta::assert_snapshot!(
            format!("calendar_{name}_90x24"),
            snapshot(90, 24, |frame| screen.view(frame, &Theme::default()))
        );
    }
}

/// The same cases boxed, with the inspector beside the grid listing the cursor's day.
#[tokio::test]
async fn the_week_grid_in_each_case_at_150_by_40() {
    for (name, setup) in week_cases() {
        let screen = week(setup).await;
        insta::assert_snapshot!(
            format!("calendar_{name}_150x40"),
            snapshot(150, 40, |frame| screen.view(frame, &Theme::default()))
        );
    }
}

#[tokio::test]
async fn the_title_row_names_each_day_with_the_month_day_lines_marks() {
    let screen = week(Setup::october()).await;
    let narrow = rows(&screen, 90, 24);
    let titles: Vec<String> = (0..7).map(|day| column(&narrow[TITLE_90], day)).collect();
    assert_eq!(
        titles,
        [
            " MON 6",
            " TUE 7",
            " WED 8",
            " THU 9",
            "▸FRI 10",
            " SAT 11",
            " SUN 12"
        ],
        "`▸FRI 10 today` is 13 columns, more than a 12-column day holds"
    );
    let wide = rows(&screen, 150, 40);
    assert_eq!(column(&wide[usize::from(TITLE_150)], 5), "▸FRI 10 today");
    let theme = Theme::default();
    let drawn = buffer(&screen, 150, 40);
    let friday = &drawn[(FRIDAY_150, TITLE_150)];
    let cursor_today = theme
        .accent
        .add_modifier(Modifier::BOLD)
        .patch(theme.selected);
    assert!(friday.modifier.contains(Modifier::BOLD), "{friday:?}");
    assert_eq!(friday.bg, cursor_today.bg.unwrap_or(Color::Reset));
    assert_eq!(friday.fg, cursor_today.fg.unwrap_or(Color::Reset));
    let monday = &drawn[(1, TITLE_150)];
    assert_eq!(monday.fg, theme.text.fg.unwrap_or(Color::Reset));
}

#[tokio::test]
async fn a_timed_event_takes_two_lines_where_its_column_cannot_hold_the_time() {
    let mut events = october();
    events.push(all_day(30, "2025-10-08", "2025-10-09", "Holiday"));
    let screen = week(Setup {
        events,
        ..Setup::october()
    })
    .await;
    let narrow = rows(&screen, 90, 24);
    assert_eq!(
        column_rows(&narrow, 0, 2, 7),
        ["●08:00", " Design rev…", "●09:00", " Standup", ""]
    );
    assert_eq!(
        column_rows(&narrow, 2, 2, 7),
        ["●Holiday", "?08:00", " Budget sync", "●09:00", " Standup"],
        "an all-day event keeps one line"
    );
    let wide = rows(&screen, 150, 40);
    assert_eq!(
        column_rows(&wide, 1, 5, 8),
        ["●08:00 Design…", "●09:00 Standup", ""]
    );
}

#[tokio::test]
async fn a_full_column_ends_in_how_many_more_without_splitting_an_event() {
    let mut events = vec![all_day(1, "2025-10-06", "2025-10-07", "Holiday")];
    events.extend((0..11_i64).map(|i| {
        let hour = 8 + i;
        let (start, end) = (
            format!("2025-10-06T{hour:02}:00"),
            format!("2025-10-06T{hour:02}:30"),
        );
        timed(10 + i, "UTC", &start, &end, &format!("Talk {}", i + 1))
    }));
    let screen = week(Setup {
        events,
        ..Setup::october()
    })
    .await;
    let monday = column_rows(&rows(&screen, 90, 24), 0, 2, 23);
    assert_eq!(monday[0], "●Holiday");
    assert_eq!(
        monday[17..],
        ["●16:00", " Talk 9", "+2 more", ""],
        "21 lines: the holiday, nine talks of two lines, and the count; the tenth talk would \
         leave no line for it: {monday:?}"
    );
}
