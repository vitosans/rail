//! The Month grid as lines: the weekday row, then each drawn week's cells side by side, with
//! rules between the days and between the weeks while they fit (`layout`), and where those
//! rules meet a box around the grid. Week (`week`) draws its one week with the same parts.

use jiff::ToSpan;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::ops::EventSummary;
use ratatui::style::Modifier;
use ratatui::symbols::line;
use ratatui::text::{Line, Span};

use super::cell::{Day, Look, Mark, Tone, cell_lines};
use super::dates::{GridView, WEEK_DAYS, grid};
use super::layout::{Columns, Drawn, columns, month_rows};
use super::place::{Placed, by_day};
use crate::tui::text::pad;

/// The weekday row's names, Monday first.
const WEEKDAYS: [&str; WEEK_DAYS] = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];

/// What a Month or Week grid draws: the cursor's month or week, and the events on its days.
pub(super) struct GridDays<'a> {
    pub(super) cursor: Date,
    pub(super) today: Date,
    pub(super) events: &'a [EventSummary],
    /// The clock's zone, which places timed events on days.
    pub(super) zone: &'a TimeZone,
    /// Whether a day lies inside a synced window.
    pub(super) synced: &'a dyn Fn(Date) -> bool,
    pub(super) rules: line::Set<'static>,
    /// The chosen event, drawn out in the cursor's cell.
    pub(super) chosen: Option<i64>,
    /// Whether a day has a note, or one of its events drawn has.
    pub(super) marked: &'a dyn Fn(Date) -> bool,
}

/// One drawn week: its first day's place in the grid, its rows, and each grid day's events.
pub(super) struct Week<'p, 'e> {
    pub(super) offset: usize,
    pub(super) height: u16,
    pub(super) placed: &'p [Vec<Placed<'e>>],
}

/// The grid in `width` × `height`, filling it: nothing when the days do not fit.
pub(super) fn month_grid(days: &GridDays<'_>, width: u16, height: u16, look: &Look<'_>) -> Drawn {
    let (Some(cols), Some((first, weeks))) = (columns(width), grid(days.cursor, GridView::Month))
    else {
        return Drawn::default();
    };
    let cursor_day = first.until(days.cursor).map_or(0, |span| span.get_days());
    let cursor_week = usize::try_from(cursor_day).unwrap_or(0) / WEEK_DAYS;
    let rows = month_rows(height, weeks, cursor_week);
    let placed = by_day(days.events, days.zone, first, weeks * WEEK_DAYS);
    let mut drawn = Drawn::default();
    drawn.joins.cols = cols.rule_cols();
    if rows.weekday_row {
        drawn.lines.push(weekday_line(days, &cols, look));
    }
    for (shown, &rows_of_week) in rows.heights.iter().enumerate() {
        if rows.rules && shown > 0 {
            let row = u16::try_from(drawn.lines.len()).unwrap_or(u16::MAX);
            drawn.joins.rows.push(row);
            drawn.lines.push(week_rule(days, &cols, look));
        }
        let week = Week {
            offset: (rows.first_week + shown) * WEEK_DAYS,
            height: rows_of_week,
            placed: &placed,
        };
        drawn
            .lines
            .extend(week_lines(days, first, &week, &cols, look));
    }
    drawn
}

fn weekday_line(days: &GridDays<'_>, cols: &Columns, look: &Look<'_>) -> Line<'static> {
    let style = look.theme.muted.add_modifier(Modifier::BOLD);
    let cells = WEEKDAYS.iter().zip(cols.widths).map(|(name, width)| {
        vec![Span::styled(
            pad(&format!(" {name}"), usize::from(width)),
            style,
        )]
    });
    joined(cells, days, cols, look)
}

fn week_rule(days: &GridDays<'_>, cols: &Columns, look: &Look<'_>) -> Line<'static> {
    let rules = days.rules;
    let mut spans = Vec::new();
    for (i, width) in cols.widths.iter().enumerate() {
        if i > 0 && cols.rules {
            spans.push(Span::styled(rules.cross, look.theme.border));
        }
        let rule = rules.horizontal.repeat(usize::from(*width));
        spans.push(Span::styled(rule, look.theme.border));
    }
    Line::from(spans)
}

/// A week's rows: each day's cell, padded to the week's height, side by side.
pub(super) fn week_lines(
    days: &GridDays<'_>,
    first: Date,
    week: &Week<'_, '_>,
    cols: &Columns,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    let cells: Vec<Vec<Line<'static>>> = (0..WEEK_DAYS)
        .map(|i| {
            let offset = week.offset + i;
            let Some(day) = day_of(days, first, offset) else {
                return Vec::new();
            };
            let events = week.placed.get(offset).map_or(&[][..], Vec::as_slice);
            cell_lines(&day, events, cols.widths[i], week.height, look)
        })
        .collect();
    (0..usize::from(week.height))
        .map(|row| {
            let spans = cells.iter().zip(cols.widths).map(|(cell, width)| {
                cell.get(row).map_or_else(
                    || vec![Span::raw(" ".repeat(usize::from(width)))],
                    |line| line.spans.clone(),
                )
            });
            joined(spans, days, cols, look)
        })
        .collect()
}

/// Seven cells' spans in one line, with a vertical rule between them while the rules show.
fn joined(
    cells: impl Iterator<Item = Vec<Span<'static>>>,
    days: &GridDays<'_>,
    cols: &Columns,
    look: &Look<'_>,
) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, cell) in cells.enumerate() {
        if i > 0 && cols.rules {
            spans.push(Span::styled(days.rules.vertical, look.theme.border));
        }
        spans.extend(cell);
    }
    Line::from(spans)
}

/// The grid's day at `offset`: today first, then the shown month or another; the month's
/// name on each 1st and on the grid's first cell.
fn day_of(days: &GridDays<'_>, first: Date, offset: usize) -> Option<Day> {
    let date = first.checked_add(i64::try_from(offset).ok()?.days()).ok()?;
    let shown = (date.year(), date.month()) == (days.cursor.year(), days.cursor.month());
    let tone = if date == days.today {
        Tone::Today
    } else if shown {
        Tone::Shown
    } else {
        Tone::Other
    };
    Some(Day {
        date,
        tone,
        cursor: date == days.cursor,
        month_name: date.day() == 1 || offset == 0,
        synced: (days.synced)(date),
        chosen: (date == days.cursor).then_some(days.chosen).flatten(),
        mark: if (days.marked)(date) {
            Mark::Noted
        } else {
            Mark::Plain
        },
    })
}
