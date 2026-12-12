//! The scripted daemon's side of the notes reads and saves, for tests.

use std::collections::VecDeque;

use jiff::civil::Date;
use rail_core::ops::notes::digest;
use rail_core::ops::{
    CalendarNoteRequest, CalendarNotesRequest, NoteBase, NoteBody, NoteSetOutcome, NoteSetReply,
    NoteSetRequest, NoteTarget, NotesReply, OpError,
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

/// One `calendar.note.set` the scripted daemon was asked for, request `id`: its text's length,
/// never the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeNoteSet {
    pub id: u64,
    pub target: NoteTarget,
    pub text_len: usize,
    pub base: NoteBase,
}

/// What the scripted daemon's notes reads and saves answer once a test sets it.
#[derive(Default)]
pub struct FakeNoteAnswers {
    notes: Option<NotesReply>,
    notes_failure: Option<OpError>,
    note: Option<NoteBody>,
    note_failure: Option<OpError>,
    sets: Vec<FakeNoteSet>,
    set_answers: VecDeque<Result<NoteSetReply, OpError>>,
    sets_held: bool,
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

    /// The next `calendar.note.set` not held answers `answer`, after those queued before it.
    /// With none queued a save answers `Saved` with its text's digest, and an empty text
    /// `Removed`.
    pub fn note_set_answer(&self, answer: Result<NoteSetReply, OpError>) {
        self.note_answers
            .lock()
            .unwrap()
            .set_answers
            .push_back(answer);
    }

    /// Every later `calendar.note.set` is recorded and left unanswered; reads are not held.
    pub fn hold_note_set(&self) {
        self.note_answers.lock().unwrap().sets_held = true;
    }

    /// The `calendar.note.set` requests, oldest first.
    pub fn note_sets(&self) -> Vec<FakeNoteSet> {
        self.note_answers.lock().unwrap().sets.clone()
    }

    pub(super) fn note_set(&self, sink: &TaskSink, id: u64, request: NoteSetRequest) {
        let NoteSetRequest { target, text, base } = request;
        let text_len = text.len();
        let mut answers = self.note_answers.lock().unwrap();
        answers.sets.push(FakeNoteSet {
            id,
            target,
            text_len,
            base,
        });
        if answers.sets_held {
            return;
        }
        let outcome = match text.as_str() {
            "" => NoteSetOutcome::Removed,
            saved => NoteSetOutcome::Saved {
                digest: digest(saved),
            },
        };
        let result = (answers.set_answers.pop_front()).unwrap_or(Ok(NoteSetReply { outcome }));
        drop(answers);
        send(
            sink,
            CalendarEvent::Notes(NoteEvent::NoteSet { id, result }),
        );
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
