//! Writing an event: the editor on its file, "Keep what you wrote?" after a non-zero exit, and
//! the review box over the screen; `save` sends what it saves. The file is deleted at every end.
//! The file's text, the draft, the changes and the path never reach a log or a `Debug`.

use std::{fmt, io};

use crossterm::event::KeyEvent;
use rail_core::ops::{
    CalendarInfo, EventChanges, EventDetail, EventDraft, RowToken, WriteScope, calendar_label,
    meeting_refusal,
};

use super::CalendarScreen;
use super::delete::{Doomed, Waiting};
use super::edit::Next;
use super::notes::EditorFor;
use crate::tui::app::Effect;
use crate::tui::event_file::changes::draft;
use crate::tui::event_file::disk::EventFile;
use crate::tui::event_file::summary::{create_note, create_rows};
use crate::tui::event_file::{FileContext, FileError, UNCHANGED};
use crate::tui::modals::{Command, Confirm, EventReview, Modal, ReviewKey};
use crate::tui::screens::compose::file::plain_line_ends;
use crate::tui::text::escape;

pub(super) const KEEP_TITLE: &str = "Keep what you wrote?";
const KEEP_LINE: &str = "Yes reviews the text; no discards it.";
const NOTHING_WRITTEN: &str = "Nothing written, so no event was added.";

/// The write flow: the calendars the picker offered, the stage, how many requests were sent,
/// and the newest deletion still waiting for its answer.
#[derive(Default)]
pub(super) struct Editing {
    /// The calendars the open picker lists, in its rows' order.
    pub(super) choices: Vec<CalendarInfo>,
    pub(super) stage: Stage,
    /// How many reads, saves and deletions were sent: the newest one's number.
    pub(super) sent: u64,
    /// The newest deletion or removal sent, until its answer comes back.
    pub(super) waiting: Option<Waiting>,
}

#[derive(Default)]
pub(super) enum Stage {
    #[default]
    Idle,
    /// Read number `.0` is out, for `.1`.
    Reading(u64, Next),
    /// The scope box is open over the event read for `e`.
    Scope(Box<EventDetail>),
    /// The delete box is open.
    Delete(Box<Doomed>),
    /// The editor has the terminal.
    Editor(Box<Opened>),
    /// The editor exited with an error code: "Keep what you wrote?" is open.
    Keep(Box<Opened>),
    /// The review box is open.
    Review(Box<Reviewing>),
    /// Save number `.1` is out; the box waits for its answer.
    Saving(Box<Reviewing>, u64),
}

/// An event's file and what it was written for; dropping it deletes the file.
pub(super) struct Opened {
    pub(super) calendar: CalendarInfo,
    pub(super) context: FileContext,
    pub(super) file: EventFile,
    /// The text first written, to tell an untouched file.
    pub(super) template: String,
    pub(super) purpose: Purpose,
}

/// What saving the file sends.
pub(super) enum Purpose {
    /// A new event, taking the place of the waiting or failed new event `replaces`.
    Create { replaces: Option<RowToken> },
    /// A change to `shown`, the event as read for it, for `scope`, taking the place of the
    /// failed change `replaces`.
    Update {
        shown: Box<EventDetail>,
        scope: WriteScope,
        replaces: Option<RowToken>,
    },
}

/// The review box over a saved file, and what `y` sends when the file passes the checks.
pub(super) struct Reviewing {
    pub(super) opened: Box<Opened>,
    pub(super) review: EventReview,
    pub(super) saved: Option<Saved>,
}

/// A saved file that passes the checks: the event's title after the save, and what it sends.
pub(super) struct Saved {
    pub(super) title: String,
    pub(super) write: Write,
}

pub(super) enum Write {
    /// A new event, and the file's text kept with it.
    Draft {
        draft: EventDraft,
        text: String,
    },
    Changes(Box<EventChanges>),
}

/// The stage's name, the number of choices and requests, and whether a deletion waits: no
/// title, guest, text or path.
impl fmt::Debug for Editing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stage = match self.stage {
            Stage::Idle => "Idle",
            Stage::Reading(..) => "Reading",
            Stage::Scope(_) => "Scope",
            Stage::Delete(_) => "Delete",
            Stage::Editor(_) => "Editor",
            Stage::Keep(_) => "Keep",
            Stage::Review(_) => "Review",
            Stage::Saving(..) => "Saving",
        };
        f.debug_struct("Editing")
            .field("stage", &stage)
            .field("choices", &self.choices.len())
            .field("sent", &self.sent)
            .field("waiting", &self.waiting.is_some())
            .finish()
    }
}

impl Editing {
    /// The review box, while it is open.
    pub(super) fn review(&self) -> Option<&EventReview> {
        match &self.stage {
            Stage::Review(reviewing) | Stage::Saving(reviewing, _) => Some(&reviewing.review),
            _ => None,
        }
    }

    /// The review box is open and takes every key.
    pub(super) fn reviewing(&self) -> bool {
        self.review().is_some()
    }

    /// A read still out is dropped, so its answer finds nothing waiting for it.
    pub(super) fn drop_read(&mut self) {
        if matches!(self.stage, Stage::Reading(..)) {
            self.stage = Stage::Idle;
        }
    }

    /// What read `seq` was for, when it is the one out; any other stage stays.
    pub(super) fn take_read(&mut self, seq: u64) -> Option<Next> {
        match std::mem::take(&mut self.stage) {
            Stage::Reading(sent, next) if sent == seq => Some(next),
            other => {
                self.stage = other;
                None
            }
        }
    }
}

impl Purpose {
    /// The queued change this save takes the place of.
    pub(super) fn replaces(&self) -> Option<&RowToken> {
        match self {
            Self::Create { replaces } | Self::Update { replaces, .. } => replaces.as_ref(),
        }
    }
}

/// The saved text is the text first written, line ends and trailing newlines aside.
fn untouched(text: &str, template: &str) -> bool {
    let plain = |text: &str| plain_line_ends(text).trim_end_matches('\n').to_string();
    plain(text) == plain(template)
}

/// A file error as the box shows it: `Line 3: …`, or the words alone.
pub(super) fn file_message(error: FileError) -> String {
    match error.line {
        Some(line) => format!("Line {line}: {}", error.message),
        None => error.message,
    }
}

impl CalendarScreen {
    /// The one place the calendar opens the editor on an event's file: on `opened`'s, until it
    /// exits, which comes back here.
    pub(super) fn run_editor(&mut self, opened: Box<Opened>) -> Vec<Effect> {
        let path = opened.file.path().to_path_buf();
        self.editing.stage = Stage::Editor(opened);
        self.editor_for = Some(EditorFor::Event);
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
    /// a closed calendar picker forgets its calendars, and a closed scope or delete box its
    /// event.
    pub(super) fn event_modal_closed(&mut self) {
        self.editing.choices.clear();
        if matches!(
            self.editing.stage,
            Stage::Keep(_) | Stage::Scope(_) | Stage::Delete(_)
        ) {
            self.editing.stage = Stage::Idle;
        }
    }

    /// The saved file read back: a change goes to its own review; a new event's untouched
    /// file says so, else its review box opens.
    fn review_file(&mut self, opened: Box<Opened>) -> Vec<Effect> {
        let text = match std::fs::read_to_string(opened.file.path()) {
            Ok(text) => text,
            Err(error) => return self.unread(opened, &error),
        };
        let reopened = match &opened.purpose {
            Purpose::Update { .. } => return self.review_changes(opened, &text),
            Purpose::Create { replaces } => replaces.is_some(),
        };
        if untouched(&text, &opened.template) {
            drop(opened);
            let words = if reopened { UNCHANGED } else { NOTHING_WRITTEN };
            self.status.notify(words, self.tick);
            return Vec::new();
        }
        self.review_new(opened, text)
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
        let review = match opened.purpose {
            Purpose::Create { .. } => EventReview::file_error(&text, self.ctx.icons),
            Purpose::Update { .. } => EventReview::changes_error(&text, self.ctx.icons),
        };
        self.show_review(opened, review, None)
    }

    /// The review box open on `opened`, `y` sending `saved` when there is one.
    pub(super) fn show_review(
        &mut self,
        opened: Box<Opened>,
        review: EventReview,
        saved: Option<Saved>,
    ) -> Vec<Effect> {
        let reviewing = Reviewing {
            opened,
            review,
            saved,
        };
        self.editing.stage = Stage::Review(Box::new(reviewing));
        Vec::new()
    }

    /// The box for a new event's `text`: its first error alone, or its rows and note, with the
    /// daemon's words when the calendar cannot make the meeting it asks for.
    fn review_new(&mut self, opened: Box<Opened>, text: String) -> Vec<Effect> {
        let icons = self.ctx.icons;
        let draft = match draft(&text, &opened.context) {
            Ok(draft) => draft,
            Err(error) => {
                let review = EventReview::file_error(&file_message(error), icons);
                return self.show_review(opened, review, None);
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
            None => Some(Saved {
                title: draft.title.clone(),
                write: Write::Draft { draft, text },
            }),
        };
        self.show_review(opened, review, saved)
    }

    /// A key in the open review box.
    pub(super) fn review_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let pressed = match &mut self.editing.stage {
            Stage::Review(reviewing) => reviewing.review.key(key),
            // While a save is out every key waits.
            _ => return Vec::new(),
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
}
