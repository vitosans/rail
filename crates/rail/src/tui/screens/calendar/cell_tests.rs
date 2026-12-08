//! One day's cell: its day line in a 12-column cell, `today` dropped in narrow cells, the note
//! mark in the day line's last two columns, the overflow line, the `not synced` line, the time
//! threshold, escaped summaries, and the styles.

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::calendar::model::Response;
use rail_core::config::{Icons, TimeFormat};
use rail_core::ops::EventSummary;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

use super::cell::{Day, Look, Mark, Tone, cell_lines};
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
        chosen: None,
        mark: Mark::Plain,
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
    lines_in(day, events, (width, height), time, GridView::Month)
}

fn lines_in(
    day: &Day,
    events: &[EventSummary],
    (width, height): (u16, u16),
    time: TimeFormat,
    view: GridView,
) -> Vec<Line<'static>> {
    let theme = Theme::default();
    let clock = Clock::fixed_with(NOW, TimeZone::UTC, time);
    let color_of = |_: &EventSummary| SLOT;
    let look = Look {
        theme: &theme,
        glyphs: GridGlyphs::of(Icons::Unicode),
        clock: &clock,
        color_of: &color_of,
        view,
    };
    let placed = by_day(events, &TimeZone::UTC, day.date, 1);
    cell_lines(day, &placed[0], width, height, &look)
}

fn texts(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

#[test]
fn the_day_line_names_the_month_on_its_first_day_and_marks_today() {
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
    assert_eq!(texts(&lines(&first, &[], 15, 1)), ["▸ 1 Dec today  "]);
}

/// A cell of `date` whose day, or one of its events, has a note.
fn noted(date: Date) -> Day {
    Day {
        mark: Mark::Noted,
        ..day(date)
    }
}

/// In a 12-column cell the text fits before the last two columns, which hold the mark or, without
/// a note, blanks, so a note does not move the day's text.
#[test]
fn a_noted_day_ends_its_line_in_the_note_mark_and_its_text_stays_put() {
    let wednesday = date(2025, 10, 8);
    let first = Day {
        month_name: true,
        ..noted(date(2025, 10, 1))
    };

    let marked = texts(&lines(&noted(wednesday), &[], 12, 1));
    let plain = texts(&lines(&day(wednesday), &[], 12, 1));

    assert_eq!(marked, ["  8        ✎"]);
    assert_eq!(plain, ["  8         "]);
    assert_eq!(texts(&lines(&first, &[], 12, 1)), ["  1 Oct    ✎"]);
}

#[test]
fn the_note_mark_is_accent_and_the_cursors_day_is_selected_throughout() {
    let theme = Theme::default();
    let cursor = Day {
        cursor: true,
        ..noted(date(2025, 10, 8))
    };
    let bare = Day {
        cursor: true,
        ..day(date(2025, 10, 8))
    };

    let plain = lines(&noted(date(2025, 10, 8)), &[], 12, 1);
    let marked = lines(&cursor, &[], 12, 1);
    let unmarked = lines(&bare, &[], 12, 1);

    assert_eq!(style_at(&plain, 0, 0), Some(theme.text));
    assert_eq!(style_at(&plain, 0, 1), Some(theme.accent), "the mark");
    let selected = theme.text.patch(theme.selected);
    assert_eq!(style_at(&marked, 0, 0), Some(selected));
    let mark = theme.accent.patch(theme.selected);
    assert_eq!(style_at(&marked, 0, 1), Some(mark));
    let spans = &unmarked[0].spans;
    assert!(spans.iter().all(|span| span.style == selected), "{spans:?}");
    assert_eq!(unmarked[0].width(), 12, "the blank mark columns too");
}

#[test]
fn under_five_columns_no_mark_columns_are_kept() {
    let wednesday = noted(date(2025, 10, 8));

    let four = texts(&lines(&wednesday, &[], 4, 1));
    let five = texts(&lines(&wednesday, &[], 5, 1));

    assert_eq!(four, ["  8 "]);
    assert_eq!(five, ["  8 ✎"]);
}

/// `today` needs its whole width beside the two kept columns, so it drops two columns sooner.
#[test]
fn today_gives_way_to_the_mark_columns() {
    let today = Day {
        tone: Tone::Today,
        ..day(date(2025, 10, 10))
    };
    let noted_today = Day {
        mark: Mark::Noted,
        ..today
    };

    let ten = texts(&lines(&today, &[], 10, 1));
    let eleven = texts(&lines(&today, &[], 11, 1));

    assert_eq!(ten, [" 10       "]);
    assert_eq!(eleven, [" 10 today  "]);
    assert_eq!(texts(&lines(&noted_today, &[], 11, 1)), [" 10 today ✎"]);
}

/// A line longer than all but the mark's two columns fills the cell without a note, and a note
/// cuts it to make room: Month's `1 Oct` at 8 columns, a Week title at 7.
#[test]
fn in_a_narrow_cell_a_note_cuts_a_line_that_fills_the_mark_columns() {
    let first = Day {
        month_name: true,
        ..day(date(2025, 10, 1))
    };
    let thursday = day(date(2025, 10, 9));
    let week = |day: &Day| {
        let drawn = lines_in(day, &[], (7, 1), TimeFormat::H24, GridView::Week);
        texts(&drawn)
    };

    let noted_first = Day {
        mark: Mark::Noted,
        ..first
    };

    assert_eq!(texts(&lines(&first, &[], 8, 1)), ["  1 Oct "]);
    assert_eq!(texts(&lines(&noted_first, &[], 8, 1)), ["  1 O… ✎"]);
    assert_eq!(week(&thursday), [" THU 9 "]);
    assert_eq!(week(&noted(thursday.date)), [" THU… ✎"]);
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

/// The style of span `span` of line `line`.
fn style_at(drawn: &[Line<'_>], line: usize, span: usize) -> Option<Style> {
    let line = drawn.get(line)?;
    line.spans.get(span).map(|span| span.style)
}

/// Today's cell with the cursor on it and event `id` chosen.
fn chosen(id: i64) -> Day {
    Day {
        cursor: true,
        chosen: Some(id),
        ..day(date(2025, 10, 10))
    }
}

#[test]
fn the_chosen_events_summary_is_accent_and_bold_and_its_slot_keeps_its_colour() {
    let events = [
        all_day(1, "2025-10-10", "2025-10-11", "Offsite"),
        all_day(2, "2025-10-10", "2025-10-11", "Lunch"),
    ];
    let theme = Theme::default();

    let drawn = lines(&chosen(2), &events, 12, 3);

    let bold = theme.accent.add_modifier(Modifier::BOLD);
    assert_eq!(style_at(&drawn, 2, 1), Some(bold));
    assert_eq!(
        style_at(&drawn, 2, 0).and_then(|style| style.fg),
        Some(SLOT)
    );
    assert_eq!(
        style_at(&drawn, 1, 1),
        Some(theme.text),
        "Offsite is not chosen"
    );
}

#[test]
fn a_chosen_event_that_more_would_hide_takes_the_last_line_above_it() {
    let events: Vec<EventSummary> = (1..=4)
        .map(|id| all_day(id, "2025-10-10", "2025-10-11", &format!("Event {id}")))
        .collect();

    let last = texts(&lines(&chosen(4), &events, 12, 4));
    let second = texts(&lines(&chosen(2), &events, 12, 4));

    assert_eq!(last[1..], ["●Event 1    ", "●Event 4    ", "+2 more     "]);
    assert_eq!(
        second[1..],
        ["●Event 1    ", "●Event 2    ", "+2 more     "]
    );
}

#[test]
fn in_weeks_two_line_form_both_lines_of_the_chosen_event_are_styled() {
    let standup = [timed(
        1,
        "UTC",
        "2025-10-10T09:00",
        "2025-10-10T09:15",
        "Standup",
    )];
    let bold = Theme::default().accent.add_modifier(Modifier::BOLD);

    let drawn = lines_in(
        &chosen(1),
        &standup,
        (12, 3),
        TimeFormat::H24,
        GridView::Week,
    );

    assert_eq!(texts(&drawn)[1..], ["●09:00      ", " Standup    "]);
    assert_eq!(style_at(&drawn, 1, 1), Some(bold), "the time line");
    assert_eq!(style_at(&drawn, 2, 1), Some(bold), "the summary line");
}

/// An event's lines stay together: a chosen two-line event with one row free above `+N more`
/// stays counted in it.
#[test]
fn a_chosen_two_line_event_with_one_row_free_stays_under_more() {
    let events = [
        all_day(1, "2025-10-10", "2025-10-11", "Offsite"),
        timed(2, "UTC", "2025-10-10T09:00", "2025-10-10T09:15", "Standup"),
    ];

    let drawn = lines_in(
        &chosen(2),
        &events,
        (12, 3),
        TimeFormat::H24,
        GridView::Week,
    );

    assert_eq!(texts(&drawn)[1..], ["●Offsite    ", "+1 more     "]);
}
