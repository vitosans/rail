//! Day: the cursor's day as a list in the grid's rectangle. A failed notes read, then a day not
//! synced, says so first. Then come the day's note, the all-day group (all-day events, and timed
//! ones running on from another day) and the timed events, with the kept notes among them
//! (`note_rows.rs`) and the day's free time (`free.rs`) between them as muted `free` rows, by
//! start; a free row comes before a row that starts with it. Free rows show only on a synced day
//! whose range was read whole, and only where a range fits, as without their times they mean
//! nothing. A day with no events says why under its rows, as the inspector's day list does. The
//! event rows are the day list's (`day_list.rs`).

use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::ops::EventSummary;
use ratatui::text::Line;

use super::CalendarScreen;
use super::cell::Look;
use super::day_list::{
    DayList, empty_text, first_shown, note, notices, range_cols, shows_range, times,
};
use super::free::{Free, free_spans};
use super::note_rows::{ListRow, NotesIndex, list_line, list_rows};
use super::place::by_day;
use crate::tui::text::pad;

/// A free row's blank cursor mark, slot and note mark, where an event row has its own, one each.
const NO_MARKS: &str = "   ";
/// What a free row says after its times.
const FREE: &str = "free";

/// One of Day's rows.
enum Row<'a> {
    Listed(ListRow<'a>),
    Free(Free),
}

impl CalendarScreen {
    /// Day's lines for `day` in `cols` × `rows`, with its `notes`.
    pub(super) fn day_lines(
        &self,
        day: Date,
        cols: u16,
        rows: u16,
        notes: &NotesIndex<'_>,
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
            notes: notes.day(day),
        };
        let cols = usize::from(cols);
        let fits = shows_range(cols.saturating_sub(NO_MARKS.len()), look.clock);
        let free = if list.synced && self.read_whole() && fits {
            free_spans(&events, day, zone)
        } else {
            Vec::new()
        };
        let listed = list_rows(&events, &list.notes, day, zone);
        let shown = rows_of(listed, &free, day, zone);
        day_rows(&list, &shown, cols, usize::from(rows), look)
    }
}

/// The listed rows with the free spans among them by start, a span first when both start
/// together.
fn rows_of<'a>(
    listed: Vec<ListRow<'a>>,
    free: &[Free],
    day: Date,
    zone: &TimeZone,
) -> Vec<Row<'a>> {
    let mut spans = free.iter().copied().peekable();
    let mut rows = Vec::new();
    for row in listed {
        if let Some(start) = row.start(day, zone) {
            while let Some(span) = spans.next_if(|span| span.from <= start) {
                rows.push(Row::Free(span));
            }
        }
        rows.push(Row::Listed(row));
    }
    rows.extend(spans.map(Row::Free));
    rows
}

/// At most `rows` lines: what the list says over its rows, then the rows scrolled to keep the
/// chosen one in view, then why a day with no events has none.
fn day_rows(
    list: &DayList<'_>,
    shown: &[Row<'_>],
    cols: usize,
    rows: usize,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    let mut lines = notices(list, cols, look);
    let room = rows.saturating_sub(lines.len());
    let is_chosen = |row: &Row<'_>| matches!(row, Row::Listed(row) if row.is_chosen(list.chosen));
    let first = first_shown(shown.iter().position(is_chosen), room);
    lines.extend(shown.iter().skip(first).take(room).map(|row| match row {
        Row::Listed(row) => list_line(row, list, cols, look),
        Row::Free(span) => free_row(*span, cols, look),
    }));
    if list.events.is_empty() {
        lines.push(note(&empty_text(list), cols, look));
    }
    lines.truncate(rows);
    lines
}

/// `    07:00-09:30 free`, muted, its times in the event rows' range column.
fn free_row(span: Free, cols: usize, look: &Look<'_>) -> Line<'static> {
    let range = pad(
        &times(span.from, span.to, look.clock),
        range_cols(look.clock),
    );
    note(&format!("{NO_MARKS} {range} {FREE}"), cols, look)
}
