//! Agenda: `AGENDA_DAYS` days from its anchor as one list in the grid's rectangle, under
//! `Notes not read.` while the shown range's last notes read failed. It lists the days with
//! events, a day note or a kept note, and the cursor's day while nothing is chosen, which `h`/`l`
//! move over too: each has the day list's heading after a cursor column, over its rows and notes
//! (`day_list.rs`, `note_rows.rs`); an event over several days shows on each with its range there.
//! With nothing chosen the cursor's heading holds the cursor, the line `selected`. A synced day
//! not listed is left out, so the list holds a month of events in a screen; a run of days not
//! synced and not listed is one line, which a listed day not synced breaks, its heading over that
//! line and its rows. A window with no events and no notes gives its runs, then why it is empty.
//! The chosen row is the chosen event's on the cursor's day, where the choice is, and the list
//! scrolls to keep it in view, or with nothing chosen the cursor's heading.

use std::iter;

use jiff::ToSpan;
use jiff::civil::Date;
use rail_core::ops::EventSummary;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::CalendarScreen;
use super::cell::Look;
use super::dates::{AGENDA_DAYS, span_title};
use super::day_list::{
    DayList, NOT_SYNCED, NOTES_NOT_READ_LINE, empty_note, first_shown, heading, note, take,
};
use super::note_rows::{NotesIndex, list_line, list_rows};
use super::place::{Placed, by_day};
use super::read::RangeRead;

/// Agenda's lines as they are built.
#[derive(Default)]
struct Built {
    lines: Vec<Line<'static>>,
    /// The first and last days of a run of days not synced and not listed, not drawn yet.
    run: Option<(Date, Date)>,
    /// The line to keep in view: the chosen row's, or with nothing chosen the cursor's heading.
    in_view: Option<usize>,
}

impl Built {
    /// `day`, not synced and not listed, joins the run.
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

    /// A listed day: its heading, holding the `cursor` or not, the note if not synced, its rows.
    fn day(&mut self, list: &DayList<'_>, cursor: bool, cols: usize, look: &Look<'_>) {
        self.end_run(cols, look);
        if cursor {
            self.in_view = Some(self.lines.len());
        }
        self.lines.push(agenda_heading(list, cursor, cols, look));
        if !list.synced {
            self.lines.push(note(NOT_SYNCED, cols, look));
        }
        for row in list_rows(list.events, &list.notes, list.day, look.clock.zone()) {
            if row.is_chosen(list.chosen) {
                self.in_view = Some(self.lines.len());
            }
            self.lines.push(list_line(&row, list, cols, look));
        }
    }
}

impl CalendarScreen {
    /// Agenda's lines from `anchor` in `cols` × `rows`, with the shown range's `notes`.
    pub(super) fn agenda_lines(
        &self,
        anchor: Date,
        cols: u16,
        rows: u16,
        notes: &NotesIndex<'_>,
        look: &Look<'_>,
    ) -> Vec<Line<'static>> {
        let cols = usize::from(cols);
        let days = by_day(
            self.drawn_events(),
            self.ctx.clock.zone(),
            anchor,
            AGENDA_DAYS,
        );
        let mut built = Built::default();
        if notes.not_read() {
            built.lines.push(note(NOTES_NOT_READ_LINE, cols, look));
        }
        for (day, placed) in anchor.series(1.day()).zip(&days) {
            self.build_day(&mut built, (day, placed), notes, cols, look);
        }
        built.end_run(cols, look);
        let mut window = anchor.series(1.day()).zip(&days);
        if window.all(|(day, placed)| placed.is_empty() && !notes.has_notes(day)) {
            let why = empty_window(self.range_read());
            built.lines.push(note(&why, cols, look));
        }
        let rows = usize::from(rows);
        let first = first_shown(built.in_view, rows);
        built.lines.into_iter().skip(first).take(rows).collect()
    }

    /// One day of the window and its `placed` events into `built`: a listed day's lines, else the
    /// day joins the run when it is not synced and ends it when it is.
    fn build_day(
        &self,
        built: &mut Built,
        (day, placed): (Date, &[Placed<'_>]),
        notes: &NotesIndex<'_>,
        cols: usize,
        look: &Look<'_>,
    ) {
        let synced = self.day_is_synced(day);
        if !self.agenda_lists(day, !placed.is_empty(), notes) {
            if synced {
                built.end_run(cols, look);
            } else {
                built.not_synced(day);
            }
            return;
        }
        let events: Vec<&EventSummary> = placed.iter().map(|placed| placed.event).collect();
        // The list is the days themselves: its chosen row stays `selected` whichever pane has
        // focus, as mail's list cursor does while the reader has it.
        let list = DayList {
            day,
            today: self.ctx.clock.today() == Some(day),
            synced,
            events: &events,
            read: self.range_read(),
            chosen: self.choice.id.filter(|_| self.cursor() == Some(day)),
            focused: true,
            // Agenda keeps its own words for a window with no events.
            new_key: None,
            notes: notes.day(day),
        };
        built.day(&list, self.cursor_heading() == Some(day), cols, look);
    }
}

/// The day list's heading after the cursor column, which holds the `cursor` with the whole line
/// `selected`, as the grid's cursor day is, or is blank.
fn agenda_heading(list: &DayList<'_>, cursor: bool, cols: usize, look: &Look<'_>) -> Line<'static> {
    let mut left = cols;
    let mark = take(if cursor { look.glyphs.cursor } else { " " }, &mut left);
    let day = heading(list, left, look);
    let style = day.spans.first().map(|span| span.style).unwrap_or_default();
    let spans = iter::once(Span::styled(mark, style)).chain(day.spans);
    let theme = look.theme;
    let selected = if cursor { theme.selected } else { Style::new() };
    let spans: Vec<Span<'static>> = spans.map(|span| span.patch_style(selected)).collect();
    Line::from(spans)
}

/// What a window with no events says, by where its read stands.
fn empty_window(read: RangeRead) -> String {
    match read {
        RangeRead::Read => format!("No events in these {AGENDA_DAYS} days."),
        RangeRead::Reading | RangeRead::NotRead => empty_note(read).to_string(),
    }
}
