//! The notes' reads: one note by its day, its id or its event, and the notes of a span. The
//! rows carry note text, so their `Debug` prints lengths.

use std::fmt;

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::calendar_view::{date_in, instant_in};
use super::notes::{NoteStart, StoredNote};
use super::outbox::json;
use super::{Store, StoreError};
use crate::ops::EventSpan;

/// The notes of a span (`Store::notes_in`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotesRows {
    /// By day.
    pub days: Vec<DayNoteRow>,
    /// By note id.
    pub events: Vec<EventNoteRow>,
}

/// A day's note.
#[derive(Clone, PartialEq, Eq)]
pub struct DayNoteRow {
    /// `YYYY-MM-DD`.
    pub day: String,
    pub body: String,
}

/// An event's note, with the note's copies of its event.
#[derive(Clone, PartialEq, Eq)]
pub struct EventNoteRow {
    pub note_id: i64,
    /// The stored event's id when it is readable and meets the span; `None` for a kept note.
    pub event_id: Option<i64>,
    /// The account's name.
    pub account: String,
    pub summary: String,
    pub start: NoteStart,
    pub body: String,
}

impl fmt::Debug for DayNoteRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DayNoteRow")
            .field("day", &self.day)
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl fmt::Debug for EventNoteRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventNoteRow")
            .field("note_id", &self.note_id)
            .field("event_id", &self.event_id)
            .field("account_len", &self.account.len())
            .field("summary_len", &self.summary.len())
            .field("start", &self.start)
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl Store {
    /// The note of `day` (`YYYY-MM-DD`), or `None`.
    ///
    /// # Errors
    /// The store could not be read.
    pub fn day_note(&self, day: &str) -> Result<Option<StoredNote>, StoreError> {
        day_note_in(&self.conn, day)
    }

    /// The event note `note_id`, whatever its event's state, or `None`.
    ///
    /// # Errors
    /// The store could not be read.
    pub fn event_note(&self, note_id: i64) -> Result<Option<StoredNote>, StoreError> {
        event_note_in(&self.conn, note_id)
    }

    /// The note of the stored event `event_id`, matched on its account, calendar and event
    /// remote ids, or `None`.
    ///
    /// # Errors
    /// The store could not be read.
    pub fn note_of_event(&self, event_id: i64) -> Result<Option<StoredNote>, StoreError> {
        note_of_event_in(&self.conn, event_id)
    }

    /// The notes of `span`: the day notes of its days, by day, and by note id the event notes
    /// whose event, stored in one of the `readable` calendars, meets the span as
    /// `events_overlapping` has it (with `event_id` set), or else whose copied start is in the
    /// span (a kept note, with `event_id` `None`). The summary and start always come from the
    /// note's copies.
    ///
    /// Notes are matched with the stored events, not with the changes still queued for them: an
    /// event moved by a queued change keeps its note at the stored time until the change is
    /// sent.
    ///
    /// # Errors
    /// The store could not be read, or holds a start this build cannot read.
    pub fn notes_in(&self, span: &EventSpan, readable: &[i64]) -> Result<NotesRows, StoreError> {
        let (from, to) = span.instants();
        Ok(NotesRows {
            days: day_notes_between(&self.conn, span.from, span.to)?,
            events: event_notes_meeting(&self.conn, (from, to), (span.from, span.to), readable)?,
        })
    }
}

pub(super) fn day_note_in(conn: &Connection, day: &str) -> Result<Option<StoredNote>, StoreError> {
    let sql = "SELECT body, updated_at FROM day_notes WHERE day = ?1";
    let note = conn.query_row(sql, [day], |r| {
        Ok(StoredNote {
            note_id: None,
            body: r.get(0)?,
            updated_at: r.get(1)?,
            summary: None,
        })
    });
    Ok(note.optional()?)
}

pub(super) fn event_note_in(
    conn: &Connection,
    note_id: i64,
) -> Result<Option<StoredNote>, StoreError> {
    let sql = "SELECT id, body, updated_at, summary FROM event_notes WHERE id = ?1";
    Ok(conn.query_row(sql, [note_id], read_event_note).optional()?)
}

pub(super) fn note_of_event_in(
    conn: &Connection,
    event_id: i64,
) -> Result<Option<StoredNote>, StoreError> {
    let sql = "SELECT n.id, n.body, n.updated_at, n.summary
               FROM events e JOIN calendars c ON c.id = e.calendar_id
               JOIN event_notes n ON n.account_id = c.account_id
                 AND n.calendar_remote = c.remote_id AND n.event_remote = e.remote_id
               WHERE e.id = ?1";
    Ok(conn
        .query_row(sql, [event_id], read_event_note)
        .optional()?)
}

fn read_event_note(r: &Row<'_>) -> rusqlite::Result<StoredNote> {
    Ok(StoredNote {
        note_id: Some(r.get(0)?),
        body: r.get(1)?,
        updated_at: r.get(2)?,
        summary: Some(r.get(3)?),
    })
}

fn day_notes_between(
    conn: &Connection,
    from: Date,
    to: Date,
) -> Result<Vec<DayNoteRow>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT day, body FROM day_notes WHERE day >= ?1 AND day < ?2 ORDER BY day")?;
    let rows = stmt.query_map(params![from.to_string(), to.to_string()], |r| {
        Ok(DayNoteRow {
            day: r.get(0)?,
            body: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The event's overlap is `events_overlapping`'s; a calendar outside `?5` joins no event, so its
/// notes fall to the copy's start.
const EVENT_NOTES_MEETING: &str = "SELECT n.id, e.id, a.name, n.summary, n.all_day,
       n.starts_at, n.start_date, n.body
     FROM event_notes n
     JOIN accounts a ON a.id = n.account_id
     LEFT JOIN calendars c ON c.account_id = n.account_id AND c.remote_id = n.calendar_remote
       AND c.id IN (SELECT value FROM json_each(?5))
     LEFT JOIN events e ON e.calendar_id = c.id AND e.remote_id = n.event_remote
       AND ((e.all_day = 0 AND e.starts_at < ?2
             AND (e.ends_at > ?1 OR (e.ends_at = e.starts_at AND e.starts_at >= ?1)))
         OR (e.all_day = 1 AND e.start_date < ?4 AND e.end_date > ?3))
     WHERE e.id IS NOT NULL
        OR (n.all_day = 0 AND n.starts_at >= ?1 AND n.starts_at < ?2)
        OR (n.all_day = 1 AND n.start_date >= ?3 AND n.start_date < ?4)
     ORDER BY n.id";

fn event_notes_meeting(
    conn: &Connection,
    (from, to): (Timestamp, Timestamp),
    (from_date, to_date): (Date, Date),
    readable: &[i64],
) -> Result<Vec<EventNoteRow>, StoreError> {
    let mut stmt = conn.prepare(EVENT_NOTES_MEETING)?;
    let rows = stmt.query_map(
        params![
            from.as_second(),
            to.as_second(),
            from_date.to_string(),
            to_date.to_string(),
            json(&readable)
        ],
        |r| {
            let start = if r.get(4)? {
                NoteStart::AllDay(date_in(r, 6)?)
            } else {
                NoteStart::Timed(instant_in(r, 5)?)
            };
            Ok(EventNoteRow {
                note_id: r.get(0)?,
                event_id: r.get(1)?,
                account: r.get(2)?,
                summary: r.get(3)?,
                start,
                body: r.get(7)?,
            })
        },
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}
