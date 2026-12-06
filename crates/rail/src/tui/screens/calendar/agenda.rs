//! Agenda: `AGENDA_DAYS` days from its anchor as one list in the grid's rectangle. Each day with
//! events has the day list's heading over its rows (`day_list.rs`), and an event over several days
//! shows on each with its range there. A synced day with no events is left out, so the list holds
//! a month of events in a screen. A run of days not synced and with no events is one line, so a
//! window that ends early does not fill the list with notes; a day not synced but with events
//! breaks the run, its heading over the note and its rows. A window with no events gives its runs,
//! then why it is empty. The chosen row is the chosen event's on the cursor's day, where the
//! choice is, and the list scrolls to keep it in view.

use jiff::ToSpan;
use jiff::civil::Date;
use rail_core::ops::EventSummary;
use ratatui::text::Line;

use super::CalendarScreen;
use super::cell::Look;
use super::dates::{AGENDA_DAYS, span_title};
use super::day_list::{DayList, NOT_SYNCED, empty_note, event_row, first_shown, heading, note};
use super::place::by_day;
use super::read::RangeRead;

/// Agenda's lines as they are built.
#[derive(Default)]
struct Built {
    lines: Vec<Line<'static>>,
    /// The first and last days of a run of days not synced and with no events, not drawn yet.
    run: Option<(Date, Date)>,
    /// The chosen row's line.
    chosen: Option<usize>,
}

impl Built {
    /// `day`, not synced and with no events, joins the run.
    fn not_synced(&mut self, day: Date) {
        self.run = Some(self.run.map_or((day, day), |(from, _)| (from, day)));
    }

    /// The run, if there is one, as its line: `Rail has not synced 20 Oct to 24 Oct 2025.`
    fn end_run(&mut self, cols: usize, look: &Look<'_>) {
        if let Some((from, to)) = self.run.take() {
            let text = format!("Rail has not synced {}.", span_title(from, to));
            self.lines.push(note(&text, cols, look));
        }
    }

    /// A day with events: its heading, the note if it is not synced, and its rows.
    fn day(&mut self, list: &DayList<'_>, cols: usize, look: &Look<'_>) {
        self.end_run(cols, look);
        self.lines.push(heading(list, cols, look));
        if !list.synced {
            self.lines.push(note(NOT_SYNCED, cols, look));
        }
        for event in list.events {
            if list.chosen == Some(event.id) {
                self.chosen = Some(self.lines.len());
            }
            self.lines.push(event_row(event, list, cols, look));
        }
    }
}

impl CalendarScreen {
    /// Agenda's lines from `anchor` in `cols` × `rows`.
    pub(super) fn agenda_lines(
        &self,
        anchor: Date,
        cols: u16,
        rows: u16,
        look: &Look<'_>,
    ) -> Vec<Line<'static>> {
        let cols = usize::from(cols);
        let days = by_day(
            self.drawn_events(),
            self.ctx.clock.zone(),
            anchor,
            AGENDA_DAYS,
        );
        let (today, cursor, read) = (self.ctx.clock.today(), self.cursor(), self.range_read());
        let mut built = Built::default();
        for (day, placed) in anchor.series(1.day()).zip(&days) {
            let synced = self.day_is_synced(day);
            if placed.is_empty() {
                if synced {
                    built.end_run(cols, look);
                } else {
                    built.not_synced(day);
                }
                continue;
            }
            let events: Vec<&EventSummary> = placed.iter().map(|placed| placed.event).collect();
            // The list is the days themselves: its chosen row stays `selected` whichever pane
            // has focus, as mail's list cursor does while the reader has it.
            let list = DayList {
                day,
                today: today == Some(day),
                synced,
                events: &events,
                read,
                chosen: self.choice.id.filter(|_| cursor == Some(day)),
                focused: true,
                // Agenda keeps its own words for a window with no events.
                new_key: None,
            };
            built.day(&list, cols, look);
        }
        built.end_run(cols, look);
        if days.iter().all(Vec::is_empty) {
            built.lines.push(note(&empty_window(read), cols, look));
        }
        let rows = usize::from(rows);
        let first = first_shown(built.chosen, rows);
        built.lines.into_iter().skip(first).take(rows).collect()
    }
}

/// What a window with no events says, by where its read stands.
fn empty_window(read: RangeRead) -> String {
    match read {
        RangeRead::Read => format!("No events in these {AGENDA_DAYS} days."),
        RangeRead::Reading | RangeRead::NotRead => empty_note(read).to_string(),
    }
}
