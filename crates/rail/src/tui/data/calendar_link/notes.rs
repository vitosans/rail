//! The calendar screen's notes through its link: `calendar.notes`, a span's notes by their first
//! lines, and `calendar.note`, one note whole; and the scripted daemon's side of them for tests.
//! Their answers reach the screen as `CalendarEvent::Notes`.

use std::fmt;

use jiff::civil::Date;
use rail_core::ops::op::{CalendarNote, CalendarNotes};
use rail_core::ops::{
    CalendarNoteRequest, CalendarNotesRequest, NoteBody, NoteTarget, NotesReply, OpError,
};

use super::{CalendarEvent, CalendarLink, Link, job, send};
use crate::tui::app::Effect;

#[cfg(test)]
mod fake;
#[cfg(test)]
pub use fake::{FakeNoteAnswers, FakeNoteRead};

/// One notes read answered; `id` is the screen's number for it.
pub enum NoteEvent {
    /// `calendar.notes` for the days `[range.0, range.1)`.
    Notes {
        id: u64,
        range: (Date, Date),
        result: Result<NotesReply, OpError>,
    },
    /// `calendar.note`: the note, or `None` when there is no such note.
    Note {
        id: u64,
        result: Result<Option<NoteBody>, OpError>,
    },
}

/// Names and outcomes only: the notes' text stays out of the log.
impl fmt::Debug for NoteEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, ok) = match self {
            Self::Notes { result, .. } => ("Notes", result.is_ok()),
            Self::Note { result, .. } => ("Note", result.is_ok()),
        };
        f.debug_struct(name).field("ok", &ok).finish()
    }
}

impl CalendarLink {
    /// Read the notes of the local days `[range.0, range.1)` in the zone named `time_zone`, by
    /// their first lines, as request `id`.
    pub fn notes(&self, id: u64, range: (Date, Date), time_zone: String) -> Effect {
        let request = CalendarNotesRequest {
            from: range.0.to_string(),
            to: range.1.to_string(),
            time_zone,
        };
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarNotes>(&request).await;
                let event = NoteEvent::Notes { id, range, result };
                send(&sink, CalendarEvent::Notes(event));
            }),
            #[cfg(test)]
            Link::Fake(fake) => {
                job(move |sink| async move { fake.notes(&sink, id, range, request) })
            }
        }
    }

    /// Read the note `target` names, whole, as request `id`.
    pub fn note(&self, id: u64, target: NoteTarget) -> Effect {
        let request = CalendarNoteRequest { target };
        match self.link.clone() {
            Link::Daemon(connector) => job(move |sink| async move {
                let result = connector.call::<CalendarNote>(&request).await;
                let event = NoteEvent::Note {
                    id,
                    result: result.map(|reply| reply.note),
                };
                send(&sink, CalendarEvent::Notes(event));
            }),
            #[cfg(test)]
            Link::Fake(fake) => job(move |sink| async move { fake.note(&sink, id, request) }),
        }
    }
}
