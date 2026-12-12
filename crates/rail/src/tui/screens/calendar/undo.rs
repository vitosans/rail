//! `z` over the calendar: the newest queued answer or change, while its grace lasts, goes back
//! with `calendar.undo`, and its answer gets mail's words; the newest note save goes back as
//! `note_undo` says. While an answer is still out, `z` waits for its reply. Mail keeps its own
//! record, so each screen's `z` takes back its own.

use std::time::Instant;

use rail_core::ops::{CalendarUndoResponse, OpError, RowToken, UNDO_DOUBT, UNDO_GRACE};

use super::CalendarScreen;
use super::answer::Answers;
use super::note_undo::NoteRecord;
use crate::tui::app::Effect;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;

/// What `z` says with nothing to take back.
const NOTHING_TO_UNDO: &str = "Nothing to undo.";
/// What `z` says from when it takes a write back, or waits to, until the daemon answers.
const UNDOING: &str = "undoing…";

/// What `z` takes back: the newest calendar write, or the newest note save. A newer one of
/// either kind takes its place.
pub(super) enum UndoRecord {
    Write(LastWrite),
    Note(NoteRecord),
}

impl UndoRecord {
    /// When its grace of wall time ends, and the tick its undo notice runs out at.
    fn limits(&self) -> (Instant, usize) {
        match self {
            Self::Write(last) => (last.deadline, last.until),
            Self::Note(note) => (note.deadline, note.until),
        }
    }
}

impl Answers {
    /// A calendar write `z` can take back, in place of any record.
    pub(super) fn set_write(&mut self, last: LastWrite) {
        self.last = Some(UndoRecord::Write(last));
    }

    /// A note save `z` can take back, in place of any record.
    pub(super) fn set_note(&mut self, note: NoteRecord) {
        self.last = Some(UndoRecord::Note(note));
    }

    /// The calendar write `z` would take back; none when the record is a note save's.
    pub(super) fn write_record(&self) -> Option<&LastWrite> {
        match self.last.as_ref()? {
            UndoRecord::Write(last) => Some(last),
            UndoRecord::Note(_) => None,
        }
    }
}

/// The newest queued answer, while `z` can take it back.
pub(super) struct LastWrite {
    /// The rows the daemon queued, each with the token it was queued under.
    pub(super) rows: Vec<RowToken>,
    /// When `UNDO_GRACE` of wall time has passed: ticks stop while the terminal is suspended,
    /// so `until` alone could offer `z` after the answer was sent.
    deadline: Instant,
    /// The tick the undo notice runs out at.
    until: usize,
}

impl LastWrite {
    /// An answer queued as `row`, with `occurrence` too when a series answer also changed the
    /// occurrence shown, at `tick`.
    pub(super) fn new(row: RowToken, occurrence: Option<RowToken>, tick: usize) -> Self {
        Self {
            rows: std::iter::once(row).chain(occurrence).collect(),
            deadline: Instant::now() + UNDO_GRACE,
            until: tick + UNDO_TICKS,
        }
    }
}

impl CalendarScreen {
    /// `z`: while an answer is out, wait for its reply, which takes it back once queued; else
    /// take back the newest queued answer.
    pub(super) fn undo(&mut self) -> Vec<Effect> {
        if self.answers.waiting.is_some() {
            self.answers.undo_wanted = true;
            self.status.notify(UNDOING, self.tick);
            return Vec::new();
        }
        self.take_back()
    }

    /// The newest queued answer back, all its rows in one request, or the newest note save,
    /// while its grace lasts. Either way the record is spent.
    pub(super) fn take_back(&mut self) -> Vec<Effect> {
        let Some(record) = self.answers.last.take() else {
            self.status.notify(NOTHING_TO_UNDO, self.tick);
            return Vec::new();
        };
        let (deadline, until) = record.limits();
        if Instant::now() >= deadline || self.tick >= until {
            self.status.notify("Too late to undo.", self.tick);
            return Vec::new();
        }
        self.status.notify(UNDOING, self.tick);
        match record {
            UndoRecord::Write(last) => vec![self.ctx.link.undo(last.rows)],
            UndoRecord::Note(note) => self.undo_note(note),
        }
    }

    /// `calendar.undo` answered: mail's words for what came back.
    pub(super) fn undone(&mut self, result: Result<CalendarUndoResponse, OpError>) {
        match result {
            Ok(answer) => {
                if !answer.in_doubt.is_empty() {
                    self.status
                        .error(UNDO_DOUBT.to_string(), self.ctx.clock.now(), self.tick);
                }
                let late = !answer.too_late.is_empty();
                let text = match (late, answer.undone.is_empty()) {
                    (true, false) => "undone in part: some were already sent",
                    (true, true) => "too late to undo",
                    (false, _) => "undone",
                };
                self.status.notify(text, self.tick);
            }
            Err(error) => {
                tracing::warn!(code = ?error.code, "a calendar undo request failed");
                let text = format!("Could not undo: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
    }
}

#[cfg(test)]
impl CalendarScreen {
    /// As if the terminal was suspended past the grace: the ticks did not move.
    pub(super) fn pass_undo_deadline(&mut self) {
        match self.answers.last.as_mut() {
            Some(UndoRecord::Write(last)) => last.deadline = Instant::now(),
            Some(UndoRecord::Note(note)) => note.deadline = Instant::now(),
            None => {}
        }
    }
}
