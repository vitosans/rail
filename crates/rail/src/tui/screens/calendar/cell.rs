//! One day's cell, a Month cell or a Week column: a day line, then event lines, each padded to
//! the cell's width. The day line is the cursor mark, the day (Month: its number, with the
//! month's name on each 1st and on the grid's first cell; Week: `MON 6`), and `today` while the
//! whole line fits. An event line is the slot, the start time where the cell holds it, and the
//! summary; a Week column too narrow for the time gives a timed event a second line. A day not
//! synced says so on its second line; on overflow the last line becomes `+N more`, and a chosen
//! event it would hide takes the place of the last events above it.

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
    /// The chosen event's id, in the cursor's cell only: its line stands out.
    pub(super) chosen: Option<i64>,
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
    let is_chosen = |placed: &Placed<'_>| day.chosen == Some(placed.event.id);
    let drawn: Vec<Vec<Line<'static>>> = events
        .iter()
        .map(|placed| event_lines(placed, cols, timed, is_chosen(placed), look))
        .collect();
    let sizes: Vec<usize> = drawn.iter().map(Vec::len).collect();
    let room = if sizes.iter().sum::<usize>() > rows {
        rows.saturating_sub(1)
    } else {
        rows
    };
    let shown = shown_events(&sizes, room, events.iter().position(is_chosen));
    let left_out = events.len() - shown.len();
    let kept = drawn.into_iter().enumerate();
    lines.extend(
        kept.filter(|(i, _)| shown.contains(i))
            .flat_map(|(_, event)| event),
    );
    if left_out > 0 && rows > 0 {
        let more = format!("+{left_out} more");
        lines.push(Line::styled(pad(&more, cols), look.theme.muted));
    }
    lines
}

/// The events whose lines fit in `room` rows, by index: as many as fit from the first. A chosen
/// event left out takes the place of the last ones shown when its lines then fit; one with more
/// lines than `room` stays counted in `+N more`.
fn shown_events(sizes: &[usize], room: usize, chosen: Option<usize>) -> Vec<usize> {
    let mut shown = Vec::new();
    let mut used = 0;
    for (i, &size) in sizes.iter().enumerate() {
        if used + size > room {
            break;
        }
        used += size;
        shown.push(i);
    }
    let left_out = chosen.filter(|at| !shown.contains(at));
    let Some((at, size)) = left_out.and_then(|at| Some((at, *sizes.get(at)?))) else {
        return shown;
    };
    if size > room {
        return shown;
    }
    while used + size > room {
        let Some(last) = shown.pop() else {
            break;
        };
        used -= sizes.get(last).copied().unwrap_or_default();
    }
    shown.push(at);
    shown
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
/// over the summary, which lines up with the summaries of one-line events. The `chosen` event's
/// summary, and in the two-line form its time too, is accent and bold; its slot keeps its colour.
fn event_lines(
    placed: &Placed<'_>,
    cols: usize,
    timed: bool,
    chosen: bool,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    let event = placed.event;
    let slot = look.glyphs.slot(event);
    let mut spans = vec![Span::styled(
        slot,
        Style::default().fg((look.color_of)(event)),
    )];
    let room = cols.saturating_sub(width(slot));
    let picked = look.theme.accent.add_modifier(Modifier::BOLD);
    let summary = |room: usize| {
        let style = if chosen {
            picked
        } else if faded(event) {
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
    let time_style = if chosen { picked } else { look.theme.muted };
    spans.push(Span::styled(pad(&start, room), time_style));
    let under = vec![Span::raw(" ".repeat(cols - room)), summary(room)];
    vec![Line::from(spans), Line::from(under)]
}

/// A declined or cancelled event's text is muted.
pub(super) fn faded(event: &EventSummary) -> bool {
    event.my_response == Response::Declined || event.status == EventStatus::Cancelled
}
