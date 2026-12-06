//! The inspector's day list: the heading, each row at 150×40, the range forms, what drops as the
//! columns shrink, the row styles with focus and without, the list's states and its scrolling to
//! the chosen row.

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::calendar::model::Response;
use rail_core::config::{Icons, TimeFormat};
use rail_core::ops::EventSummary;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

use super::cell::Look;
use super::dates::GridView;
use super::day_list::{DayList, day_list};
use super::fixtures::{all_day, timed};
use super::glyphs::GridGlyphs;
use super::read::RangeRead;
use crate::tui::clock::Clock;
use crate::tui::test_util::NOW;
use crate::tui::text::width;
use crate::tui::theme::Theme;

const SLOT: Color = Color::Indexed(4);
/// The inspector's inner columns and list rows at 150×40.
const COLS: u16 = 42;
const ROWS: u16 = 12;

fn wednesday() -> Date {
    date(2025, 10, 8)
}

/// The chosen event: Budget sync in Room 4, waiting for an answer.
fn budget() -> EventSummary {
    EventSummary {
        location: Some("Room 4".into()),
        my_response: Response::NeedsAction,
        ..timed(
            5,
            "UTC",
            "2025-10-08T08:30",
            "2025-10-08T09:00",
            "Budget sync",
        )
    }
}

fn standup() -> EventSummary {
    timed(18, "UTC", "2025-10-08T09:30", "2025-10-08T09:45", "Standup")
}

/// The day's list of `events`, read, synced, nothing chosen, the grid focused, no key adding an
/// event.
fn list<'a>(day: Date, events: &'a [&'a EventSummary]) -> DayList<'a> {
    DayList {
        day,
        today: false,
        synced: true,
        events,
        read: RangeRead::Read,
        chosen: None,
        focused: false,
        new_key: None,
    }
}

fn draw(list: &DayList<'_>, cols: u16, rows: u16, time: TimeFormat) -> Vec<Line<'static>> {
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
    day_list(list, cols, rows, &look)
}

fn texts(lines: &[Line<'_>]) -> Vec<String> {
    let text = lines.iter().map(ToString::to_string);
    text.map(|line| line.trim_end().to_string()).collect()
}

/// The first row of `event`'s list on `day` in `cols` columns.
fn row(event: &EventSummary, day: Date, cols: u16, time: TimeFormat) -> String {
    let events = [event];
    let drawn = texts(&draw(&list(day, &events), cols, ROWS, time));
    drawn.get(1).cloned().unwrap_or_default()
}

/// The style of the first span holding `text`.
fn style_of(line: &Line<'_>, text: &str) -> Option<Style> {
    let span = line.spans.iter().find(|span| span.content.contains(text));
    span.map(|span| span.style)
}

#[test]
fn each_row_shows_its_mark_range_and_summary_across_the_width() {
    let (budget, standup) = (budget(), standup());
    let events = [&budget, &standup];
    let chosen = DayList {
        chosen: Some(5),
        focused: true,
        ..list(wednesday(), &events)
    };

    let drawn = draw(&chosen, COLS, ROWS, TimeFormat::H24);

    assert_eq!(
        texts(&drawn),
        [
            "WED 8 OCT",
            "▸? 08:30-09:00 Budget sync (Room 4)",
            " ● 09:30-09:45 Standup",
        ]
    );
    let rows = drawn.iter().skip(1).map(ToString::to_string);
    assert!(
        rows.map(|row| width(&row))
            .all(|cols| cols == usize::from(COLS)),
        "each row fills the list's width"
    );
}

#[test]
fn todays_heading_says_so_in_muted_bold() {
    let today = DayList {
        today: true,
        ..list(date(2025, 10, 10), &[])
    };

    let drawn = draw(&today, COLS, ROWS, TimeFormat::H24);

    assert_eq!(
        texts(&drawn).first().map(String::as_str),
        Some("FRI 10 OCT, TODAY")
    );
    let heading = drawn.first().and_then(|line| line.spans.first());
    let theme = Theme::default();
    let expected = theme.muted.add_modifier(Modifier::BOLD);
    assert_eq!(heading.map(|span| span.style), Some(expected));
}

#[test]
fn each_kind_of_event_gives_its_range() {
    let late = timed(2, "UTC", "2025-10-09T22:00", "2025-10-11T01:00", "Late");
    let midnight = timed(
        3,
        "UTC",
        "2025-10-10T23:00",
        "2025-10-11T00:00",
        "To midnight",
    );
    let holiday = all_day(4, "2025-10-10", "2025-10-11", "Holiday");
    let cases = [
        (&late, date(2025, 10, 9), " ● from 22:00  Late"),
        (&late, date(2025, 10, 10), " ● all day     Late"),
        (&late, date(2025, 10, 11), " ● to 01:00    Late"),
        (&midnight, date(2025, 10, 10), " ● 23:00-00:00 To midnight"),
        (&holiday, date(2025, 10, 10), " ● all day     Holiday"),
    ];
    for (event, day, expected) in cases {
        assert_eq!(row(event, day, COLS, TimeFormat::H24), expected, "{day}");
    }
}

/// A timed event that covers a day from its midnight to the next reads `all day` there, as one
/// running through it does, not `00:00-00:00`, `from 00:00` or `to 00:00`; one from midnight
/// that ends on the day keeps its range.
#[test]
fn a_timed_event_covering_the_day_from_midnight_reads_all_day() {
    let offsite = timed(5, "UTC", "2025-10-10T00:00", "2025-10-11T00:00", "Offsite");
    let retreat = timed(6, "UTC", "2025-10-10T00:00", "2025-10-12T00:00", "Retreat");
    let night = timed(
        7,
        "UTC",
        "2025-10-10T00:00",
        "2025-10-10T09:00",
        "Night shift",
    );
    let cases = [
        (&offsite, date(2025, 10, 10), " ● all day     Offsite"),
        (&retreat, date(2025, 10, 10), " ● all day     Retreat"),
        (&retreat, date(2025, 10, 11), " ● all day     Retreat"),
        (&night, date(2025, 10, 10), " ● 00:00-09:00 Night shift"),
    ];
    for (event, day, expected) in cases {
        assert_eq!(row(event, day, COLS, TimeFormat::H24), expected, "{day}");
    }
}

#[test]
fn in_12_hour_time_the_ranges_keep_one_column() {
    let late = timed(2, "UTC", "2025-10-09T22:00", "2025-10-11T01:00", "Late");
    let cases = [
        (
            &budget(),
            wednesday(),
            " ●  8:30a-9:00a  Budget sync (Room 4)",
        ),
        (&late, date(2025, 10, 9), " ● from 10:00p   Late"),
        (&late, date(2025, 10, 11), " ● to 1:00a      Late"),
    ];
    for (event, day, expected) in cases {
        let drawn = row(event, day, COLS, TimeFormat::H12);
        let shown = drawn.replace('?', "●");
        assert_eq!(shown, expected, "{day}");
    }
}

#[test]
fn the_range_drops_under_21_columns_in_24h_and_23_in_12h() {
    let standup = standup();
    let on = wednesday();

    assert_eq!(
        row(&standup, on, 21, TimeFormat::H24),
        " ● 09:30-09:45 Stand…"
    );
    assert_eq!(row(&standup, on, 20, TimeFormat::H24), " ● Standup");
    assert_eq!(
        row(&standup, on, 23, TimeFormat::H12),
        " ●  9:30a-9:45a  Stand…"
    );
    assert_eq!(row(&standup, on, 22, TimeFormat::H12), " ● Standup");
}

#[test]
fn the_location_is_cut_before_the_summary() {
    let budget = budget();
    let events = [&budget];
    let theme = Theme::default();

    let wide = draw(&list(wednesday(), &events), 30, ROWS, TimeFormat::H24);
    let narrow = draw(&list(wednesday(), &events), 25, ROWS, TimeFormat::H24);

    assert_eq!(
        texts(&wide).get(1).map(String::as_str),
        Some(" ? 08:30-09:00 Budget sync (R…")
    );
    let Some(row) = wide.get(1) else {
        panic!("no row: {wide:?}");
    };
    assert_eq!(style_of(row, "Budget sync"), Some(theme.text));
    assert_eq!(style_of(row, " (R…"), Some(theme.muted));
    assert_eq!(
        texts(&narrow).get(1).map(String::as_str),
        Some(" ? 08:30-09:00 Budget sy…")
    );
}

#[test]
fn the_chosen_row_is_selected_with_focus_and_accent_without() {
    let (budget, standup) = (budget(), standup());
    let events = [&budget, &standup];
    let theme = Theme::default();
    let chosen = |focused| DayList {
        chosen: Some(5),
        focused,
        ..list(wednesday(), &events)
    };

    let focused = draw(&chosen(true), COLS, ROWS, TimeFormat::H24);
    let unfocused = draw(&chosen(false), COLS, ROWS, TimeFormat::H24);

    let row = |drawn: &[Line<'static>], at: usize| drawn.get(at).cloned().unwrap_or_default();
    let styles = |line: &Line<'_>| line.spans.iter().map(|s| s.style).collect::<Vec<_>>();
    let selected = styles(&row(&focused, 1));
    assert!(!selected.is_empty(), "{focused:?}");
    assert!(selected.iter().all(|&style| style == theme.selected));
    let accent = row(&unfocused, 1);
    assert_eq!(accent.spans.get(1).and_then(|s| s.style.fg), Some(SLOT));
    let others = accent.spans.iter().enumerate().filter(|(i, _)| *i != 1);
    assert!(
        others
            .map(|(_, s)| s.style)
            .all(|style| style == theme.accent)
    );
    let plain = row(&unfocused, 2);
    assert_eq!(style_of(&plain, "09:30-09:45"), Some(theme.muted));
    assert_eq!(style_of(&plain, "Standup"), Some(theme.text));
    assert_eq!(plain.spans.get(1).and_then(|s| s.style.fg), Some(SLOT));
}

#[test]
fn a_declined_or_cancelled_events_summary_is_muted() {
    let declined = EventSummary {
        my_response: Response::Declined,
        ..standup()
    };
    let events = [&declined];

    let drawn = draw(&list(wednesday(), &events), COLS, ROWS, TimeFormat::H24);

    let row = drawn.get(1).cloned().unwrap_or_default();
    assert_eq!(style_of(&row, "Standup"), Some(Theme::default().muted));
}

#[test]
fn a_day_not_synced_says_so_under_the_heading_then_its_events() {
    let standup = standup();
    let events = [&standup];
    let not_synced = DayList {
        synced: false,
        ..list(wednesday(), &events)
    };

    let drawn = draw(&not_synced, COLS, ROWS, TimeFormat::H24);

    assert_eq!(
        texts(&drawn),
        [
            "WED 8 OCT",
            "Rail has not synced this day.",
            " ● 09:30-09:45 Standup",
        ]
    );
    let note = drawn.get(1).and_then(|line| line.spans.first());
    assert_eq!(note.map(|span| span.style), Some(Theme::default().muted));
}

#[test]
fn an_empty_day_says_why_in_each_read_state() {
    let cases = [
        (RangeRead::Reading, "Reading…"),
        (RangeRead::NotRead, "Not read."),
        (RangeRead::Read, "No events."),
    ];
    for (read, expected) in cases {
        let empty = DayList {
            read,
            ..list(wednesday(), &[])
        };
        let drawn = draw(&empty, COLS, ROWS, TimeFormat::H24);
        assert_eq!(texts(&drawn), ["WED 8 OCT", expected]);
        let note = drawn.get(1).and_then(|line| line.spans.first());
        assert_eq!(note.map(|span| span.style), Some(Theme::default().muted));
    }
    let unsynced = DayList {
        synced: false,
        ..list(wednesday(), &[])
    };
    assert_eq!(
        texts(&draw(&unsynced, COLS, ROWS, TimeFormat::H24)),
        ["WED 8 OCT", "Rail has not synced this day.", "No events."]
    );
}

/// While a key adds an event, a read empty day names it; a day still reading or not read says
/// only why it is empty.
#[test]
fn a_read_empty_day_names_the_key_that_adds_an_event() {
    let keyed = |read| DayList {
        read,
        new_key: Some("n".into()),
        ..list(wednesday(), &[])
    };
    let cases = [
        (RangeRead::Read, "No events. n adds one."),
        (RangeRead::Reading, "Reading…"),
        (RangeRead::NotRead, "Not read."),
    ];
    for (read, expected) in cases {
        let drawn = draw(&keyed(read), COLS, ROWS, TimeFormat::H24);
        assert_eq!(texts(&drawn), ["WED 8 OCT", expected], "{read:?}");
    }
}

#[test]
fn the_list_scrolls_to_keep_the_chosen_row_in_view() {
    let events: Vec<EventSummary> = (1..=6)
        .map(|id| all_day(id, "2025-10-08", "2025-10-09", &format!("Event {id}")))
        .collect();
    let refs: Vec<&EventSummary> = events.iter().collect();
    let shown = |chosen| {
        let day = DayList {
            chosen,
            ..list(wednesday(), &refs)
        };
        let drawn = texts(&draw(&day, COLS, 4, TimeFormat::H24));
        let rows = drawn.iter().skip(1).map(|row| row.rsplit(' ').next());
        rows.map(|last| last.unwrap_or_default().to_string())
            .collect::<Vec<_>>()
    };

    assert_eq!(shown(None), ["1", "2", "3"]);
    assert_eq!(shown(Some(2)), ["1", "2", "3"]);
    assert_eq!(shown(Some(5)), ["3", "4", "5"]);
    assert_eq!(shown(Some(6)), ["4", "5", "6"]);
}

#[test]
fn summaries_and_locations_come_out_escaped() {
    let event = EventSummary {
        location: Some("r\u{1b}".into()),
        ..all_day(1, "2025-10-08", "2025-10-09", "a\u{1b}b")
    };

    let drawn = row(&event, wednesday(), COLS, TimeFormat::H24);

    assert_eq!(drawn, " ● all day     a\\u{1b}b (r\\u{1b})");
}

#[test]
fn tiny_lists_draw_what_fits() {
    let standup = standup();
    let events = [&standup];
    let day = list(wednesday(), &events);

    let none = texts(&draw(&day, COLS, 0, TimeFormat::H24));
    assert_eq!(none, Vec::<String>::new(), "no rows, no lines");
    assert_eq!(texts(&draw(&day, COLS, 1, TimeFormat::H24)), ["WED 8 OCT"]);
    let narrow = draw(&day, 2, ROWS, TimeFormat::H24);
    assert!(narrow.iter().all(|line| width(&line.to_string()) <= 2));
}
