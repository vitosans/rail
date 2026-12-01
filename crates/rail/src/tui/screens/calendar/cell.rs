//! One day's cell, a Month cell or a Week column: a day line, then event lines, each padded to
//! the cell's width. The day line is the cursor mark, the day (Month: its number, with the
//! month's name on each 1st and on the grid's first cell; Week: `MON 6`), and `today` while the
//! whole line fits. An event line is the slot, the start time where the cell holds it, and the
//! summary; a Week column too narrow for the time gives a timed event a second line. A day not
//! synced says so on its second line; on overflow the last line becomes `+N more`.

use jiff::civil::Date;
use rail_core::calendar::model::{EventStatus, Response};
use rail_core::ops::EventSummary;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::dates::GridView;
use super::glyphs::GridGlyphs;
use super::layout::shows_time;
use super::place::Placed;
use crate::tui::clock::Clock;
use crate::tui::text::{pad, width};
use crate::tui::theme::Theme;

/// What follows today's day while the whole line fits; BOLD still marks it when it does not.
const TODAY: &str = " today";
/// What a day with no window holding it says on its second line.
const NOT_SYNCED: &str = "not synced";

/// How a day line is lit: today stands out in bold, a day outside the shown month fades.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Today,
    Shown,
    /// Outside the shown month.
    Other,
}

/// What a cell knows about its day.
pub(super) struct Day {
    pub(super) date: Date,
    pub(super) tone: Tone,
    pub(super) cursor: bool,
    /// Its month's name follows the number (Month only: the header names a week's months).
    pub(super) month_name: bool,
    pub(super) synced: bool,
}

/// How cells are drawn: the theme, the glyphs, the clock for times, each event's slot colour,
/// and the view, which words the day line and decides where a time that does not fit goes.
pub(super) struct Look<'a> {
    pub(super) theme: &'a Theme,
    pub(super) glyphs: GridGlyphs,
    pub(super) clock: &'a Clock,
    pub(super) color_of: &'a dyn Fn(&EventSummary) -> Color,
    pub(super) view: GridView,
}

/// The cell's lines, at most `height`, each `width` columns. An event's lines stay together:
/// when they do not all fit, the last line counts the events left out.
pub(super) fn cell_lines(
    day: &Day,
    events: &[Placed<'_>],
    width: u16,
    height: u16,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    if height == 0 || width == 0 {
        return Vec::new();
    }
    let cols = usize::from(width);
    let mut lines = vec![day_line(day, cols, look)];
    let mut rows = usize::from(height) - 1;
    if !day.synced && rows > 0 {
        lines.push(Line::styled(pad(NOT_SYNCED, cols), look.theme.muted));
        rows -= 1;
    }
    let timed = shows_time(width, look.clock.compact_cols());
    let drawn: Vec<Vec<Line<'static>>> = events
        .iter()
        .map(|placed| event_lines(placed, cols, timed, look))
        .collect();
    let needed: usize = drawn.iter().map(Vec::len).sum();
    let room = if needed > rows {
        rows.saturating_sub(1)
    } else {
        rows
    };
    let (mut used, mut shown) = (0, 0);
    for event in drawn {
        if used + event.len() > room {
            break;
        }
        used += event.len();
        shown += 1;
        lines.extend(event);
    }
    if shown < events.len() && rows > 0 {
        let more = format!("+{} more", events.len() - shown);
        lines.push(Line::styled(pad(&more, cols), look.theme.muted));
    }
    lines
}

fn day_line(day: &Day, cols: usize, look: &Look<'_>) -> Line<'static> {
    let theme = look.theme;
    let mark = if day.cursor { look.glyphs.cursor } else { " " };
    let mut text = format!("{mark}{}", day_name(day, look.view));
    if day.tone == Tone::Today && width(&text) + width(TODAY) <= cols {
        text.push_str(TODAY);
    }
    let mut style = match day.tone {
        Tone::Today => theme.accent.add_modifier(Modifier::BOLD),
        Tone::Shown => theme.text,
        Tone::Other => theme.muted,
    };
    if day.cursor {
        style = style.patch(theme.selected);
    }
    Line::from(Span::styled(pad(&text, cols), style))
}

/// The day as its line names it: ` 6` or ` 1 Oct` in Month, `MON 6` in Week.
fn day_name(day: &Day, view: GridView) -> String {
    let number = day.date.day();
    match view {
        GridView::Week => {
            let weekday = day.date.strftime("%a").to_string().to_uppercase();
            format!("{weekday} {number}")
        }
        GridView::Month if day.month_name => {
            format!("{number:>2} {}", day.date.strftime("%b"))
        }
        GridView::Month => format!("{number:>2}"),
    }
}

/// An event's lines: one, or in a Week column too narrow for the time, the slot and the time
/// over the summary, which lines up with the summaries of one-line events.
fn event_lines(
    placed: &Placed<'_>,
    cols: usize,
    timed: bool,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    let event = placed.event;
    let slot = look.glyphs.slot(event);
    let mut spans = vec![Span::styled(
        slot,
        Style::default().fg((look.color_of)(event)),
    )];
    let room = cols.saturating_sub(width(slot));
    let summary = |room: usize| {
        let style = if faded(event) {
            look.theme.muted
        } else {
            look.theme.text
        };
        Span::styled(pad(event.summary.get(), room), style)
    };
    let Some(start) = placed.starts_at.map(|at| look.clock.compact_time(at)) else {
        spans.push(summary(room));
        return vec![Line::from(spans)];
    };
    if timed {
        let time = format!("{start} ");
        spans.push(Span::styled(time.clone(), look.theme.muted));
        spans.push(summary(room.saturating_sub(width(&time))));
        return vec![Line::from(spans)];
    }
    if look.view == GridView::Month {
        spans.push(summary(room));
        return vec![Line::from(spans)];
    }
    spans.push(Span::styled(pad(&start, room), look.theme.muted));
    let under = vec![Span::raw(" ".repeat(cols - room)), summary(room)];
    vec![Line::from(spans), Line::from(under)]
}

/// A declined or cancelled event's text is muted.
fn faded(event: &EventSummary) -> bool {
    event.my_response == Response::Declined || event.status == EventStatus::Cancelled
}
