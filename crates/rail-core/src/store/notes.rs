//! Notes: the user's private text for a day, or for one event occurrence. An event note is
//! keyed by the provider's ids (its account, calendar and event), never by `events.id`, so it
//! outlives every pass that deletes its event and finds the event again when a pass brings it
//! back under a new row id. It keeps copies of the event's summary and start, which two
//! triggers keep current while the event is stored (migration 16), so a note whose event is
//! gone still has a title and a time. Every write runs in one `IMMEDIATE` transaction on the
//! writer's connection (`Store::note_write`).
//!
//! A note's text is private: no type here that carries it derives `Debug`; their own print
//! ids, kinds and lengths.

use std::fmt;

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

pub use super::notes_read::{DayNoteRow, EventNoteRow, NotesRows};
use super::notes_read::{day_note_in, event_note_in, note_of_event_in};
use super::{Store, StoreError};
use crate::ops::NoteBase;
use crate::ops::notes::digest;

/// Which note a write names. The daemon has checked it: a day written `YYYY-MM-DD`, or an
/// event the account can read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteKey {
    /// The note of a day, `YYYY-MM-DD`.
    Day(String),
    /// The note of the stored event with this id; a save creates the note.
    Event(i64),
    /// The event note with this id, whatever its event's state; a write never creates one.
    Note(i64),
}

/// One note write: `text`, already normalised, replaces the note when the note still matches
/// `base`. An empty `text` removes it.
#[derive(Clone, PartialEq, Eq)]
pub struct NoteWrite {
    pub target: NoteKey,
    pub text: String,
    pub base: NoteBase,
}

/// What a note write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteWritten {
    /// The note holds the text, written now or already equal to it; `digest` is its digest.
    Saved { digest: String },
    /// There is no note: removed now, or there was none.
    Removed,
    /// The note no longer matches the base, so nothing was written. The note now; `None` when
    /// it was removed meanwhile.
    Stale(Option<StoredNote>),
    /// `NoteKey::Event` names no stored event.
    EventGone,
    /// `NoteKey::Note` names no note, and the write has text.
    NoteGone,
}

/// One stored note.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredNote {
    /// An event note's id; `None` for a day note.
    pub note_id: Option<i64>,
    pub body: String,
    /// When the note was last written, Unix seconds.
    pub updated_at: i64,
    /// An event note's copy of its event's summary; `None` for a day note.
    pub summary: Option<String>,
}

/// Where a noted event starts, as the note's copy has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteStart {
    Timed(Timestamp),
    AllDay(Date),
}

impl Store {
    /// One note write in one `IMMEDIATE` transaction, so the base check and the write see the
    /// same note; `now` stamps a written note's `updated_at`. In order: an event that is gone
    /// answers `EventGone`; a stored text equal to the new one (no note counts as empty)
    /// answers as if written, with no write; a note id with no note answers `NoteGone`; a base
    /// that still matches writes (an empty text removes); any other answers `Stale`. The
    /// texts are compared exactly as given: the caller has normalised them.
    ///
    /// # Errors
    /// The store could not be read or written; nothing of the write is kept.
    pub fn note_write(&mut self, write: &NoteWrite, now: i64) -> Result<NoteWritten, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let written = write_in(&tx, write, now)?;
        tx.commit()?;
        Ok(written)
    }
}

/// The stored event an event note is keyed by, with what the note copies.
struct EventCopy {
    account_id: i64,
    calendar_remote: String,
    event_remote: String,
    summary: String,
    all_day: bool,
    starts_at: Option<i64>,
    start_date: Option<String>,
}

/// The row a write names, once resolved.
enum Target<'a> {
    Day(&'a str),
    Event(EventCopy),
    Note(i64),
}

fn write_in(tx: &Transaction, write: &NoteWrite, now: i64) -> Result<NoteWritten, StoreError> {
    let (target, stored) = match &write.target {
        NoteKey::Day(day) => (Target::Day(day), day_note_in(tx, day)?),
        NoteKey::Event(id) => {
            let Some(copy) = event_copy(tx, *id)? else {
                return Ok(NoteWritten::EventGone);
            };
            (Target::Event(copy), note_of_event_in(tx, *id)?)
        }
        NoteKey::Note(id) => (Target::Note(*id), event_note_in(tx, *id)?),
    };
    let text = write.text.as_str();
    if stored.as_ref().map_or("", |note| note.body.as_str()) == text {
        return Ok(written(text));
    }
    if matches!(target, Target::Note(_)) && stored.is_none() {
        return Ok(NoteWritten::NoteGone);
    }
    if !base_matches(&write.base, stored.as_ref()) {
        return Ok(NoteWritten::Stale(stored));
    }
    if text.is_empty() {
        remove(tx, &target)?;
    } else {
        save(tx, &target, text, now)?;
    }
    Ok(written(text))
}

/// The answer to a write that left `text` stored: `Removed` for none.
fn written(text: &str) -> NoteWritten {
    if text.is_empty() {
        return NoteWritten::Removed;
    }
    NoteWritten::Saved {
        digest: digest(text),
    }
}

/// Whether the note is still the one the new text was written from.
fn base_matches(base: &NoteBase, stored: Option<&StoredNote>) -> bool {
    match (base, stored) {
        (NoteBase::Any, _) | (NoteBase::Empty, None) => true,
        (NoteBase::Digest { digest: base }, Some(note)) => digest(&note.body) == *base,
        _ => false,
    }
}

fn event_copy(conn: &Connection, event_id: i64) -> Result<Option<EventCopy>, StoreError> {
    let sql = "SELECT c.account_id, c.remote_id, e.remote_id, e.summary, e.all_day, e.starts_at,
                      e.start_date
               FROM events e JOIN calendars c ON c.id = e.calendar_id WHERE e.id = ?1";
    let copy = conn.query_row(sql, [event_id], |r| {
        Ok(EventCopy {
            account_id: r.get(0)?,
            calendar_remote: r.get(1)?,
            event_remote: r.get(2)?,
            summary: r.get(3)?,
            all_day: r.get(4)?,
            starts_at: r.get(5)?,
            start_date: r.get(6)?,
        })
    });
    Ok(copy.optional()?)
}

/// Write an event note with its event's copies, or replace its text and copies.
const UPSERT_EVENT_NOTE: &str = "INSERT INTO event_notes (account_id, calendar_remote,
       event_remote, summary, all_day, starts_at, start_date, body, updated_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
     ON CONFLICT (account_id, calendar_remote, event_remote) DO UPDATE SET
       summary = excluded.summary, all_day = excluded.all_day, starts_at = excluded.starts_at,
       start_date = excluded.start_date, body = excluded.body, updated_at = excluded.updated_at";

fn save(tx: &Transaction, target: &Target, text: &str, now: i64) -> Result<(), StoreError> {
    match target {
        Target::Day(day) => tx.execute(
            "INSERT INTO day_notes (day, body, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (day) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at",
            params![day, text, now],
        )?,
        Target::Event(copy) => tx.execute(
            UPSERT_EVENT_NOTE,
            params![
                copy.account_id,
                copy.calendar_remote,
                copy.event_remote,
                copy.summary,
                copy.all_day,
                copy.starts_at,
                copy.start_date,
                text,
                now
            ],
        )?,
        Target::Note(id) => tx.execute(
            "UPDATE event_notes SET body = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, text, now],
        )?,
    };
    Ok(())
}

fn remove(tx: &Transaction, target: &Target) -> Result<(), StoreError> {
    match target {
        Target::Day(day) => tx.execute("DELETE FROM day_notes WHERE day = ?1", [day])?,
        Target::Event(copy) => tx.execute(
            "DELETE FROM event_notes
             WHERE account_id = ?1 AND calendar_remote = ?2 AND event_remote = ?3",
            params![copy.account_id, copy.calendar_remote, copy.event_remote],
        )?,
        Target::Note(id) => tx.execute("DELETE FROM event_notes WHERE id = ?1", [id])?,
    };
    Ok(())
}

impl fmt::Debug for NoteWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoteWrite")
            .field("target", &self.target)
            .field("text_len", &self.text.len())
            .field("base", &self.base)
            .finish()
    }
}

impl fmt::Debug for StoredNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredNote")
            .field("note_id", &self.note_id)
            .field("body_len", &self.body.len())
            .field("updated_at", &self.updated_at)
            .field("summary_len", &self.summary.as_ref().map(String::len))
            .finish()
    }
}
