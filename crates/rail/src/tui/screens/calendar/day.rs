//! Day: the cursor's day as a list in the grid's rectangle. A day not synced says so first. Then
//! come the all-day group (all-day events, and timed ones running on from another day) and the
//! timed events, with the day's free time (`free.rs`) between them as muted `free` rows, by start;
//! a free row comes before an event that starts with it. Free rows show only on a synced day whose
//! range was read whole, and only where a range fits, as without their times they mean nothing. A
//! day with no events says why, as the inspector's day list does. The event rows are the day
//! list's (`day_list.rs`).

use jiff::civil::Date;
use rail_core::ops::EventSummary;
use ratatui::text::Line;

use super::CalendarScreen;
use super::cell::Look;
use super::day_list::{
    DayList, NOT_SYNCED, empty_text, event_row, first_shown, note, range_cols, shows_range, times,
};
use super::free::{Free, free_spans};
use super::place::{Placed, by_day};
use crate::tui::text::pad;

/// A free row's blank mark and slot, where an event row has its own, one column each.
const NO_MARK_OR_SLOT: &str = "  ";
/// What a free row says after its times.
const FREE: &str = "free";

/// One of Day's rows.
enum Row<'a> {
    Event(&'a EventSummary),
    Free(Free),
}

impl CalendarScreen {
    /// Day's lines for `day` in `cols` × `rows`.
    pub(super) fn day_lines(
        &self,
        day: Date,
        cols: u16,
        rows: u16,
        look: &Look<'_>,
    ) -> Vec<Line<'static>> {
        let zone = self.ctx.clock.zone();
        let mut days = by_day(self.drawn_events(), zone, day, 1);
        let placed = days.pop().unwrap_or_default();
        let events: Vec<&EventSummary> = placed.iter().map(|placed| placed.event).collect();
        // The list is the day itself, not a pane beside the details: its chosen row stays
        // `selected` whichever pane has focus, as mail's list cursor does while the reader has it.
        let list = DayList {
            day,
            today: self.ctx.clock.today() == Some(day),
            synced: self.day_is_synced(day),
            events: &events,
            read: self.range_read(),
            chosen: self.choice.id,
            focused: true,
            new_key: self.new_key(),
        };
        let cols = usize::from(cols);
        let fits = shows_range(cols.saturating_sub(NO_MARK_OR_SLOT.len()), look.clock);
        let free = if list.synced && self.read_whole() && fits {
            free_spans(&events, day, zone)
        } else {
            Vec::new()
        };
        let shown = rows_of(&placed, &free);
        day_rows(&list, &shown, cols, usize::from(rows), look)
    }
}

/// The all-day group, then the timed events and the free spans by start, a span first when both
/// start together.
fn rows_of<'a>(placed: &[Placed<'a>], free: &[Free]) -> Vec<Row<'a>> {
    let mut spans = free.iter().copied().peekable();
    let mut rows = Vec::new();
    for placed in placed {
        if let Some(start) = placed.starts_at {
            while let Some(span) = spans.next_if(|span| span.from <= start) {
                rows.push(Row::Free(span));
            }
        }
        rows.push(Row::Event(placed.event));
    }
    rows.extend(spans.map(Row::Free));
    rows
}

/// At most `rows` lines: the note of a day not synced, then the rows scrolled to keep the chosen
/// one in view, or the note of a day with none.
fn day_rows(
    list: &DayList<'_>,
    shown: &[Row<'_>],
    cols: usize,
    rows: usize,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if !list.synced {
        lines.push(note(NOT_SYNCED, cols, look));
    }
    if shown.is_empty() {
        lines.push(note(&empty_text(list), cols, look));
    }
    let room = rows.saturating_sub(lines.len());
    let is_chosen =
        |row: &Row<'_>| matches!(row, Row::Event(event) if list.chosen == Some(event.id));
    let first = first_shown(shown.iter().position(is_chosen), room);
    lines.extend(shown.iter().skip(first).take(room).map(|row| match row {
        Row::Event(event) => event_row(event, list, cols, look),
        Row::Free(span) => free_row(*span, cols, look),
    }));
    lines.truncate(rows);
    lines
}

/// `   07:00-09:30 free`, muted, its times in the event rows' range column.
fn free_row(span: Free, cols: usize, look: &Look<'_>) -> Line<'static> {
    let range = pad(
        &times(span.from, span.to, look.clock),
        range_cols(look.clock),
    );
    note(&format!("{NO_MARK_OR_SLOT} {range} {FREE}"), cols, look)
}
