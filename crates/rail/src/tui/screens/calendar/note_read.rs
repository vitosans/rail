//! Notes behind the grid and the details. `calendar.notes` goes out beside every
//! `calendar.events` read (`read.rs`), for the same days and zone, and `calendar.note` for the
//! details' subject: the chosen event or, with nothing chosen, the cursor's day. Each numbers its
//! own requests, and an answer to any but the newest is dropped; `calendar.note`'s numbers are
//! shared with `a`'s read (`notes.rs`), so each answer finds its own read. A failed notes read keeps the
//! same range's notes, and the bar, the title and the lists say so until the next good reply;
//! marks, rows and details draw only from the notes of the shown range. The notes' text is the
//! user's own: nothing here logs it, and nothing that holds it is `Debug`.

use jiff::civil::Date;
use rail_core::ops::{ErrorCode, NoteBody, NoteTarget, NotesReply, OpError};

use super::CalendarScreen;
use super::note_rows::DetailNote;
use super::read::NOT_READ;
use crate::tui::app::Effect;
use crate::tui::data::NoteEvent;
use crate::tui::screens::mail::status::error_line;

/// What the title adds while the shown range's notes are not read.
const NOTES_NOT_READ: &str = "notes not read";
/// The bar's notice for a failed notes read, before the error's line.
const NOTES_FAILED: &str = "Could not read your notes: ";
/// The bar's notice for a notes reply cut short.
const NOTES_CUT: &str = "Showing some of your notes: more than one answer holds.";
/// The bar's notice for a failed note read, before the error's line.
const NOTE_FAILED: &str = "Could not read your note: ";

/// The notes reads and what they hold.
#[derive(Default)]
pub(super) struct NotesReads {
    /// The last `calendar.notes` request number given: its own counter.
    next: u64,
    /// The newest `calendar.notes` request, while unanswered: an answer to another is stale.
    asked: Option<u64>,
    held: Option<NotesHeld>,
    /// The last `calendar.note` request number given, for the details' read or `a`'s.
    note_next: u64,
    /// The details' `calendar.note`.
    detail: NoteDetail,
}

impl NotesReads {
    /// A new `calendar.note` request number.
    pub(super) fn next_note_id(&mut self) -> u64 {
        self.note_next += 1;
        self.note_next
    }
}

/// The notes of one range, as last read.
pub(super) struct NotesHeld {
    pub(super) range: (Date, Date),
    pub(super) reply: NotesReply,
    /// The last read of this range failed; the reply of the one before stays.
    pub(super) failed: bool,
}

/// Whose note the details show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Subject {
    /// The chosen event's.
    Event(i64),
    /// With nothing chosen, the cursor's day's.
    Day(Date),
}

impl Subject {
    /// What `calendar.note` reads for it.
    pub(super) fn target(self) -> NoteTarget {
        match self {
            Self::Event(id) => NoteTarget::Event { id },
            Self::Day(day) => NoteTarget::Day {
                day: day.to_string(),
            },
        }
    }
}

/// A subject's line in the notes reply: its first line and whether more follows; `None` when
/// it has no note.
type NoteLine = Option<(String, bool)>;

/// `calendar.note` for the details' subject: the newest request and the answer held.
#[derive(Default)]
struct NoteDetail {
    /// The newest request, while unanswered: an answer to another is stale.
    asked: Option<u64>,
    /// The subject last looked at and its line in the notes then: a change reads again.
    key: Option<(Subject, NoteLine)>,
    /// The subject was looked at since it, its line or the last pass changed.
    current: bool,
    /// The subject's note; `None` before an answer, and when there is no such note.
    held: Option<NoteBody>,
    /// The last read failed; a note held from before stays.
    failed: bool,
}

/// No notes, as a span without any gives them.
pub(super) fn no_notes() -> NotesReply {
    NotesReply {
        days: Vec::new(),
        events: Vec::new(),
        truncated: false,
    }
}

impl CalendarScreen {
    /// `calendar.notes` for the shown range in the clock's zone, as `read_range` reads its
    /// events; without a zone name or a range nothing is read.
    pub(super) fn read_notes(&mut self) -> Vec<Effect> {
        let (Some(zone), Some(range)) = (self.zone_name(), self.shown_range()) else {
            return Vec::new();
        };
        let notes = &mut self.notes;
        notes.next += 1;
        notes.asked = Some(notes.next);
        vec![self.ctx.link.notes(notes.next, range, zone)]
    }

    pub(super) fn note_event(&mut self, event: NoteEvent) -> Vec<Effect> {
        match event {
            NoteEvent::Notes { id, range, result } => self.notes_read(id, range, result),
            NoteEvent::Note { id, result } => self.note_answered(id, result),
            NoteEvent::NoteSet { id, result } => self.note_set_answered(id, result),
        }
    }

    /// `calendar.notes`' answer, unless a newer request is out; then the details' note, which
    /// the answer may have given, taken away or changed.
    fn notes_read(
        &mut self,
        id: u64,
        range: (Date, Date),
        result: Result<NotesReply, OpError>,
    ) -> Vec<Effect> {
        if self.notes.asked != Some(id) {
            return Vec::new();
        }
        self.notes.asked = None;
        match result {
            Ok(reply) => self.notes_held(range, reply),
            Err(error) => self.notes_failed(range, &error),
        }
        self.read_note_if_due()
    }

    /// A good reply: the failure's notice goes, and a reply cut short says so.
    fn notes_held(&mut self, range: (Date, Date), reply: NotesReply) {
        let failure = self
            .status
            .notice()
            .filter(|text| text.starts_with(NOTES_FAILED));
        if let Some(text) = failure.map(str::to_string) {
            self.status.dismiss(&text);
        }
        if reply.truncated {
            self.status.notify(NOTES_CUT, self.tick);
        }
        let failed = false;
        self.notes.held = Some(NotesHeld {
            range,
            reply,
            failed,
        });
    }

    /// A failure keeps the same range's notes; a new range holds none.
    fn notes_failed(&mut self, range: (Date, Date), error: &OpError) {
        tracing::warn!(code = ?error.code, "a calendar notes read failed");
        let text = format!("{NOTES_FAILED}{}", error_line(error));
        self.status.error(text, self.ctx.clock.now(), self.tick);
        match &mut self.notes.held {
            Some(held) if held.range == range => held.failed = true,
            _ => {
                let reply = no_notes();
                let failed = true;
                self.notes.held = Some(NotesHeld {
                    range,
                    reply,
                    failed,
                });
            }
        }
    }

    /// The details' `calendar.note` answer, unless a newer request is out. No such note, and a
    /// note whose event the daemon no longer has, leave nothing to show, without a notice.
    pub(super) fn note_read(&mut self, id: u64, result: Result<Option<NoteBody>, OpError>) {
        let detail = &mut self.notes.detail;
        if detail.asked != Some(id) {
            return;
        }
        detail.asked = None;
        match result {
            Ok(note) => (detail.held, detail.failed) = (note, false),
            Err(error) if error.code == ErrorCode::NotFound => {
                (detail.held, detail.failed) = (None, false);
            }
            Err(error) => {
                detail.failed = true;
                tracing::warn!(code = ?error.code, "a calendar note read failed");
                let text = format!("{NOTE_FAILED}{}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }

    /// The shown range's notes: the last reply, when it is for the shown range.
    pub(super) fn shown_notes(&self) -> Option<&NotesHeld> {
        let held = self.notes.held.as_ref()?;
        (Some(held.range) == self.shown_range()).then_some(held)
    }

    /// The shown range's last notes read failed.
    pub(super) fn notes_not_read(&self) -> bool {
        self.shown_notes().is_some_and(|held| held.failed)
    }

    /// What the title adds after the shown range: the events read's note, then `notes not
    /// read` unless that note is `not read`, which then says it alone.
    pub(super) fn title_notes(&self) -> Vec<&'static str> {
        let read = self.read_note();
        let notes = (self.notes_not_read() && read != Some(NOT_READ)).then_some(NOTES_NOT_READ);
        read.into_iter().chain(notes).collect()
    }

    /// The details' subject: the chosen event, else the cursor's day.
    pub(super) fn note_subject(&self) -> Option<Subject> {
        match self.choice.id {
            Some(id) => Some(Subject::Event(id)),
            None => self.cursor().map(Subject::Day),
        }
    }

    /// `subject`'s line in the shown range's notes.
    fn note_line(&self, subject: Subject) -> NoteLine {
        let reply = &self.shown_notes()?.reply;
        let line = |first: &String, more| Some((first.clone(), more));
        match subject {
            Subject::Event(id) => (reply.events.iter())
                .find(|note| note.event_id == Some(id))
                .and_then(|note| line(&note.first_line, note.more)),
            Subject::Day(day) => (reply.days.iter())
                .find(|note| note.day == day.to_string())
                .and_then(|note| line(&note.first_line, note.more)),
        }
    }

    /// `calendar.note` for the details' subject, when the details show over a shown grid and
    /// the shown range's notes are held and give it a note, unless it was looked at since it,
    /// its line in the notes or the last pass changed. A new subject drops the note held for the
    /// one before.
    pub(super) fn read_note_if_due(&mut self) -> Vec<Effect> {
        let Some(subject) = self.note_subject() else {
            return Vec::new();
        };
        if !self.details_show() || !self.grid_shown() || self.shown_notes().is_none() {
            return Vec::new();
        }
        let key = (subject, self.note_line(subject));
        let detail = &mut self.notes.detail;
        if detail.current && detail.key.as_ref() == Some(&key) {
            return Vec::new();
        }
        let has_note = key.1.is_some();
        if !has_note || detail.key.as_ref().map(|(was, _)| *was) != Some(subject) {
            (detail.held, detail.failed, detail.asked) = (None, false, None);
        }
        (detail.key, detail.current) = (Some(key), true);
        if !has_note {
            return Vec::new();
        }
        let id = self.notes.next_note_id();
        self.notes.detail.asked = Some(id);
        vec![self.ctx.link.note(id, subject.target())]
    }

    /// A pass completed: the details' note is read again.
    pub(super) fn note_stale(&mut self) {
        self.notes.detail.current = false;
    }

    /// The details' note while the shown range's notes are held and the subject looked at last is
    /// the subject now and has a note: the note held, else that its read is out, else that it
    /// failed; `None` otherwise, as after `NotFound`. While a new range is read the block waits for
    /// its notes, so a chosen event's `Your note (a edits):` hides while the rest of its details stay.
    pub(super) fn detail_note(&self) -> Option<DetailNote<'_>> {
        self.shown_notes()?;
        let detail = &self.notes.detail;
        let (subject, line) = detail.key.as_ref()?;
        if Some(*subject) != self.note_subject() || line.is_none() {
            return None;
        }
        match (&detail.held, detail.asked, detail.failed) {
            (Some(note), _, _) => Some(DetailNote::Text(&note.text)),
            (None, Some(_), _) => Some(DetailNote::Reading),
            (None, None, true) => Some(DetailNote::Failed),
            (None, None, false) => None,
        }
    }
}
