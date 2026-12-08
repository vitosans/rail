//! A note once its editor exits: the file read back and compared with the note as read, the
//! boxes and their yes and no, the save and its answer. A file is deleted once its text is saved
//! or given up. A text the user keeps waits in it for the next `a`; before the Changed or Removed
//! box asks, the file moves to the name that `a` looks for first. A save that meets an event no
//! longer in Rail goes to the event's note by its own id, a removal only after one more box and
//! never while another box is open; a text no `a` can reach stays in a file the notice names.

use rail_core::ops::notes::note_line;
use rail_core::ops::{
    ErrorCode, NoteBase, NoteBody, NoteSetOutcome, NoteSetReply, NoteTarget, OpError,
};

use super::CalendarScreen;
use super::editing::KEEP_TITLE;
use super::notes::{NoteAsk, Open, Saving, Stage};
use crate::tui::app::Effect;
use crate::tui::keys::Action;
use crate::tui::modals::{Command, Confirm, Modal, NoteAnswer};
use crate::tui::note_file::{self, When, note_keys};
use crate::tui::screens::mail::status::error_line;
use crate::tui::text::{escape, fit};

const NOTHING_WRITTEN: &str = "Nothing written, so no note was added.";
const UNCHANGED: &str = "No changes, so nothing was saved.";
const SAVING: &str = "Saving the note…";
const NOTHING_SAVED: &str = "Nothing was saved.";
const NOTHING_REMOVED: &str = "Nothing was removed.";
const NOT_REMOVED: &str = "The note changed while you were writing, so nothing was removed.";
/// A failed save's notice, before the error's line and after it.
const NOT_SAVED: &str = "Could not save the note: ";
const OPENS_NEXT: &str = ". What you wrote opens the next time you edit this note.";
/// The notices of a text no `a` can reach, before the file's path.
const NOT_ADDED: &str = "The event is not in Rail now, so the note cannot be added.";
const NOTE_GONE: &str = "The note was removed while you were writing, so it cannot be saved.";
/// A removal whose event left Rail while another box was open: it is not asked about again.
const GONE_UNDER_A_BOX: &str =
    "The event is not in Rail now, so nothing was removed. Edit its note again to remove it.";
const REMOVE_TITLE: &str = "Remove note";
/// The Remove box's lines when it asks again after the event left Rail, and for a kept note.
const EVENT_GONE: &str = "The event is not in Rail now.";
const KEPT_LINE: &str = "Rail keeps no other copy, and a kept note cannot be brought back.";
/// The Remove box's first line holds at most this much of the label and of the note's first
/// line, so its last line always shows: `Your note on "` and `": ` around the label keep it on
/// the box's first row of 70 columns, and the first line, when it does not fit there, fills at
/// most the second.
const REMOVE_LABEL_COLS: usize = 50;
const REMOVE_FIRST_COLS: usize = 70;
const KEEP_LINE: &str = "Yes saves the note; no discards what you wrote.";
const AGAIN_TITLE: &str = "Edit again?";
const AGAIN_LINE: &str = "Yes opens the same text again; no discards it.";
const CHANGED_TITLE: &str = "The note changed";
const CHANGED_LINES: [&str; 2] = [
    "The note changed while you were writing.",
    "Yes saves yours over it; no keeps what you wrote for the next time you edit this note.",
];
const REMOVED_TITLE: &str = "The note was removed";
const REMOVED_LINES: [&str; 2] = [
    "The note was removed while you were writing.",
    "Yes saves yours as a new note; no keeps what you wrote for the next time you edit this note.",
];

impl CalendarScreen {
    /// The file the editor left, read back and compared with the note as read: nothing written
    /// or nothing changed gives up, an emptied note asks first, and any other text is saved.
    pub(super) fn note_written(&mut self, open: Box<Open>) -> Vec<Effect> {
        let text = match note_file::read_back(&open.path) {
            Ok(text) => text,
            Err(why) => {
                let lines = vec![escape(&why), AGAIN_LINE.into()];
                self.note_box(open, NoteAsk::EditAgain, AGAIN_TITLE, lines);
                return Vec::new();
            }
        };
        if text == stored_text(&open) {
            let words = if text.is_empty() {
                NOTHING_WRITTEN
            } else {
                UNCHANGED
            };
            self.give_up(&open, words);
            return Vec::new();
        }
        if text.is_empty() {
            let lines = self.remove_lines(&open, false);
            self.note_box(open, NoteAsk::Remove, REMOVE_TITLE, lines);
            return Vec::new();
        }
        let base = read_base(&open);
        self.save_note(open, text, base)
    }

    /// Keep what you wrote?, after the editor exited with `code`.
    pub(super) fn ask_keep(&mut self, open: Box<Open>, code: i32) {
        let lines = vec![
            format!("The editor exited with status {code}."),
            KEEP_LINE.into(),
        ];
        self.note_box(open, NoteAsk::Keep, KEEP_TITLE, lines);
    }

    /// The Remove box's lines: the note's first line under its label, then why it asks again
    /// (`retry`), then what removing means: for a kept note, that it cannot come back; for any
    /// other, that the undo key undoes it.
    fn remove_lines(&self, open: &Open, retry: bool) -> Vec<String> {
        let first = fit(&note_line(stored_text(open)).0, REMOVE_FIRST_COLS);
        let label = fit(&open.label, REMOVE_LABEL_COLS);
        let whose = match open.subject {
            When::Event(_) | When::Note(_) => format!("Your note on \"{label}\": {first}"),
            When::Day(_) => format!("The note for {label}: {first}"),
        };
        let why = retry.then(|| EVENT_GONE.to_string());
        let copy = if matches!(open.target, NoteTarget::Note { .. }) {
            KEPT_LINE.to_string()
        } else {
            let key = self.ctx.keymap.label(Action::GlobalUndo);
            format!("Rail keeps no other copy; {key} undoes the removal right after.")
        };
        [Some(whose), why, Some(copy)]
            .into_iter()
            .flatten()
            .collect()
    }

    /// `ask`'s box over the screen, `open` waiting on its answer.
    fn note_box(&mut self, open: Box<Open>, ask: NoteAsk, title: &str, lines: Vec<String>) {
        let confirm = Confirm::new(title, lines, Command::Note(ask.answer()));
        self.modal = Some(Modal::Confirm(confirm));
        self.note_flow.stage = Stage::Asking(open, ask);
    }

    /// `ask`'s box in place of any box open, whose flow takes its no.
    fn ask_over(&mut self, open: Box<Open>, ask: NoteAsk, title: &str, lines: Vec<String>) {
        if self.modal.is_some() {
            self.close_modal();
        }
        self.note_box(open, ask, title, lines);
    }

    /// A note box answered yes, when it is the box the note waits on; the chooser's row is read.
    pub(super) fn note_answer(&mut self, answer: NoteAnswer) -> Vec<Effect> {
        if let NoteAnswer::Choose(row) = answer {
            return self.note_chosen(row);
        }
        let (open, ask) = match std::mem::take(&mut self.note_flow.stage) {
            Stage::Asking(open, ask) if ask.answer() == answer => (open, ask),
            other => {
                self.note_flow.stage = other;
                return Vec::new();
            }
        };
        match ask {
            NoteAsk::Remove => {
                let base = read_base(&open);
                self.save_note(open, String::new(), base)
            }
            NoteAsk::Keep => self.note_written(open),
            NoteAsk::EditAgain => self.run_note_editor(open),
            NoteAsk::Overwrite { text } | NoteAsk::SaveAsNew { text } => {
                let base = read_base(&open);
                self.save_note(open, text, base)
            }
        }
    }

    /// A box closed with no answer: a note box's no. Remove, Keep and Edit-again give the text
    /// up; the Changed and Removed boxes keep it in its file for the next `a`; the chooser's
    /// rows go, and nothing is read.
    pub(super) fn note_modal_closed(&mut self) {
        let (open, ask) = match std::mem::take(&mut self.note_flow.stage) {
            Stage::Asking(open, ask) => (open, ask),
            Stage::Choosing(_) => return,
            other => {
                self.note_flow.stage = other;
                return;
            }
        };
        match ask {
            NoteAsk::Remove => self.give_up(&open, NOTHING_REMOVED),
            NoteAsk::Keep | NoteAsk::EditAgain => self.give_up(&open, NOTHING_SAVED),
            NoteAsk::Overwrite { .. } | NoteAsk::SaveAsNew { .. } => {
                self.status.notify(NOTHING_SAVED, self.tick);
            }
        }
    }

    /// `open`'s text given up: its file is deleted, and `words` say so.
    fn give_up(&mut self, open: &Open, words: &str) {
        delete_file(open);
        self.status.notify(words, self.tick);
    }

    /// `calendar.note.set` of `text` to `open`'s target from `base`; "Saving the note…" until it
    /// answers.
    fn save_note(&mut self, open: Box<Open>, text: String, base: NoteBase) -> Vec<Effect> {
        let id = self.note_flow.next_save();
        let link = &self.ctx.link;
        let effect = link.note_set(id, open.target.clone(), text.clone(), base.clone());
        let saving = Saving {
            id,
            open,
            text,
            base,
        };
        self.note_flow.stage = Stage::Saving(Box::new(saving));
        self.status.notify(SAVING, self.tick);
        vec![effect]
    }

    /// `calendar.note.set`'s answer, when it answers `z` or the save out.
    pub(super) fn note_set_answered(
        &mut self,
        id: u64,
        result: Result<NoteSetReply, OpError>,
    ) -> Vec<Effect> {
        if self.note_flow.undoing.take_if(|out| *out == id).is_some() {
            return self.note_undone(result);
        }
        let saving = match std::mem::take(&mut self.note_flow.stage) {
            Stage::Saving(saving) if saving.id == id => saving,
            other => {
                self.note_flow.stage = other;
                return Vec::new();
            }
        };
        self.status.dismiss(SAVING);
        let outcome = match result {
            Ok(NoteSetReply { outcome }) => outcome,
            Err(error) => return self.note_set_failed(*saving, &error),
        };
        match outcome {
            NoteSetOutcome::Saved { digest } => {
                self.note_saved(&saving, NoteBase::Digest { digest })
            }
            NoteSetOutcome::Removed => self.note_saved(&saving, NoteBase::Empty),
            NoteSetOutcome::Stale { current } => {
                self.note_was_stale(*saving, current);
                Vec::new()
            }
        }
    }

    /// A save that failed keeps its text. An event no longer in Rail sends it again to the
    /// event's note by its own id, the file moved to that note's name (a removal asks first); a
    /// text no `a` can reach is named by its file; any other failure opens at the next edit.
    fn note_set_failed(&mut self, saving: Saving, error: &OpError) -> Vec<Effect> {
        save_failed_log(error);
        let Saving {
            mut open,
            text,
            base,
            ..
        } = saving;
        let gone = error.code == ErrorCode::NotFound;
        let note_id = open.stored.as_ref().and_then(|note| note.note_id);
        let unreachable = match (gone, &open.target, note_id) {
            (true, NoteTarget::Event { .. }, Some(id)) => {
                open.target = NoteTarget::Note { id };
                self.refile(&mut open, &text);
                return self.save_by_note(open, text, base);
            }
            (true, NoteTarget::Event { .. }, None) => Some(NOT_ADDED),
            (true, NoteTarget::Note { .. }, _) => Some(NOTE_GONE),
            _ => None,
        };
        let words = match unreachable {
            Some(why) => {
                let path = escape(&open.path.display().to_string());
                format!("{why} What you wrote is in {path}.")
            }
            None => format!("{NOT_SAVED}{}{OPENS_NEXT}", error_line(error)),
        };
        self.status.error(words, self.ctx.clock.now(), self.tick);
        Vec::new()
    }

    /// The save again by the note's own id: a text goes at once, and a removal asks again,
    /// since a kept note's removal cannot be undone. With another box or the sign-in open, a key
    /// meant for it could answer yes, so nothing asks: the emptied file goes and nothing is
    /// removed.
    fn save_by_note(&mut self, open: Box<Open>, text: String, base: NoteBase) -> Vec<Effect> {
        if !text.is_empty() {
            return self.save_note(open, text, base);
        }
        if self.modal.is_some() || self.sign_in.is_some() {
            self.give_up(&open, GONE_UNDER_A_BOX);
            return Vec::new();
        }
        let lines = self.remove_lines(&open, true);
        self.note_box(open, NoteAsk::Remove, REMOVE_TITLE, lines);
        Vec::new()
    }

    /// A save that went through, leaving the note at `base`: its file is deleted, `z` can take
    /// it back as the notice says, and the notes are read again, the details' note after them.
    fn note_saved(&mut self, saving: &Saving, base: NoteBase) -> Vec<Effect> {
        delete_file(&saving.open);
        let restore = stored_text(&saving.open).to_string();
        self.remember_note(saving, saved_words(saving), restore, base);
        self.note_stale();
        self.read_notes()
    }

    /// The note changed (to `current`) or was removed while the user wrote. A removal gives up;
    /// a text moves to the file the next `a` looks for, and asks, in place of any box open.
    fn note_was_stale(&mut self, saving: Saving, current: Option<NoteBody>) {
        let Saving { mut open, text, .. } = saving;
        if text.is_empty() {
            self.give_up(&open, NOT_REMOVED);
            return;
        }
        open.stored = current;
        self.refile(&mut open, &text);
        let (ask, title, lines) = if open.stored.is_some() {
            (NoteAsk::Overwrite { text }, CHANGED_TITLE, CHANGED_LINES)
        } else {
            (NoteAsk::SaveAsNew { text }, REMOVED_TITLE, REMOVED_LINES)
        };
        let lines = lines.map(String::from).to_vec();
        self.ask_over(open, ask, title, lines);
    }

    /// `open`'s file, holding `text`, moved to the name the next `a` looks for first, the note
    /// now being as stored. A move that fails is logged by its kind, and the file stays.
    fn refile(&self, open: &mut Open, text: &str) {
        let dir = self.ctx.paths.notes_dir();
        let note_id = open.stored.as_ref().and_then(|note| note.note_id);
        let key = &note_keys(open.subject, note_id)[0];
        match note_file::move_to(&dir, &open.path, key, text) {
            Ok(path) => open.path = path,
            Err(error) => tracing::warn!(kind = ?error.kind(), "could not move a note file"),
        }
    }
}

/// The note's text as read; empty for a first note.
fn stored_text(open: &Open) -> &str {
    open.stored.as_ref().map_or("", |note| note.text.as_str())
}

/// The base a save from `open`'s note starts from: the note's digest, or none for a first or
/// removed note.
fn read_base(open: &Open) -> NoteBase {
    open.stored.as_ref().map_or(NoteBase::Empty, |note| {
        let digest = note.digest.clone();
        NoteBase::Digest { digest }
    })
}

/// What a save did, by its note's label: removed, added or saved.
fn saved_words(saving: &Saving) -> String {
    let label = &saving.open.label;
    let event = !matches!(saving.open.subject, When::Day(_));
    match (saving.text.is_empty(), &saving.base, event) {
        (true, _, true) => format!("removed your note on \"{label}\""),
        (true, _, false) => format!("removed the note for {label}"),
        (false, NoteBase::Empty, true) => format!("added a note to \"{label}\""),
        (false, NoteBase::Empty, false) => format!("added a note for {label}"),
        (false, _, true) => format!("saved your note on \"{label}\""),
        (false, _, false) => format!("saved the note for {label}"),
    }
}

/// A failed save, logged by its code; its text stays in the file.
fn save_failed_log(error: &OpError) {
    tracing::warn!(code = ?error.code, "a note save failed");
}

/// Deletes `open`'s file. A failure is logged by its kind; the next `a` finds the file and
/// deletes it if it holds the note as stored.
fn delete_file(open: &Open) {
    if let Err(error) = note_file::remove(&open.path) {
        tracing::warn!(kind = ?error.kind(), "could not delete a note file");
    }
}
