//! The inspector's day list: the cursor's day as a heading, then its rows (`note_rows.rs`): its
//! note, a row per event in the order `calendar.events` gives (`place.rs`) and its kept notes. An
//! event's row is the cursor mark on the chosen event, the slot, the note mark when the event has
//! a note, the event's range on the day, its summary and its location, padded to the list's width.
//! The range drops when the summary would keep fewer than `MIN_SUMMARY_COLS`, and the location is
//! cut before the summary. A failed notes read, then a day not synced, says so under the heading;
//! a day with no events says why under its rows. The rows scroll to keep the chosen one in view.
//! Every provider string is escaped by `fit` and `pad`.

use jiff::civil::Date;
use rail_core::ops::{EventSummary, EventWhen};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::cell::{Look, faded};
use super::details::NO_TITLE;
use super::layout::MIN_SUMMARY_COLS;
use super::note_rows::{DayNotes, list_line, list_rows};
use super::read::RangeRead;
use crate::tui::clock::Clock;
use crate::tui::text::{fit, pad, width};

/// What follows the heading's day on today.
const TODAY: &str = ", TODAY";
/// What a day with no window holding it says under its heading.
pub(super) const NOT_SYNCED: &str = "Rail has not synced this day.";
/// What a list says first while the shown range's last notes read failed.
pub(super) const NOTES_NOT_READ_LINE: &str = "Notes not read.";
/// What a day with no rows says, by where the range's read stands.
const READING: &str = "Reading…";
const NOT_READ: &str = "Not read.";
const NO_EVENTS: &str = "No events.";
/// The range of an all-day event, and of a timed one that covers the whole day.
pub(super) const ALL_DAY: &str = "all day";
/// The hyphen between a range's two times.
const HYPHEN_COLS: usize = 1;
/// The spaces on each side of a range.
const RANGE_GAPS: usize = 2;

/// What the day list is drawn from.
pub(super) struct DayList<'a> {
    pub(super) day: Date,
    pub(super) today: bool,
    pub(super) synced: bool,
    /// The day's events, in the order `calendar.events` gives.
    pub(super) events: &'a [&'a EventSummary],
    /// Where the shown range's read stands: an empty day says it.
    pub(super) read: RangeRead,
    pub(super) chosen: Option<i64>,
    /// The inspector has focus: the chosen row is `selected`, else `accent`.
    pub(super) focused: bool,
    /// The key that adds an event, while `calendar.new` has one: an empty day read names it.
    pub(super) new_key: Option<String>,
    /// The day's notes, drawn as rows among its events and as the note column.
    pub(super) notes: DayNotes<'a>,
}

/// The list in `cols` × `rows`: at most `rows` lines, each row `cols` wide.
pub(super) fn day_list(
    list: &DayList<'_>,
    cols: u16,
    rows: u16,
    look: &Look<'_>,
) -> Vec<Line<'static>> {
    let (cols, rows) = (usize::from(cols), usize::from(rows));
    let mut lines = vec![heading(list, cols, look)];
    lines.extend(notices(list, cols, look));
    let room = rows.saturating_sub(lines.len());
    let shown = list_rows(list.events, &list.notes, list.day, look.clock.zone());
    let chosen = shown.iter().position(|row| row.is_chosen(list.chosen));
    let drawn = shown.iter().skip(first_shown(chosen, room)).take(room);
    lines.extend(drawn.map(|row| list_line(row, list, cols, look)));
    if list.events.is_empty() {
        lines.push(note(&empty_text(list), cols, look));
    }
    lines.truncate(rows);
    lines
}

/// What a list says over its rows: `Notes not read.` while the shown range's last notes read
/// failed, then that the day is not synced.
pub(super) fn notices(list: &DayList<'_>, cols: usize, look: &Look<'_>) -> Vec<Line<'static>> {
    let not_read = list.notes.not_read.then_some(NOTES_NOT_READ_LINE);
    let not_synced = (!list.synced).then_some(NOT_SYNCED);
    let said = not_read.into_iter().chain(not_synced);
    said.map(|text| note(text, cols, look)).collect()
}

/// The first of a list's rows to show in `room` rows: the top, unless the `chosen` row would be
/// below the room, and then the row that puts it on the last line.
pub(super) fn first_shown(chosen: Option<usize>, room: usize) -> usize {
    chosen.map_or(0, |at| (at + 1).saturating_sub(room))
}

/// The range's state as an empty day says it.
pub(super) fn empty_note(read: RangeRead) -> &'static str {
    match read {
        RangeRead::Reading => READING,
        RangeRead::NotRead => NOT_READ,
        RangeRead::Read => NO_EVENTS,
    }
}

/// What an empty day says: why it is empty and, once read, the key that adds an event while
/// `calendar.new` has one.
pub(super) fn empty_text(list: &DayList<'_>) -> String {
    match (list.read, &list.new_key) {
        (RangeRead::Read, Some(key)) => format!("{NO_EVENTS} {key} adds one."),
        (read, _) => empty_note(read).to_string(),
    }
}

/// `WED 8 OCT`, and `, TODAY` on today, in muted bold.
pub(super) fn heading(list: &DayList<'_>, cols: usize, look: &Look<'_>) -> Line<'static> {
    let mut text = list.day.strftime("%a %-d %b").to_string().to_uppercase();
    if list.today {
        text.push_str(TODAY);
    }
    let style = look.theme.muted.add_modifier(Modifier::BOLD);
    Line::from(Span::styled(pad(&text, cols), style))
}

/// A muted line of `text`, `cols` wide.
pub(super) fn note(text: &str, cols: usize, look: &Look<'_>) -> Line<'static> {
    Line::from(Span::styled(pad(text, cols), look.theme.muted))
}

/// Whether a range shows in the `left` columns after a row's mark and slot: it does while the
/// summary keeps `MIN_SUMMARY_COLS`.
pub(super) fn shows_range(left: usize, clock: &Clock) -> bool {
    left >= RANGE_GAPS + range_cols(clock) + MIN_SUMMARY_COLS
}

/// The range column: `range` between spaces while it shows in the `left` columns, else a space.
/// It uses up its columns.
pub(super) fn lead(range: &str, left: &mut usize, clock: &Clock) -> String {
    if shows_range(*left, clock) {
        let range = pad(range, range_cols(clock));
        take(&format!(" {range} "), left)
    } else {
        take(" ", left)
    }
}

/// One event's row: the mark, the slot, the note mark when the event has a note, the range while
/// the summary keeps `MIN_SUMMARY_COLS`, the summary, then the location in what is left.
pub(super) fn event_row(
    event: &EventSummary,
    list: &DayList<'_>,
    cols: usize,
    look: &Look<'_>,
) -> Line<'static> {
    let chosen = list.chosen == Some(event.id);
    let styles = row_styles(event, chosen, list.focused, look);
    let mut left = cols;
    let mark = take(if chosen { look.glyphs.cursor } else { " " }, &mut left);
    let slot = take(look.glyphs.slot(event), &mut left);
    let noted = (list.notes.noted).is_some_and(|ids| ids.contains(&event.id));
    let note = take(if noted { look.glyphs.note } else { " " }, &mut left);
    let lead = lead(&range(event, list.day, look.clock), &mut left, look.clock);
    let summary = take(titled(event.summary.get()), &mut left);
    let place = location_of(event).map_or_else(String::new, |at| format!(" ({at})"));
    let texts = [mark, slot, note, lead, summary, pad(&place, left)];
    let spans = texts.into_iter().zip(styles);
    Line::from(
        spans
            .map(|(text, style)| Span::styled(text, style))
            .collect::<Vec<_>>(),
    )
}

/// The location, unless it is absent or blank.
fn location_of(event: &EventSummary) -> Option<&str> {
    let location = event.location.as_ref()?.get().as_str();
    (!location.trim().is_empty()).then_some(location)
}

/// `text` fitted to the `left` columns, which it then uses up.
pub(super) fn take(text: &str, left: &mut usize) -> String {
    let shown = fit(text, *left);
    *left -= width(&shown);
    shown
}

/// A summary, `(no title)` when it is blank.
pub(super) fn titled(summary: &str) -> &str {
    if summary.trim().is_empty() {
        NO_TITLE
    } else {
        summary
    }
}

/// The styles of a row's mark, slot, note mark, range, summary and location. With focus the
/// chosen row is `selected` throughout; without it, `accent` with the slot keeping its colour,
/// as mail's sidebar keeps a badge's. The note mark is `accent` off the chosen row.
fn row_styles(event: &EventSummary, chosen: bool, focused: bool, look: &Look<'_>) -> [Style; 6] {
    let theme = look.theme;
    let color = (look.color_of)(event);
    match (chosen, focused) {
        (true, true) => [theme.selected; 6],
        (true, false) => {
            let accent = theme.accent;
            [accent, accent.fg(color), accent, accent, accent, accent]
        }
        (false, _) => {
            let summary = if faded(event) {
                theme.muted
            } else {
                theme.text
            };
            let slot = Style::default().fg(color);
            let (text, muted) = (theme.text, theme.muted);
            [text, slot, theme.accent, muted, summary, muted]
        }
    }
}

/// The columns a range takes at most, 11 in 24h and 13 in 12h: two times and the hyphen between
/// them. It follows the clock's time format, so it is a function here and not one of
/// `layout.rs`'s sizes, which depend on the area only.
pub(super) fn range_cols(clock: &Clock) -> usize {
    2 * clock.compact_cols() + HYPHEN_COLS
}

/// `09:00-09:15`: two instants in the clock's zone. In 12h the first keeps its pad, so that the
/// hyphens line up.
pub(super) fn times(from: i64, to: i64, clock: &Clock) -> String {
    let to = clock.compact_time(to);
    format!("{}-{}", clock.compact_time(from), to.trim_start())
}

/// `event`'s range on `day`, in the clock's zone: `09:00-09:15` when it starts and ends on the
/// day (an end at midnight closes it), `from 22:00` or `to 01:00` when it runs on past or in
/// from another day, and `all day` for an all-day event or one that covers the day. In 12h the
/// first time keeps its pad, so that the hyphens line up.
fn range(event: &EventSummary, day: Date, clock: &Clock) -> String {
    let EventWhen::Timed {
        starts_at, ends_at, ..
    } = &event.when
    else {
        return ALL_DAY.to_string();
    };
    let zone = clock.zone();
    let start_of = |day: Date| {
        let zoned = day.to_zoned_datetime(zone.clone()).ok()?;
        Some(zoned.timestamp().as_second())
    };
    let (Some(from), Some(to)) = (start_of(day), day.tomorrow().ok().and_then(start_of)) else {
        return ALL_DAY.to_string();
    };
    if *starts_at <= from && *ends_at >= to {
        return ALL_DAY.to_string();
    }
    let time = |at: i64| clock.compact_time(at);
    match (*starts_at >= from, *ends_at <= to) {
        (true, true) => times(*starts_at, *ends_at, clock),
        (true, false) => format!("from {}", time(*starts_at).trim_start()),
        (false, true) => format!("to {}", time(*ends_at).trim_start()),
        (false, false) => ALL_DAY.to_string(),
    }
}
