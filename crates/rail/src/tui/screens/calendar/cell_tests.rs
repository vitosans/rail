//! One day's cell: its day line as the mock-up draws it, `today` dropped in narrow cells, the
//! overflow line, the `not synced` line, the time threshold, escaped summaries, and the styles.

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::calendar::model::Response;
use rail_core::config::{Icons, TimeFormat};
use rail_core::ops::EventSummary;
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;

use super::cell::{Day, Look, Tone, cell_lines};
use super::dates::GridView;
use super::fixtures::{all_day, timed};
use super::glyphs::GridGlyphs;
use super::place::by_day;
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;
use crate::tui::theme::Theme;

const SLOT: Color = Color::Indexed(4);

fn day(date: Date) -> Day {
    Day {
        date,
        tone: Tone::Shown,
        cursor: false,
        month_name: false,
        synced: true,
    }
}

fn lines(day: &Day, events: &[EventSummary], width: u16, height: u16) -> Vec<Line<'static>> {
    lines_with(day, events, width, height, TimeFormat::H24)
}

fn lines_with(
    day: &Day,
    events: &[EventSummary],
    width: u16,
    height: u16,
    time: TimeFormat,
) -> Vec<Line<'static>> {
    let theme = Theme::default();
    let clock = Clock::fixed_with(NOW, TimeZone::UTC, time);
    let color_of = |_: &EventSummary| SLOT;
    let look = Look {
        theme: &theme,
        glyphs: GridGlyphs::of(Icons::Unicode),
        clock: &clock,
        color_of: &color_of,
        view: GridView::Month,
    };
    let placed = by_day(events, &TimeZone::UTC, day.date, 1);
    cell_lines(day, &placed[0], width, height, &look)
}

fn texts(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

#[test]
fn the_day_line_reads_as_the_mock_up_draws_it() {
    let first = Day {
        month_name: true,
        tone: Tone::Other,
        ..day(date(2025, 9, 29))
    };
    assert_eq!(texts(&lines(&first, &[], 12, 1)), [" 29 Sep     "]);
    assert_eq!(
        texts(&lines(&day(date(2025, 9, 30)), &[], 12, 1)),
        [" 30         "]
    );
    let october = Day {
        month_name: true,
        ..day(date(2025, 10, 1))
    };
    assert_eq!(texts(&lines(&october, &[], 12, 1)), ["  1 Oct     "]);
    let today = Day {
        tone: Tone::Today,
        cursor: true,
        ..day(date(2025, 10, 10))
    };
    assert_eq!(texts(&lines(&today, &[], 12, 1)), ["▸10 today   "]);
}

#[test]
fn a_cell_under_nine_columns_drops_the_word_today_and_keeps_bold() {
    let today = Day {
        tone: Tone::Today,
        ..day(date(2025, 10, 10))
    };
    let drawn = lines(&today, &[], 8, 1);
    assert_eq!(texts(&drawn), [" 10     "]);
    let style = drawn[0].spans[0].style;
    assert!(style.add_modifier.contains(Modifier::BOLD), "{style:?}");
}

/// `today` follows a 1st's month name only where the whole line fits, rather than being cut.
#[test]
fn today_on_a_first_shows_only_where_the_whole_day_line_fits() {
    let first = Day {
        tone: Tone::Today,
        cursor: true,
        month_name: true,
        ..day(date(2026, 12, 1))
    };
    let narrow = lines(&first, &[], 12, 1);
    assert_eq!(texts(&narrow), ["▸ 1 Dec     "]);
    let style = narrow[0].spans[0].style;
    assert!(style.add_modifier.contains(Modifier::BOLD), "{style:?}");
    assert_eq!(texts(&lines(&first, &[], 13, 1)), ["▸ 1 Dec today"]);
}

#[test]
fn an_overflowing_cell_ends_in_how_many_more() {
    let events: Vec<EventSummary> = (1..=4)
        .map(|id| all_day(id, "2025-10-10", "2025-10-11", &format!("Event {id}")))
        .collect();
    let drawn = texts(&lines(&day(date(2025, 10, 10)), &events, 12, 4));
    assert_eq!(drawn[1..], ["●Event 1    ", "●Event 2    ", "+2 more     "]);
    let fits = texts(&lines(&day(date(2025, 10, 10)), &events[..3], 12, 4));
    assert_eq!(fits[3], "●Event 3    ", "three fit in three lines");
}

#[test]
fn a_day_not_synced_says_so_on_its_second_line() {
    let not_synced = Day {
        synced: false,
        ..day(date(2025, 10, 10))
    };
    let events = [all_day(1, "2025-10-10", "2025-10-11", "Offsite")];
    let drawn = texts(&lines(&not_synced, &events, 12, 3));
    assert_eq!(drawn[1..], ["not synced  ", "●Offsite    "]);
    assert_eq!(lines(&not_synced, &events, 12, 1).len(), 1, "no room");
}

#[test]
fn a_time_shows_from_13_columns_in_24h_and_14_in_12h() {
    let standup = [timed(
        1,
        "UTC",
        "2025-10-10T09:00",
        "2025-10-10T09:15",
        "Standup",
    )];
    let on = day(date(2025, 10, 10));
    assert_eq!(texts(&lines(&on, &standup, 13, 2))[1], "●09:00 Stand…");
    assert_eq!(texts(&lines(&on, &standup, 12, 2))[1], "●Standup    ");
    let h12 = lines_with(&on, &standup, 14, 2, TimeFormat::H12);
    assert_eq!(texts(&h12)[1], "● 9:00a Stand…");
    let h12 = lines_with(&on, &standup, 13, 2, TimeFormat::H12);
    assert_eq!(texts(&h12)[1], "●Standup     ");
}

#[test]
fn summaries_are_escaped_and_declined_ones_muted() {
    let mut event = all_day(1, "2025-10-10", "2025-10-11", "a\u{1b}b");
    event.my_response = Response::Declined;
    let drawn = lines(&day(date(2025, 10, 10)), &[event], 12, 2);
    assert_eq!(drawn[1].to_string(), "✗a\\u{1b}b   ");
    let theme = Theme::default();
    assert_eq!(drawn[1].spans[0].style.fg, Some(SLOT), "the slot's colour");
    assert_eq!(drawn[1].spans[1].style, theme.muted);
    let other = Day {
        tone: Tone::Other,
        ..day(date(2025, 11, 1))
    };
    assert_eq!(lines(&other, &[], 12, 1)[0].spans[0].style, theme.muted);
}
