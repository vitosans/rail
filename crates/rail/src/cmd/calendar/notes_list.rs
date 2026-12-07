//! `rail calendar notes`: the notes of a span of days, kept notes included, by their first lines,
//! under a heading per day as `agenda` prints one. A summary is provider text and a note the
//! user's, so both are escaped before they reach the terminal.

use std::collections::{BTreeMap, HashMap, HashSet};

use color_eyre::eyre::{bail, eyre};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rail_core::daemon::DaemonClient;
use rail_core::ops::op::{CalendarNote, CalendarNotes};
use rail_core::ops::{
    CalendarEventsRequest, CalendarNoteRequest, CalendarNotesRequest, EventNoteLine, NoteBody,
    NoteTarget, NoteWhen, NotesReply,
};
use rail_core::paths::Paths;

use super::notes::{shown_line, today};
use super::read::{
    CLOCK, HEADING, OTHER_DAY_CLOCK, OUT_OF_RANGE, TIME_COLUMN, UNREADABLE_TIME, local_zone,
    summary_text,
};
use crate::cmd::account::{escape_chars, escaped, report};
use crate::cmd::pending::client;
use crate::cmd::text::{escape_field, hides_or_breaks};
use crate::tui::snooze::parse_day;

/// How many days before today `--from` starts when it is not given.
const NOTES_LOOKBACK_DAYS: i64 = 30;
/// The most characters of an event's summary a note's line shows.
const NOTES_SUMMARY_CHARS: usize = 40;
/// The most characters of a note's first line a list shows.
const NOTES_LINE_CHARS: usize = 50;
/// What follows the summary of a kept note, whose event Rail does not have now.
const NOT_IN_RAIL: &str = " (not in Rail now)";
/// The last line of a list the daemon's answer could not hold whole.
const NOTES_TRUNCATED: &str = "(more notes than one answer holds; narrow --days)";
/// The line before the event's note in `show`.
const NOTE_HEADING: &str = "Your note:";

/// `rail calendar notes [--from DAY] [--days N]`: the notes of `days` days from `from` on
/// stdout, or a sentence on stderr when there are none. It reads no calendar list, so it lists
/// day notes and kept notes whatever calendars are on.
///
/// # Errors
/// A refused `--from`, a zone with no IANA name, days past the dates Rail handles, a daemon
/// error, or a day or time the daemon sent that Rail cannot read.
pub async fn notes(paths: &Paths, from: Option<String>, days: u16) -> color_eyre::Result<()> {
    let from = from_day(from.as_deref(), today)?;
    let (zone, time_zone) = local_zone()?;
    let to = (from.checked_add(i64::from(days).days())).map_err(|_| eyre!(OUT_OF_RANGE))?;
    let request = CalendarNotesRequest {
        from: from.to_string(),
        to: to.to_string(),
        time_zone,
    };
    let client = client(paths).await?;
    let reply = client.call::<CalendarNotes>(&request).await;
    let lines = notes_lines(&reply.map_err(report)?, from, &zone)?;
    if lines.is_empty() {
        eprintln!("{}", no_notes_line(from, to)?);
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// The notes of `agenda`'s span: the same days, in the same zone.
///
/// # Errors
/// A daemon error, or a day the daemon sent that Rail cannot read.
pub(super) async fn agenda_notes(
    client: &DaemonClient,
    span: &CalendarEventsRequest,
) -> color_eyre::Result<AgendaNotes> {
    let request = CalendarNotesRequest {
        from: span.from.clone(),
        to: span.to.clone(),
        time_zone: span.time_zone.clone(),
    };
    let reply = client.call::<CalendarNotes>(&request).await;
    AgendaNotes::of(&reply.map_err(report)?)
}

/// The note of the event `id`, for `show`.
///
/// # Errors
/// A daemon error.
pub(super) async fn event_note(
    client: &DaemonClient,
    id: i64,
) -> color_eyre::Result<Option<NoteBody>> {
    let request = CalendarNoteRequest {
        target: NoteTarget::Event { id },
    };
    let reply = client.call::<CalendarNote>(&request).await;
    Ok(reply.map_err(report)?.note)
}

/// `--from` read: a day as the go-to prompt reads one (a day without a year is the next one), or
/// `NOTES_LOOKBACK_DAYS` before today when it is not given.
///
/// # Errors
/// `today`'s error, text that is not a day (quoted escaped), or a day past jiff's range.
pub(super) fn from_day(
    text: Option<&str>,
    today: impl FnOnce() -> color_eyre::Result<Date>,
) -> color_eyre::Result<Date> {
    let today = today()?;
    let Some(text) = text else {
        let back = today.checked_sub(NOTES_LOOKBACK_DAYS.days());
        return back.map_err(|_| eyre!(OUT_OF_RANGE));
    };
    match parse_day(text, today) {
        Some(day) => Ok(day),
        None => bail!("not a day: {}", escaped(text)),
    }
}

/// The list: a heading per day that has notes, in day order; under it the day's note, then its
/// event notes in the reply's order; then a line when the reply was truncated. Empty exactly when
/// the reply holds no note and is not truncated. A note is under the local day its event starts
/// on, or under `from` when that is earlier. No note falls on or after the span's end: the daemon
/// returns an event's note when the event meets the span, and a kept note when it starts in it.
///
/// # Errors
/// A day or time the daemon sent that Rail cannot read.
pub(super) fn notes_lines(
    reply: &NotesReply,
    from: Date,
    zone: &TimeZone,
) -> color_eyre::Result<Vec<String>> {
    let mut by_day: BTreeMap<Date, Vec<String>> = BTreeMap::new();
    for note in &reply.days {
        let line = first_line_text(&note.first_line, note.more);
        let line = format!("  {:<TIME_COLUMN$}  {line}", "note");
        by_day.entry(day_of(&note.day)?).or_default().push(line);
    }
    for note in &reply.events {
        let (day, line) = event_note_line(note, from, zone)?;
        by_day.entry(day).or_default().push(line);
    }
    let mut lines = Vec::new();
    for (day, notes) in by_day {
        lines.push(day.strftime(HEADING).to_string());
        lines.extend(notes);
    }
    lines.extend(reply.truncated.then(|| NOTES_TRUNCATED.to_string()));
    Ok(lines)
}

/// The day an event note is listed under, and its line:
/// `  08:30        <summary>[ (not in Rail now)]  <first line>  #812` (or `k5` for a kept note).
fn event_note_line(
    note: &EventNoteLine,
    from: Date,
    zone: &TimeZone,
) -> color_eyre::Result<(Date, String)> {
    let (starts_on, local) = match &note.when {
        NoteWhen::AllDay { start_date } => (day_of(start_date)?, None),
        NoteWhen::Timed { starts_at } => {
            let instant = Timestamp::from_second(*starts_at).map_err(|_| eyre!(UNREADABLE_TIME))?;
            let local = instant.to_zoned_datetime(zone.clone());
            (local.date(), Some(local))
        }
    };
    let day = starts_on.max(from);
    let time = local.map_or_else(
        || "all day".to_string(),
        |local| {
            let format = if day == starts_on {
                CLOCK
            } else {
                OTHER_DAY_CLOCK
            };
            local.strftime(format).to_string()
        },
    );
    let mut summary = summary_text(&note.summary, NOTES_SUMMARY_CHARS);
    if note.event_id.is_none() {
        summary.push_str(NOT_IN_RAIL);
    }
    let first = first_line_text(&note.first_line, note.more);
    let id = (note.event_id).map_or_else(|| format!("k{}", note.note_id), |id| format!("#{id}"));
    let line = format!("  {time:<TIME_COLUMN$}  {summary}  {first}  {id}");
    Ok((day, line))
}

/// A `YYYY-MM-DD` the daemon sent.
fn day_of(text: &str) -> color_eyre::Result<Date> {
    text.parse().map_err(|_| eyre!(UNREADABLE_TIME))
}

/// A note's first line as a list shows it: escaped as a one-line field is and cut to
/// `NOTES_LINE_CHARS` with `…`, then ` …` when `more` says more follows and the cut has not
/// already said so.
pub(super) fn first_line_text(line: &str, more: bool) -> String {
    let shown = escape_field(line, NOTES_LINE_CHARS);
    let cut = escape_chars(line, hides_or_breaks).chars().count() > NOTES_LINE_CHARS;
    if more && !cut {
        format!("{shown} …")
    } else {
        shown
    }
}

/// What `notes` says on stderr when the span from `from` up to `to` has no note:
/// `No notes from Thu 2026-10-08 to Sun 2026-12-06.`, naming the span's last day.
///
/// # Errors
/// A `to` with no day before it.
pub(super) fn no_notes_line(from: Date, to: Date) -> color_eyre::Result<String> {
    let last = to.yesterday().map_err(|_| eyre!(OUT_OF_RANGE))?;
    Ok(format!(
        "No notes from {} to {}.",
        from.strftime(HEADING),
        last.strftime(HEADING)
    ))
}

/// What `agenda` shows of its span's notes: each day's note by its first line, the events that
/// have a note, and whether the reply was truncated. `default()` is no notes. A kept note has no
/// event in the agenda, so it shows nothing there; `notes` lists it. No `Debug`: it holds note
/// text.
#[derive(Default)]
pub(super) struct AgendaNotes {
    days: HashMap<Date, String>,
    events: HashSet<i64>,
    truncated: bool,
}

impl AgendaNotes {
    /// The notes of `reply`.
    ///
    /// # Errors
    /// A day the daemon sent that Rail cannot read.
    pub(super) fn of(reply: &NotesReply) -> color_eyre::Result<Self> {
        let days = (reply.days.iter())
            .map(|note| {
                Ok((
                    day_of(&note.day)?,
                    first_line_text(&note.first_line, note.more),
                ))
            })
            .collect::<color_eyre::Result<_>>()?;
        let events = (reply.events.iter()).filter_map(|note| note.event_id);
        Ok(Self {
            days,
            events: events.collect(),
            truncated: reply.truncated,
        })
    }

    /// `  note: <first line>` for `day`'s note, when it has one.
    pub(super) fn day_line(&self, day: Date) -> Option<String> {
        self.days.get(&day).map(|line| format!("  note: {line}"))
    }

    /// Whether the event `id` has a note.
    pub(super) fn has_note(&self, id: i64) -> bool {
        self.events.contains(&id)
    }

    /// The last line of an agenda whose notes the daemon's answer could not hold whole.
    pub(super) fn truncated_line(&self) -> Option<String> {
        self.truncated.then(|| NOTES_TRUNCATED.to_string())
    }
}

/// `show`'s `lines` with the event's note before their last two, the empty line and `#id`: an
/// empty line, `Your note:`, then the note line by line, escaped for reading as `shown_line`
/// escapes a line, a tab kept, and nothing cut. No note leaves the lines as they are.
pub(super) fn with_note(lines: Vec<String>, note: Option<&NoteBody>) -> Vec<String> {
    let Some(note) = note else {
        return lines;
    };
    let (head, tail) = lines.split_at(lines.len().saturating_sub(2));
    let block = [String::new(), NOTE_HEADING.to_string()];
    let text = note.text.split('\n').map(shown_line);
    (head.iter().cloned())
        .chain(block)
        .chain(text)
        .chain(tail.iter().cloned())
        .collect()
}

#[cfg(test)]
#[path = "notes_list_tests.rs"]
mod tests;
