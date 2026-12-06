//! Writing a new event: the editor on its file, "Keep what you wrote?" after a non-zero exit,
//! the review box over the screen, and `calendar.create` with grace. The file is deleted at
//! every end. The file's text, the draft and the path never reach a log or a `Debug`.

use std::{fmt, io};

use crossterm::event::KeyEvent;
use rail_core::ops::{
    CalendarCreateRequest, CalendarInfo, CalendarWriteResponse, EventDraft, OpError,
    calendar_label, client_token, meeting_refusal,
};

use super::CalendarScreen;
use super::undo::LastWrite;
use crate::tui::app::Effect;
use crate::tui::data::EventWriteAnswer;
use crate::tui::event_file::FileContext;
use crate::tui::event_file::changes::draft;
use crate::tui::event_file::disk::EventFile;
use crate::tui::event_file::summary::{create_note, create_rows};
use crate::tui::keys::Action;
use crate::tui::modals::{Command, Confirm, EventReview, Modal, ReviewKey};
use crate::tui::screens::compose::file::plain_line_ends;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;
use crate::tui::text::escape;

const KEEP_TITLE: &str = "Keep what you wrote?";
const KEEP_LINE: &str = "Yes reviews the text; no discards it.";
const NOTHING_WRITTEN: &str = "Nothing written, so no event was added.";

/// The write flow: the calendars the picker offered, the stage, and how many saves were sent.
#[derive(Default)]
pub(super) struct Editing {
    /// The calendars the open picker lists, in its rows' order.
    pub(super) choices: Vec<CalendarInfo>,
    stage: Stage,
    /// How many saves were sent: the newest one's number.
    sent: u64,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    /// The editor has the terminal.
    Editor(Box<Opened>),
    /// The editor exited with an error code: "Keep what you wrote?" is open.
    Keep(Box<Opened>),
    /// The review box is open.
    Review(Box<Reviewing>),
    /// Save number `.1` is out; the box waits for its answer.
    Saving(Box<Reviewing>, u64),
}

/// A new event's file and what it was written for; dropping it deletes the file.
pub(super) struct Opened {
    pub(super) calendar: CalendarInfo,
    pub(super) context: FileContext,
    pub(super) file: EventFile,
    /// The text first written, to tell an untouched file.
    pub(super) template: String,
}

/// The review box over a saved file, and what `y` sends when the file reads as a new event
/// that passes the checks.
struct Reviewing {
    opened: Box<Opened>,
    review: EventReview,
    saved: Option<Saved>,
}

/// A saved file's text and the new event it reads as.
struct Saved {
    draft: EventDraft,
    text: String,
}

/// The stage's name, the number of choices and saves: no title, guest, text or path.
impl fmt::Debug for Editing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stage = match self.stage {
            Stage::Idle => "Idle",
            Stage::Editor(_) => "Editor",
            Stage::Keep(_) => "Keep",
            Stage::Review(_) => "Review",
            Stage::Saving(..) => "Saving",
        };
        f.debug_struct("Editing")
            .field("stage", &stage)
            .field("choices", &self.choices.len())
            .field("sent", &self.sent)
            .finish()
    }
}

impl Editing {
    /// The review box, while it is open.
    pub(super) fn review(&self) -> Option<&EventReview> {
        match &self.stage {
            Stage::Review(reviewing) | Stage::Saving(reviewing, _) => Some(&reviewing.review),
            Stage::Idle | Stage::Editor(_) | Stage::Keep(_) => None,
        }
    }

    /// The review box is open and takes every key.
    pub(super) fn reviewing(&self) -> bool {
        self.review().is_some()
    }
}

/// The saved text is the text first written, line ends and trailing newlines aside.
fn untouched(text: &str, template: &str) -> bool {
    let plain = |text: &str| plain_line_ends(text).trim_end_matches('\n').to_string();
    plain(text) == plain(template)
}

impl CalendarScreen {
    /// The one place the calendar opens the editor: on `opened`'s file, until it exits.
    pub(super) fn run_editor(&mut self, opened: Box<Opened>) -> Vec<Effect> {
        let path = opened.file.path().to_path_buf();
        self.editing.stage = Stage::Editor(opened);
        let command = self.ctx.editor.clone();
        vec![Effect::RunEditor { command, path }]
    }

    /// The editor exited, or could not start; the calendar did not ask unless it waits on it.
    pub(super) fn editor_done(&mut self, result: Result<i32, String>) -> Vec<Effect> {
        let opened = match std::mem::take(&mut self.editing.stage) {
            Stage::Editor(opened) => opened,
            other => {
                self.editing.stage = other;
                return Vec::new();
            }
        };
        match result {
            Err(why) => {
                drop(opened);
                tracing::warn!("the editor could not run");
                self.status
                    .error(escape(&why), self.ctx.clock.now(), self.tick);
                Vec::new()
            }
            Ok(0) => self.review_file(opened),
            Ok(code) => {
                let lines = vec![
                    format!("The editor exited with status {code}."),
                    KEEP_LINE.into(),
                ];
                let confirm = Confirm::new(KEEP_TITLE, lines, Command::KeepText);
                self.modal = Some(Modal::Confirm(confirm));
                self.editing.stage = Stage::Keep(opened);
                Vec::new()
            }
        }
    }

    /// "Keep what you wrote?" answered yes: the text is reviewed.
    pub(super) fn keep_text(&mut self) -> Vec<Effect> {
        match std::mem::take(&mut self.editing.stage) {
            Stage::Keep(opened) => self.review_file(opened),
            other => {
                self.editing.stage = other;
                Vec::new()
            }
        }
    }

    /// A modal closed without an answer: "Keep what you wrote?" answered no discards the text,
    /// and a closed calendar picker forgets its calendars.
    pub(super) fn event_modal_closed(&mut self) {
        self.editing.choices.clear();
        if matches!(self.editing.stage, Stage::Keep(_)) {
            self.editing.stage = Stage::Idle;
        }
    }

    /// The saved file read back: nothing when it is untouched, else the review box.
    fn review_file(&mut self, opened: Box<Opened>) -> Vec<Effect> {
        let text = match std::fs::read_to_string(opened.file.path()) {
            Ok(text) => text,
            Err(error) => return self.unread(opened, &error),
        };
        if untouched(&text, &opened.template) {
            drop(opened);
            self.status.notify(NOTHING_WRITTEN, self.tick);
            return Vec::new();
        }
        let reviewing = self.reviewed(opened, text);
        self.editing.stage = Stage::Review(Box::new(reviewing));
        Vec::new()
    }

    /// The file could not be read back. Gone, the flow ends with why; else the file stays and
    /// the box says why, so `e` opens it again and `Esc` discards it.
    fn unread(&mut self, opened: Box<Opened>, error: &io::Error) -> Vec<Effect> {
        tracing::warn!(kind = ?error.kind(), "could not read an event file back");
        let text = format!("Could not read the event file back: {error}");
        if error.kind() == io::ErrorKind::NotFound {
            self.status
                .error(escape(&text), self.ctx.clock.now(), self.tick);
            return Vec::new();
        }
        let review = EventReview::file_error(&text, self.ctx.icons);
        let reviewing = Reviewing {
            opened,
            review,
            saved: None,
        };
        self.editing.stage = Stage::Review(Box::new(reviewing));
        Vec::new()
    }

    /// The box for `text`: its first error alone, or its rows and note, with the daemon's
    /// words when the calendar cannot make the meeting it asks for.
    fn reviewed(&self, opened: Box<Opened>, text: String) -> Reviewing {
        let icons = self.ctx.icons;
        let draft = match draft(&text, &opened.context) {
            Ok(draft) => draft,
            Err(error) => {
                let message = match error.line {
                    Some(line) => format!("Line {line}: {}", error.message),
                    None => error.message,
                };
                let review = EventReview::file_error(&message, icons);
                return Reviewing {
                    opened,
                    review,
                    saved: None,
                };
            }
        };
        let label = calendar_label(&opened.calendar);
        let rows = create_rows(&label, &draft, &opened.context.zone);
        let note = create_note(&draft, &opened.context.own_address);
        let mut review = EventReview::new(rows, note, icons);
        let (kind, can_meet) = (opened.context.provider, opened.calendar.can_meet);
        let refusal =
            (draft.meeting).and_then(|meeting| meeting_refusal(kind, meeting, can_meet, &label));
        let saved = match refusal {
            Some(refusal) => {
                review.set_error(refusal);
                None
            }
            None => Some(Saved { draft, text }),
        };
        Reviewing {
            opened,
            review,
            saved,
        }
    }

    /// A key in the open review box.
    pub(super) fn review_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let pressed = match &mut self.editing.stage {
            Stage::Review(reviewing) => reviewing.review.key(key),
            // While a save is out every key waits.
            Stage::Idle | Stage::Editor(_) | Stage::Keep(_) | Stage::Saving(..) => {
                return Vec::new();
            }
        };
        let Stage::Review(reviewing) = std::mem::take(&mut self.editing.stage) else {
            return Vec::new();
        };
        match pressed {
            ReviewKey::Save => return self.save(reviewing),
            ReviewKey::Edit => return self.run_editor(reviewing.opened),
            ReviewKey::Discard => drop(reviewing),
            ReviewKey::Stay => self.editing.stage = Stage::Review(reviewing),
        }
        Vec::new()
    }

    /// `y`: `calendar.create` with grace for the saved file, and the box waits for its answer.
    fn save(&mut self, mut reviewing: Box<Reviewing>) -> Vec<Effect> {
        let Some(saved) = &reviewing.saved else {
            self.editing.stage = Stage::Review(reviewing);
            return Vec::new();
        };
        let request = CalendarCreateRequest {
            calendar: reviewing.opened.calendar.id,
            draft: saved.draft.clone(),
            zone: reviewing.opened.context.zone.clone(),
            text: saved.text.clone(),
            replaces: None,
            grace: true,
            client_token: client_token(),
        };
        self.editing.sent += 1;
        reviewing.review.set_saving();
        self.editing.stage = Stage::Saving(reviewing, self.editing.sent);
        vec![self.ctx.link.create(request, self.editing.sent)]
    }

    /// An event write answered: only the save the box waits on counts.
    pub(super) fn event_written(&mut self, answer: EventWriteAnswer) -> Vec<Effect> {
        let EventWriteAnswer::Created { seq, result } = answer;
        match std::mem::take(&mut self.editing.stage) {
            Stage::Saving(reviewing, sent) if sent == seq => self.created(reviewing, result),
            other => self.editing.stage = other,
        }
        Vec::new()
    }

    /// Queued: the box closes, the file goes, and `z` can take the event back. Refused: the
    /// box stays with why, so `e` still has the text.
    fn created(
        &mut self,
        mut reviewing: Box<Reviewing>,
        result: Result<CalendarWriteResponse, OpError>,
    ) {
        match result {
            Ok(written) => {
                self.answers.last = Some(LastWrite::new(written.row, None, self.tick));
                let title =
                    (reviewing.saved.as_ref()).map_or("", |saved| saved.draft.title.as_str());
                let key = self.ctx.keymap.label(Action::GlobalUndo);
                let text = format!("added \"{}\" · {key} undoes", escape(title));
                self.status.notify_for(text, self.tick, UNDO_TICKS);
            }
            Err(error) => {
                tracing::warn!(code = ?error.code, "a new event request failed");
                reviewing
                    .review
                    .set_error(format!("Could not save: {}", error_line(&error)));
                self.editing.stage = Stage::Review(reviewing);
            }
        }
    }
}
