//! `z` after a note save: the text the save replaced goes back to the target the save wrote,
//! from the base the save left, so an add is removed and a change or a removal is written back.
//! A kept note's removal offers no `z`, since a save to a kept note by its own id never adds one
//! back. The record's text never reaches a log, an error or a `Debug`.

use std::fmt;
use std::time::Instant;

use rail_core::ops::{
    ErrorCode, NoteBase, NoteSetOutcome, NoteSetReply, NoteTarget, OpError, UNDO_GRACE,
};

use super::CalendarScreen;
use super::notes::Saving;
use crate::tui::app::Effect;
use crate::tui::keys::Action;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;

const UNDONE: &str = "undone";
/// The words for a note that changed or went after the save `z` takes back.
const TOO_LATE: &str = "too late to undo";

/// The newest note save, while `z` can take it back: `restore`, the text it replaced, goes back
/// to `target` from `base`, the note as the save left it.
pub(super) struct NoteRecord {
    target: NoteTarget,
    restore: String,
    base: NoteBase,
    /// When `UNDO_GRACE` of wall time has passed, as for a calendar write.
    pub(super) deadline: Instant,
    /// The tick the undo notice runs out at.
    pub(super) until: usize,
}

impl NoteRecord {
    /// A save to `target` at `tick` that left the note at `base`; `restore` was its text before.
    pub(super) fn new(target: NoteTarget, restore: String, base: NoteBase, tick: usize) -> Self {
        Self {
            target,
            restore,
            base,
            deadline: Instant::now() + UNDO_GRACE,
            until: tick + UNDO_TICKS,
        }
    }
}

/// The target, the old text's length and the base: never the text.
impl fmt::Debug for NoteRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (f.debug_struct("NoteRecord"))
            .field("target", &self.target)
            .field("restore_len", &self.restore.len())
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl CalendarScreen {
    /// `saving`'s notice, `words`, and the record `z` takes back, `restore` and `base` being the
    /// note before and after it. A kept note's removal offers no `z`, and spends any record.
    pub(super) fn remember_note(
        &mut self,
        saving: &Saving,
        words: String,
        restore: String,
        base: NoteBase,
    ) {
        let target = &saving.open.target;
        if saving.text.is_empty() && matches!(target, NoteTarget::Note { .. }) {
            self.answers.last = None;
            self.status.notify(words, self.tick);
            return;
        }
        let key = self.ctx.keymap.label(Action::GlobalUndo);
        let text = format!("{words} · {key} undoes");
        self.status.notify_for(text, self.tick, UNDO_TICKS);
        let record = NoteRecord::new(target.clone(), restore, base, self.tick);
        self.answers.set_note(record);
    }

    /// `z`'s save of the record's old text, numbered as the note saves are.
    pub(super) fn undo_note(&mut self, note: NoteRecord) -> Vec<Effect> {
        let id = self.note_flow.next_save();
        self.note_flow.undoing = Some(id);
        let NoteRecord {
            target,
            restore,
            base,
            ..
        } = note;
        vec![self.ctx.link.note_set(id, target, restore, base)]
    }

    /// `z`'s save answered: undone, and the notes and the details' note read again; too late
    /// when the note changed or went since; else why it failed.
    pub(super) fn note_undone(&mut self, result: Result<NoteSetReply, OpError>) -> Vec<Effect> {
        match result {
            Ok(NoteSetReply {
                outcome: NoteSetOutcome::Saved { .. } | NoteSetOutcome::Removed,
            }) => {
                self.status.notify(UNDONE, self.tick);
                self.note_stale();
                return self.read_notes();
            }
            Ok(NoteSetReply {
                outcome: NoteSetOutcome::Stale { .. },
            }) => self.status.notify(TOO_LATE, self.tick),
            Err(error) if error.code == ErrorCode::NotFound => {
                self.status.notify(TOO_LATE, self.tick);
            }
            Err(error) => {
                tracing::warn!(code = ?error.code, "a note undo failed");
                let text = format!("Could not undo: {}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
            }
        }
        Vec::new()
    }
}
