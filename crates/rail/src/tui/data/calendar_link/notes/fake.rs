//! The scripted daemon's side of the notes reads, for tests.

use jiff::civil::Date;
use rail_core::ops::{
    CalendarNoteRequest, CalendarNotesRequest, NoteBody, NoteTarget, NotesReply, OpError,
};

use super::super::{CalendarEvent, send};
use super::NoteEvent;
use crate::tui::app::TaskSink;

/// One notes read the scripted daemon was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeNoteRead {
    /// `calendar.notes` for the days `[range.0, range.1)` in `time_zone`, request `id`.
    Notes {
        id: u64,
        range: (Date, Date),
        time_zone: String,
    },
    /// `calendar.note` for `target`, request `id`.
    Note { id: u64, target: NoteTarget },
}

/// What the scripted daemon's notes reads answer once a test sets it.
#[derive(Default)]
pub struct FakeNoteAnswers {
    notes: Option<NotesReply>,
    notes_failure: Option<OpError>,
    note: Option<NoteBody>,
    note_failure: Option<OpError>,
}

/// The scripted daemon's notes reads: each is recorded in `note_reads`, then left unanswered
/// while reads are held (`hold_reads`), else answered with the set failure, else the set answer:
/// an empty reply and no note until one is set. `fail_reads` does not fail them.
impl super::super::FakeCalendar {
    /// The reply every later `calendar.notes` answers; a set failure is cleared.
    pub fn set_notes(&self, notes: NotesReply) {
        let mut answers = self.note_answers.lock().unwrap();
        answers.notes = Some(notes);
        answers.notes_failure = None;
    }

    /// Every later `calendar.notes` fails with `message`.
    pub fn fail_notes(&self, message: &str) {
        self.note_answers.lock().unwrap().notes_failure = Some(OpError::internal(message));
    }

    /// The note every later `calendar.note` answers; a set failure is cleared.
    pub fn set_note(&self, note: Option<NoteBody>) {
        let mut answers = self.note_answers.lock().unwrap();
        answers.note = note;
        answers.note_failure = None;
    }

    /// Every later `calendar.note` fails with `message`.
    pub fn fail_note(&self, message: &str) {
        self.note_answers.lock().unwrap().note_failure = Some(OpError::internal(message));
    }

    /// Every later `calendar.note` finds no such note, as after its event was removed.
    pub fn missing_note(&self) {
        let error = OpError::not_found("no stored event has that id");
        self.note_answers.lock().unwrap().note_failure = Some(error);
    }

    pub(super) fn notes(
        &self,
        sink: &TaskSink,
        id: u64,
        range: (Date, Date),
        request: CalendarNotesRequest,
    ) {
        let time_zone = request.time_zone;
        let read = FakeNoteRead::Notes {
            id,
            range,
            time_zone,
        };
        self.note_reads.lock().unwrap().push(read);
        if self.reads_held() {
            return;
        }
        let answers = self.note_answers.lock().unwrap();
        let result = match &answers.notes_failure {
            Some(error) => Err(error.clone()),
            None => Ok(answers.notes.clone().unwrap_or_else(|| NotesReply {
                days: Vec::new(),
                events: Vec::new(),
                truncated: false,
            })),
        };
        drop(answers);
        send(
            sink,
            CalendarEvent::Notes(NoteEvent::Notes { id, range, result }),
        );
    }

    pub(super) fn note(&self, sink: &TaskSink, id: u64, request: CalendarNoteRequest) {
        let target = request.target;
        self.note_reads
            .lock()
            .unwrap()
            .push(FakeNoteRead::Note { id, target });
        if self.reads_held() {
            return;
        }
        let answers = self.note_answers.lock().unwrap();
        let result = match &answers.note_failure {
            Some(error) => Err(error.clone()),
            None => Ok(answers.note.clone()),
        };
        drop(answers);
        send(sink, CalendarEvent::Notes(NoteEvent::Note { id, result }));
    }
}
