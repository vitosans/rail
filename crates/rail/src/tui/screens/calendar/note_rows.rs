//! The shown range's notes as the screen draws them: an index built once per draw from the held
//! reply, and the rows the lists draw from it. A day is marked by its own note, by a note kept
//! from an event no longer in Rail dated that day in the clock's zone, or by a drawn event placed
//! on it that has a note, so each day of a three-day event. An event note whose event is not drawn
//! counts nowhere, and a date jiff cannot read is skipped, as `place.rs` skips an event's.
//!
//! A day's list starts with its own note, `note` in the range column; then come its events, each
//! with the note mark after its slot when it has a note, and the kept notes, muted and marked
//! `(not in Rail now)`: an all-day one after the all-day group, a timed one by its start, after
//! an event that starts with it. A note's first line has its tabs expanded and is escaped.
//!
//! The details show the chosen event's note under `Your note (a edits):`, or with nothing chosen
//! the cursor day's under `Your note for Wed 8 Oct (a edits):`, or `a writes a note for this
//! day.` when it has none, and then its kept notes' first lines; the key is `calendar.note`'s. A
//! note's text is split into lines before each is escaped, so its line breaks stay.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rail_core::ops::{DayNoteLine, EventNoteLine, EventSummary, EventWhen, NoteWhen};
use ratatui::text::{Line, Span};

use super::CalendarScreen;
use super::cell::Look;
use super::day_list::{ALL_DAY, DayList, event_row, lead, take, titled};
use super::details::{DetailLine, title};
use super::note_read::NotesHeld;
use super::place::{Placed, by_day};
use crate::tui::clock::Clock;
use crate::tui::keys::Action;
use crate::tui::text::{escape, expand_tabs, fit, pad, width};

/// A note row's blank cursor and slot columns, where an event row has its own.
const NO_MARK_OR_SLOT: &str = "  ";
/// What the day's own note has in the range column.
const NOTE: &str = "note";
/// What follows a first line with more after it.
const MORE: &str = " …";
/// What follows a kept note's summary.
const NOT_IN_RAIL: &str = " (not in Rail now)";
/// The fewest columns a kept note's summary keeps before it: one character and its `…`.
const MIN_KEPT_SUMMARY_COLS: usize = 2;
/// The chosen event's note block's header, before ` (a edits)` and a colon.
const EVENT_NOTE: &str = "Your note";
/// The cursor day's note block's header, before its day in `NOTE_DAY`, ` (a edits)` and a colon.
const DAY_NOTE: &str = "Your note for";
const NOTE_DAY: &str = "%a %-d %b";
/// What follows `calendar.note`'s key on a day with no note of its own.
const WRITES_ONE: &str = " writes a note for this day.";
/// What a note block says while its note is read, and after the read failed.
const NOTE_READING: &str = "Reading your note…";
const NOTE_NOT_READ: &str = "Could not read your note.";

/// A range of days, its last day excluded.
type Range = (Date, Date);

/// One day's notes as a list draws them; the default has none.
#[derive(Default, Clone, Copy)]
pub(super) struct DayNotes<'a> {
    /// The shown range's last notes read failed: the rows start with `Notes not read.`
    pub(super) not_read: bool,
    /// The day's own note.
    pub(super) day: Option<&'a DayNoteLine>,
    /// The notes kept from the day's events no longer in Rail: all-day ones first, then by start.
    pub(super) kept: &'a [&'a EventNoteLine],
    /// The ids of the events that have a note.
    pub(super) noted: Option<&'a HashSet<i64>>,
}

/// The shown range's notes, by day.
#[derive(Default)]
pub(super) struct NotesIndex<'a> {
    /// The shown range's last notes read failed.
    not_read: bool,
    /// The days' own notes.
    days: BTreeMap<Date, &'a DayNoteLine>,
    /// The kept notes by their local day, all-day ones first, then by start.
    kept: BTreeMap<Date, Vec<&'a EventNoteLine>>,
    /// The ids of the events that have a note.
    noted: HashSet<i64>,
    marked: BTreeSet<Date>,
}

impl<'a> NotesIndex<'a> {
    /// `held`'s notes over `range` (its last day excluded), with `drawn` placed in `zone`.
    fn new(held: &'a NotesHeld, drawn: &[EventSummary], zone: &TimeZone, range: Range) -> Self {
        let reply = &held.reply;
        let days: BTreeMap<Date, &DayNoteLine> = (reply.days.iter())
            .filter_map(|note| Some((note.day.parse().ok()?, note)))
            .collect();
        let mut kept: BTreeMap<Date, Vec<&EventNoteLine>> = BTreeMap::new();
        for note in reply.events.iter().filter(|note| note.event_id.is_none()) {
            if let Some(day) = local_date(&note.when, zone) {
                kept.entry(day).or_default().push(note);
            }
        }
        for notes in kept.values_mut() {
            notes.sort_by_key(|note| kept_order(note));
        }
        let noted: HashSet<i64> = (reply.events.iter())
            .filter_map(|note| note.event_id)
            .collect();
        let mut marked: BTreeSet<Date> = days.keys().chain(kept.keys()).copied().collect();
        marked.extend(noted_days(drawn, &noted, zone, range));
        Self {
            not_read: held.failed,
            days,
            kept,
            noted,
            marked,
        }
    }

    /// Whether `day` carries the note mark.
    pub(super) fn marked(&self, day: Date) -> bool {
        self.marked.contains(&day)
    }

    /// The shown range's last notes read failed.
    pub(super) fn not_read(&self) -> bool {
        self.not_read
    }

    /// Whether `day` has its own note or a kept note, which the lists draw as rows.
    pub(super) fn has_notes(&self, day: Date) -> bool {
        self.days.contains_key(&day) || self.kept.contains_key(&day)
    }

    /// `day`'s notes, as its list draws them.
    pub(super) fn day(&self, day: Date) -> DayNotes<'_> {
        DayNotes {
            not_read: self.not_read,
            day: self.days.get(&day).copied(),
            kept: self.kept.get(&day).map_or(&[], Vec::as_slice),
            noted: Some(&self.noted),
        }
    }
}

/// The days of `range` on which a drawn event with a note is placed.
fn noted_days(
    drawn: &[EventSummary],
    noted: &HashSet<i64>,
    zone: &TimeZone,
    range: Range,
) -> Vec<Date> {
    let (from, to) = range;
    let days = from.until(to).map_or(0, |span| span.get_days());
    let placed = by_day(drawn, zone, from, usize::try_from(days).unwrap_or(0));
    let has_note = |events: &[Placed<'_>]| events.iter().any(|at| noted.contains(&at.event.id));
    (from.series(1.day()).zip(placed))
        .filter_map(|(date, events)| has_note(&events).then_some(date))
        .collect()
}

/// Where a kept note sorts on its day: all-day ones first, then by start, then by note.
fn kept_order(note: &EventNoteLine) -> (bool, i64, i64) {
    match note.when {
        NoteWhen::AllDay { .. } => (false, 0, note.note_id),
        NoteWhen::Timed { starts_at } => (true, starts_at, note.note_id),
    }
}

/// A note's local day: an all-day one's start date, a timed one's start in `zone`.
fn local_date(when: &NoteWhen, zone: &TimeZone) -> Option<Date> {
    match when {
        NoteWhen::AllDay { start_date } => start_date.parse().ok(),
        NoteWhen::Timed { starts_at } => date_of(*starts_at, zone),
    }
}

/// The local day of the instant `at`, Unix seconds, in `zone`.
fn date_of(at: i64, zone: &TimeZone) -> Option<Date> {
    let at = Timestamp::from_second(at).ok()?;
    Some(at.to_zoned_datetime(zone.clone()).date())
}

/// One row of a day's list.
#[derive(Clone, Copy)]
pub(super) enum ListRow<'a> {
    /// The day's own note.
    DayNote(&'a DayNoteLine),
    Event(&'a EventSummary),
    /// A note kept from an event no longer in Rail.
    Kept(&'a EventNoteLine),
}

impl ListRow<'_> {
    /// Where the row sorts among the timed rows on `day`: a timed event's start on its first day,
    /// a timed kept note's start; `None` for the rest.
    pub(super) fn start(&self, day: Date, zone: &TimeZone) -> Option<i64> {
        match self {
            Self::DayNote(_) => None,
            Self::Event(event) => match event.when {
                EventWhen::Timed { starts_at, .. } => {
                    (date_of(starts_at, zone) == Some(day)).then_some(starts_at)
                }
                EventWhen::AllDay { .. } => None,
            },
            Self::Kept(note) => match note.when {
                NoteWhen::Timed { starts_at } => Some(starts_at),
                NoteWhen::AllDay { .. } => None,
            },
        }
    }

    /// Whether the row is the `chosen` event's.
    pub(super) fn is_chosen(&self, chosen: Option<i64>) -> bool {
        matches!(self, Self::Event(event) if chosen == Some(event.id))
    }
}

/// `day`'s rows: its own note, the all-day group and the all-day kept notes after it, then the
/// timed events with the timed kept notes by start, a kept note after an event that starts with
/// it. `events` are in the order `calendar.events` gives.
pub(super) fn list_rows<'a>(
    events: &[&'a EventSummary],
    notes: &DayNotes<'a>,
    day: Date,
    zone: &TimeZone,
) -> Vec<ListRow<'a>> {
    let mut rows: Vec<ListRow<'a>> = notes.day.map(ListRow::DayNote).into_iter().collect();
    let mut kept = notes.kept.iter().map(|note| ListRow::Kept(note)).peekable();
    for event in events {
        let row = ListRow::Event(event);
        if let Some(start) = row.start(day, zone) {
            let before = |note: &ListRow<'_>| note.start(day, zone).is_none_or(|at| at < start);
            while let Some(note) = kept.next_if(before) {
                rows.push(note);
            }
        }
        rows.push(row);
    }
    rows.extend(kept);
    rows
}

/// `row` as a line of `list`, `cols` wide.
pub(super) fn list_line(
    row: &ListRow<'_>,
    list: &DayList<'_>,
    cols: usize,
    look: &Look<'_>,
) -> Line<'static> {
    match row {
        ListRow::DayNote(note) => day_note_row(note, cols, look),
        ListRow::Event(event) => event_row(event, list, cols, look),
        ListRow::Kept(note) => kept_row(note, cols, look),
    }
}

/// `  ✎ note        Bring the budget sheet. …`: the mark in accent, `note` muted in the range
/// column while a range shows, then the first line.
fn day_note_row(note: &DayNoteLine, cols: usize, look: &Look<'_>) -> Line<'static> {
    let theme = look.theme;
    let mut left = cols;
    let blank = take(NO_MARK_OR_SLOT, &mut left);
    let mark = take(look.glyphs.note, &mut left);
    let lead = lead(NOTE, &mut left, look.clock);
    let more = if note.more { MORE } else { "" };
    let first = pad(&format!("{}{more}", expand_tabs(&note.first_line)), left);
    Line::from(vec![
        Span::styled(blank, theme.text),
        Span::styled(mark, theme.accent),
        Span::styled(lead, theme.muted),
        Span::styled(first, theme.text),
    ])
}

/// `  ✎ 11:00       Vendor sync (not in Rail now)`, muted: the summary is cut before the words,
/// which stand alone once it would keep fewer than `MIN_KEPT_SUMMARY_COLS`.
fn kept_row(note: &EventNoteLine, cols: usize, look: &Look<'_>) -> Line<'static> {
    let mut left = cols;
    let blank = take(NO_MARK_OR_SLOT, &mut left);
    let mark = take(look.glyphs.note, &mut left);
    let range = match note.when {
        NoteWhen::Timed { starts_at } => look.clock.compact_time(starts_at),
        NoteWhen::AllDay { .. } => ALL_DAY.to_string(),
    };
    let lead = lead(&range, &mut left, look.clock);
    let words = match left.checked_sub(width(NOT_IN_RAIL)) {
        Some(room) if room >= MIN_KEPT_SUMMARY_COLS => {
            format!("{}{NOT_IN_RAIL}", fit(titled(note.summary.get()), room))
        }
        _ => NOT_IN_RAIL.trim_start().to_string(),
    };
    let text = format!("{blank}{mark}{lead}{}", pad(&words, left));
    Line::from(Span::styled(text, look.theme.muted))
}

/// The details' note as its `calendar.note` read stands.
#[derive(Clone, Copy)]
pub(super) enum DetailNote<'a> {
    Reading,
    Failed,
    /// The note's text, as stored.
    Text(&'a str),
}

/// The chosen event's note as the details show it: its read, and the key that edits notes.
#[derive(Clone)]
pub(super) struct EventNote<'a> {
    pub(super) note: DetailNote<'a>,
    /// `calendar.note`'s first key; `None` when it has none.
    pub(super) key: Option<String>,
}

/// The chosen event's note block: `Your note (a edits):`, then as `note_block` writes it.
pub(super) fn event_note_lines(note: &EventNote<'_>) -> Vec<DetailLine> {
    note_block(&header(EVENT_NOTE, note.key.as_deref()), note.note)
}

/// With nothing chosen, `day`'s note block under `Your note for Wed 8 Oct (a edits):`; with no
/// `note` and `no_note`, `a writes a note for this day.` muted and a blank line, by `key`, which
/// with no key is left out.
pub(super) fn day_block(
    day: Date,
    note: Option<DetailNote<'_>>,
    no_note: bool,
    key: Option<&str>,
) -> Vec<DetailLine> {
    let words = format!("{DAY_NOTE} {}", day.strftime(NOTE_DAY));
    match (note, key) {
        (Some(note), _) => note_block(&header(&words, key), note),
        (None, Some(key)) if no_note => vec![
            DetailLine::muted(&format!("{key}{WRITES_ONE}")),
            DetailLine::plain(String::new()),
        ],
        (None, _) => Vec::new(),
    }
}

/// A note block's header: `words`, then ` (a edits)` by `calendar.note`'s key when it has one,
/// then a colon.
fn header(words: &str, key: Option<&str>) -> String {
    key.map_or_else(
        || format!("{words}:"),
        |key| format!("{words} ({key} edits):"),
    )
}

/// `header`, then the note's lines, split on line breaks before each has its tabs expanded and
/// is escaped, or a muted line while it is read or after its read failed; then a blank line.
fn note_block(header: &str, note: DetailNote<'_>) -> Vec<DetailLine> {
    let mut lines = vec![DetailLine::plain(header.to_string())];
    match note {
        DetailNote::Reading => lines.push(DetailLine::muted(NOTE_READING)),
        DetailNote::Failed => lines.push(DetailLine::muted(NOTE_NOT_READ)),
        DetailNote::Text(text) => {
            let shown = text.split('\n').map(|line| escape(&expand_tabs(line)));
            lines.extend(shown.map(DetailLine::plain));
        }
    }
    lines.push(DetailLine::plain(String::new()));
    lines
}

/// `Vendor sync, 11:00 (not in Rail now):`, the note's first line with ` …` when more follows,
/// and a blank line; the time in the clock's zone and format.
fn kept_block(note: &EventNoteLine, clock: &Clock) -> [DetailLine; 3] {
    let when = match note.when {
        NoteWhen::Timed { starts_at } => clock.compact_time(starts_at).trim_start().to_string(),
        NoteWhen::AllDay { .. } => ALL_DAY.to_string(),
    };
    let header = format!("{}, {when}{NOT_IN_RAIL}:", title(&note.summary));
    let more = if note.more { MORE } else { "" };
    let first = format!("{}{more}", escape(&expand_tabs(&note.first_line)));
    let blank = String::new();
    [header, first, blank].map(DetailLine::plain)
}

impl CalendarScreen {
    /// With nothing chosen, the cursor day's note block, `Your note for Wed 8 Oct (a edits):`
    /// over it, or once the shown range's notes are held, not marked failed, with none of the
    /// day's own, the line that says which key writes one; then the notes kept from its events no
    /// longer in Rail.
    pub(super) fn day_note_lines(&self, notes: &NotesIndex<'_>) -> Vec<DetailLine> {
        let Some(day) = self.cursor() else {
            return Vec::new();
        };
        let held = self.shown_notes().is_some_and(|held| !held.failed);
        let no_note = held && notes.day(day).day.is_none();
        let key = self.note_key();
        let mut lines = day_block(day, self.detail_note(), no_note, key.as_deref());
        let kept = notes.day(day).kept.iter();
        lines.extend(kept.flat_map(|note| kept_block(note, &self.ctx.clock)));
        lines
    }

    /// `calendar.note`'s first key, which the note headers and the no-note line name; `None`
    /// when it has none.
    pub(super) fn note_key(&self) -> Option<String> {
        let keys = self.ctx.keymap.bindings(Action::CalendarNote);
        keys.first().map(ToString::to_string)
    }

    /// Whether Agenda lists `day`: it has events, its own note or a kept note, or it is the
    /// cursor's day while nothing is chosen. Drawing and `h`/`l` both ask this.
    pub(super) fn agenda_lists(&self, day: Date, has_events: bool, notes: &NotesIndex<'_>) -> bool {
        has_events || notes.has_notes(day) || self.cursor_heading() == Some(day)
    }

    /// The day whose Agenda heading holds the cursor: the cursor's, while nothing is chosen.
    pub(super) fn cursor_heading(&self) -> Option<Date> {
        self.cursor().filter(|_| self.choice.id.is_none())
    }

    /// The index of the shown range's notes: empty until they are read.
    pub(super) fn notes_index(&self) -> NotesIndex<'_> {
        let (Some(held), Some(range)) = (self.shown_notes(), self.shown_range()) else {
            return NotesIndex::default();
        };
        let zone = self.ctx.clock.zone();
        NotesIndex::new(held, self.drawn_events(), zone, range)
    }
}
