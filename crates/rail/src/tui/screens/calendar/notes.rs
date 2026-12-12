//! `a` (`calendar.note`): the note of the details' subject, read afresh, in a private file in the
//! editor. The read is numbered with the details' note read, and an answer goes to the read it
//! answers. A later `a`, `n`, `e` or `x`, any other event read, a new choice or cursor day, and
//! hiding the screen drop it; so does a box open when the answer comes, without a notice. The
//! editor's exit goes back to the flow that opened the editor, and what follows it, the boxes
//! and the save, is in `note_answers`. While a save is out, the note, new, edit, delete and
//! answer actions, and a change opened from `:errors`, wait for it. The note's text never reaches
//! a log, an error or a `Debug`; the file's
//! path reaches no log or `Debug`, and only the notice of a text Rail cannot save names it.

use std::fmt;
use std::path::PathBuf;

use jiff::civil::Date;
use rail_core::ops::notes::NOT_SENT_YET;
use rail_core::ops::{NoteBase, NoteBody, NoteTarget, OpError};

use super::details::title;
use super::frame::Body;
use super::note_choice_flow::Offer;
use super::note_read::Subject;
use super::{CalendarScreen, DATE};
use crate::tui::app::Effect;
use crate::tui::keys::Action;
use crate::tui::modals::NoteAnswer;
use crate::tui::note_file::{self, When, leftover, leftover_notice, note_keys};
use crate::tui::screens::mail::status::error_line;
use crate::tui::text::escape;

/// The bar's notice while the note is read.
const READING: &str = "Reading the note…";
/// The bar's notice for a failed read, before the error's line.
const NOT_READ: &str = "Could not read the note: ";
/// The bar's notice for a note file that could not be written, before the system's words.
const NOT_WRITTEN: &str = "Could not write the note file: ";
/// A day of the clock's year, as notices and boxes name it; a day of another year adds it.
const DAY: &str = "%a %-d %b";
/// The bar's notice for a key that waits for the save out.
const SAVE_FIRST: &str = "Finish the note being saved first.";

/// The flow that opened the editor, which gets its exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorFor {
    /// A new or changed event's file.
    Event,
    /// A note's file.
    Note,
}

/// Writing a note: its stage, the number of its last save, and the number `z`'s save of the
/// old text went out under, until it answers.
#[derive(Debug, Default)]
pub(super) struct NoteFlow {
    pub(super) stage: Stage,
    saves: u64,
    pub(super) undoing: Option<u64>,
}

/// The stage and the text's length only: never the text, its label or the file's path.
impl fmt::Debug for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stage::Idle => f.write_str("Idle"),
            Stage::Choosing(offers) => (f.debug_tuple("Choosing"))
                .field(&offers.iter().map(|offer| offer.subject).collect::<Vec<_>>())
                .finish(),
            Stage::Reading { id, subject, .. } => (f.debug_struct("Reading"))
                .field("id", id)
                .field("subject", subject)
                .finish(),
            Stage::Editor(open) => f.debug_tuple("Editor").field(&open.subject).finish(),
            Stage::Asking(open, ask) => (f.debug_tuple("Asking"))
                .field(&open.subject)
                .field(&ask.answer())
                .finish(),
            Stage::Saving(saving) => (f.debug_struct("Saving"))
                .field("id", &saving.id)
                .field("target", &saving.open.target)
                .field("text_len", &saving.text.len())
                .field("base", &saving.base)
                .finish(),
        }
    }
}

/// Where writing a note is.
#[derive(Default)]
pub(super) enum Stage {
    #[default]
    Idle,
    /// The chooser asks which of a day's notes to write; it offered these rows.
    Choosing(Vec<Offer>),
    /// Read number `id` is out for `subject`'s note, named `label` in notices and boxes.
    Reading {
        id: u64,
        subject: When,
        label: String,
    },
    /// The editor has the note's file.
    Editor(Box<Open>),
    /// A box asks what to do with the file's text.
    Asking(Box<Open>, NoteAsk),
    /// A save is out.
    Saving(Box<Saving>),
}

/// A note in its file: whose, the words that name it in notices and boxes (escaped), the note
/// as last read or answered (none for a first or removed note), the target a save writes, and
/// the file.
pub(super) struct Open {
    pub(super) subject: When,
    pub(super) label: String,
    pub(super) stored: Option<NoteBody>,
    pub(super) target: NoteTarget,
    pub(super) path: PathBuf,
}

/// What a note box asks.
pub(super) enum NoteAsk {
    /// Remove note: the note was emptied.
    Remove,
    /// Keep what you wrote?: the editor's exit was a failure.
    Keep,
    /// Edit again?: the file does not read back as a note.
    EditAgain,
    /// The note changed: yes saves `text` over the note as it is now.
    Overwrite { text: String },
    /// The note was removed: yes saves `text` as a new note.
    SaveAsNew { text: String },
}

impl NoteAsk {
    /// The yes its box sends.
    pub(super) fn answer(&self) -> NoteAnswer {
        match self {
            Self::Remove => NoteAnswer::Remove,
            Self::Keep => NoteAnswer::Keep,
            Self::EditAgain => NoteAnswer::EditAgain,
            Self::Overwrite { .. } => NoteAnswer::Overwrite,
            Self::SaveAsNew { .. } => NoteAnswer::SaveAsNew,
        }
    }
}

/// Save number `id`: `text` written to `open`'s target from `base`.
pub(super) struct Saving {
    pub(super) id: u64,
    pub(super) open: Box<Open>,
    pub(super) text: String,
    pub(super) base: NoteBase,
}

impl NoteFlow {
    /// The subject read `id` was for and its label, when it is the read out; any other stage
    /// stays.
    fn take_read(&mut self, id: u64) -> Option<(When, String)> {
        match std::mem::take(&mut self.stage) {
            Stage::Reading {
                id: out,
                subject,
                label,
            } if out == id => Some((subject, label)),
            other => {
                self.stage = other;
                None
            }
        }
    }

    /// The next save's number.
    pub(super) fn next_save(&mut self) -> u64 {
        self.saves += 1;
        self.saves
    }
}

/// Where `subject`'s note file is named from.
pub(super) fn when_of(subject: Subject) -> When {
    match subject {
        Subject::Event(id) => When::Event(id),
        Subject::Day(day) => When::Day(day),
    }
}

/// What `calendar.note` and a save name for `subject`'s note.
pub(super) fn target_of(subject: When) -> NoteTarget {
    match subject {
        When::Day(day) => NoteTarget::Day {
            day: day.to_string(),
        },
        When::Event(id) => NoteTarget::Event { id },
        When::Note(id) => NoteTarget::Note { id },
    }
}

impl CalendarScreen {
    /// `a`: the details' subject's note read afresh, after any read still out is dropped, its
    /// label fixed now; with nothing chosen, a day with kept notes asks first which note. A new
    /// event Rail has not sent yet cannot have a note; a chosen event not shown, while a new
    /// range is read, does nothing, as for `e` and `x`.
    pub(super) fn write_note(&mut self) -> Vec<Effect> {
        self.drop_read();
        let Some(subject) = self.note_subject() else {
            return Vec::new();
        };
        if matches!(subject, Subject::Event(id) if id < 0) {
            return self.refuse(NOT_SENT_YET);
        }
        let label = match subject {
            Subject::Day(day) if self.has_kept(day) => return self.offer_notes(day),
            Subject::Day(day) => self.day_words(day),
            Subject::Event(_) => match self.chosen_event() {
                Some(event) => title(&event.summary),
                None => return Vec::new(),
            },
        };
        self.read_note_afresh(when_of(subject), label)
    }

    /// `subject`'s note read afresh, named `label` in notices and boxes.
    pub(super) fn read_note_afresh(&mut self, subject: When, label: String) -> Vec<Effect> {
        let id = self.notes.next_note_id();
        self.note_flow.stage = Stage::Reading { id, subject, label };
        self.status.notify(READING, self.tick);
        vec![self.ctx.link.note(id, target_of(subject))]
    }

    /// A save is out.
    pub(super) fn saving_note(&self) -> bool {
        matches!(self.note_flow.stage, Stage::Saving(_))
    }

    /// `action` waits for the save out: over the grid, the note, new, edit, delete and answer
    /// actions do while a save is out, matched by action and not by key. Moves, `z` and the rest
    /// do not.
    pub(super) fn holds_for_save(&self, action: Action) -> bool {
        let opens = matches!(
            action,
            Action::CalendarNote
                | Action::CalendarNew
                | Action::CalendarEdit
                | Action::CalendarDelete
                | Action::CalendarAnswer
        );
        opens && self.body() == Body::Events && self.saving_note()
    }

    /// A key that waits for the save out does nothing but say so.
    pub(super) fn finish_save_first(&mut self) -> Vec<Effect> {
        self.refuse(SAVE_FIRST)
    }

    /// The note read still out is dropped, and its notice with it.
    pub(super) fn drop_note_read(&mut self) {
        if matches!(self.note_flow.stage, Stage::Reading { .. }) {
            self.note_flow.stage = Stage::Idle;
            self.status.dismiss(READING);
        }
    }

    /// `calendar.note`'s answer: the details' read's, unless it answers the read `a` sent. That
    /// one's notice goes; a box open over the screen keeps its keys, so the answer is dropped.
    pub(super) fn note_answered(
        &mut self,
        id: u64,
        result: Result<Option<NoteBody>, OpError>,
    ) -> Vec<Effect> {
        let Some((subject, label)) = self.note_flow.take_read(id) else {
            self.note_read(id, result);
            return Vec::new();
        };
        self.status.dismiss(READING);
        if self.modal.is_some() || self.sign_in.is_some() {
            return Vec::new();
        }
        match result {
            Ok(note) => self.open_note(subject, label, note),
            Err(error) => {
                tracing::warn!(code = ?error.code, "a note read for the editor failed");
                let text = format!("{NOT_READ}{}", error_line(&error));
                self.status.error(text, self.ctx.clock.now(), self.tick);
                Vec::new()
            }
        }
    }

    /// The editor on `subject`'s note file, named `label`: a leftover with its notice, else
    /// `note` as read, or an empty file for a first note.
    fn open_note(&mut self, subject: When, label: String, note: Option<NoteBody>) -> Vec<Effect> {
        let dir = self.ctx.paths.notes_dir();
        let keys = note_keys(subject, note.as_ref().and_then(|note| note.note_id));
        let stored = note.as_ref().map(|note| note.text.as_str());
        let path = match leftover(&dir, &keys, stored) {
            Some(found) => {
                if let Some(notice) = leftover_notice(&found) {
                    self.status.notify(notice, self.tick);
                }
                found.into_path()
            }
            None => match note_file::write(&dir, &keys[0], stored.unwrap_or_default()) {
                Ok(path) => path,
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "could not write a note file");
                    let text = format!("{NOT_WRITTEN}{}", escape(&error.to_string()));
                    self.status.error(text, self.ctx.clock.now(), self.tick);
                    return Vec::new();
                }
            },
        };
        let open = Open {
            subject,
            label,
            stored: note,
            target: target_of(subject),
            path,
        };
        self.run_note_editor(Box::new(open))
    }

    /// The editor on `open`'s file, its exit routed back to the note.
    pub(super) fn run_note_editor(&mut self, open: Box<Open>) -> Vec<Effect> {
        let path = open.path.clone();
        self.note_flow.stage = Stage::Editor(open);
        self.editor_for = Some(EditorFor::Note);
        let command = self.ctx.editor.clone();
        vec![Effect::RunEditor { command, path }]
    }

    /// The editor exited, or could not start: the flow that opened it gets the exit. With none
    /// open, the calendar did not ask, and the exit is dropped.
    pub(super) fn editor_exited(&mut self, result: Result<i32, String>) -> Vec<Effect> {
        match self.editor_for.take() {
            Some(EditorFor::Event) => self.editor_done(result),
            Some(EditorFor::Note) => self.note_editor_done(result),
            None => {
                tracing::warn!("an editor exit came with no editor open");
                Vec::new()
            }
        }
    }

    /// The note's editor exited. One that could not run says why, and the file is left alone; a
    /// failed exit asks whether to keep the text; otherwise the file is read back.
    fn note_editor_done(&mut self, result: Result<i32, String>) -> Vec<Effect> {
        let open = match std::mem::take(&mut self.note_flow.stage) {
            Stage::Editor(open) => open,
            other => {
                self.note_flow.stage = other;
                return Vec::new();
            }
        };
        match result {
            Err(why) => {
                drop(open);
                tracing::warn!("the editor could not run");
                self.status
                    .error(escape(&why), self.ctx.clock.now(), self.tick);
                Vec::new()
            }
            Ok(0) => self.note_written(open),
            Ok(code) => {
                self.ask_keep(open, code);
                Vec::new()
            }
        }
    }

    /// `day` as notices and boxes name it: `Wed 8 Oct`, with its year when that is not the
    /// clock's.
    pub(super) fn day_words(&self, day: Date) -> String {
        let this_year = self.ctx.clock.today().map(Date::year) == Some(day.year());
        let format = if this_year { DAY } else { DATE };
        day.strftime(format).to_string()
    }
}
