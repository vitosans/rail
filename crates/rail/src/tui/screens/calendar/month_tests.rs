//! The Month grid's lines: October 2025 at 90×24, and a short, narrow grid dropping the weekday
//! row and every rule.

use jiff::civil::date;
use jiff::tz::TimeZone;
use rail_core::config::{Icons, TimeFormat};
use rail_core::ops::EventSummary;
use ratatui::style::Color;
use ratatui::symbols::line;

use super::cell::Look;
use super::dates::{GridView, WEEK_DAYS};
use super::fixtures::october;
use super::glyphs::GridGlyphs;
use super::month::{GridDays, month_grid};
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;
use crate::tui::text::pad;
use crate::tui::theme::Theme;

/// The Month grid's cell width at 90 columns.
const CELL: usize = 12;

fn draw(events: &[EventSummary], width: u16, height: u16) -> Vec<String> {
    let theme = Theme::default();
    let clock = Clock::fixed_with(NOW, TimeZone::UTC, TimeFormat::H24);
    let color_of = |_: &EventSummary| Color::Indexed(4);
    let look = Look {
        theme: &theme,
        glyphs: GridGlyphs::of(Icons::Unicode),
        clock: &clock,
        color_of: &color_of,
        view: GridView::Month,
    };
    let month = GridDays {
        cursor: date(2025, 10, 10),
        today: date(2025, 10, 10),
        events,
        zone: &TimeZone::UTC,
        synced: &|_| true,
        rules: line::NORMAL,
        chosen: None,
        marked: &|_| false,
    };
    let drawn = month_grid(&month, width, height, &look);
    drawn.lines.iter().map(ToString::to_string).collect()
}

fn row(cells: [&str; WEEK_DAYS]) -> String {
    cells.map(|cell| pad(cell, CELL)).join("│")
}

#[test]
fn october_reads_line_by_line_at_90_by_24() {
    let drawn = draw(&october(), 90, 22);
    let rule = vec!["─".repeat(CELL); WEEK_DAYS].join("┼");
    let blank = row([""; WEEK_DAYS]);
    let expected = [
        row([" MON", " TUE", " WED", " THU", " FRI", " SAT", " SUN"]),
        row([" 29 Sep", " 30", "  1 Oct", "  2", "  3", "  4", "  5"]),
        row(["", "", "●Offsite", "●Offsite", "", "", ""]),
        row(["", "", "", "●Standup", "", "", ""]),
        blank.clone(),
        rule,
        row(["  6", "  7", "  8", "  9", "▸10 today", " 11", " 12"]),
        row([
            "●Design rev…",
            "◐Book club",
            "?Budget sync",
            "✗Vendor call",
            "●Standup",
            "",
            "",
        ]),
        row([
            "●Standup",
            "●Standup",
            "●Standup",
            "●Standup",
            "●Lunch",
            "",
            "",
        ]),
        row(["", "", "", "", "+2 more", "", ""]),
    ];
    assert_eq!(drawn[..expected.len()], expected);
    assert_eq!(
        drawn.len(),
        22,
        "a weekday row, 4+4+3+3+3 rows and four rules"
    );
    assert!(drawn.iter().all(|line| line.chars().count() == 90));
}

#[test]
fn a_short_narrow_grid_drops_the_weekday_row_and_every_rule() {
    let drawn = draw(&october(), 14, 5);
    assert_eq!(drawn.len(), 5, "one row a week: {drawn:?}");
    assert!(
        drawn.iter().all(|line| !line.contains(['│', '─', '┼'])),
        "{drawn:?}"
    );
    assert!(!drawn[0].contains("MON"), "no weekday row: {drawn:?}");
}
