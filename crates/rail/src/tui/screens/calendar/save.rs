//! The review box's `y`: `calendar.create` for a new event or `calendar.update` for a change,
//! with grace, while the box waits; the answers of the event writes and the reads for them; and
//! the notice for a queued save, which `z` can take back.

use rail_core::ops::{
    CalendarCreateRequest, CalendarWriteResponse, OpError, WriteScope, client_token,
};

use super::CalendarScreen;
use super::edit::update_request;
use super::editing::{Purpose, Reviewing, Stage, Write};
use super::undo::LastWrite;
use crate::tui::app::Effect;
use crate::tui::data::EventWriteAnswer;
use crate::tui::keys::Action;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;
use crate::tui::text::escape;

impl CalendarScreen {
    /// `y`: the save with grace, and the box waits for its answer.
    pub(super) fn save(&mut self, mut reviewing: Box<Reviewing>) -> Vec<Effect> {
        let seq = self.editing.sent + 1;
        let Some(effect) = self.save_effect(&reviewing, seq) else {
            self.editing.stage = Stage::Review(reviewing);
            return Vec::new();
        };
        self.editing.sent = seq;
        reviewing.review.set_saving();
        self.editing.stage = Stage::Saving(reviewing, seq);
        vec![effect]
    }

    /// `calendar.create` or `calendar.update` for what the box saves, as save number `seq`.
    fn save_effect(&self, reviewing: &Reviewing, seq: u64) -> Option<Effect> {
        let opened = &reviewing.opened;
        let (zone, replaces) = (opened.context.zone.clone(), opened.purpose.replaces());
        match (&opened.purpose, &reviewing.saved.as_ref()?.write) {
            (Purpose::Create { .. }, Write::Draft { draft, text }) => {
                let request = CalendarCreateRequest {
                    calendar: opened.calendar.id,
                    draft: draft.clone(),
                    zone,
                    text: text.clone(),
                    replaces: replaces.cloned(),
                    grace: true,
                    client_token: client_token(),
                };
                Some(self.ctx.link.create(request, seq))
            }
            (Purpose::Update { shown, scope, .. }, Write::Changes(changes)) => {
                let request = update_request(shown, *scope, changes, zone, replaces);
                Some(self.ctx.link.update(request, seq))
            }
            _ => None,
        }
    }

    /// An event write or a read for one answered.
    pub(super) fn event_written(&mut self, answer: EventWriteAnswer) -> Vec<Effect> {
        match answer {
            EventWriteAnswer::Created { seq, result }
            | EventWriteAnswer::Updated { seq, result } => self.save_answered(seq, result),
            EventWriteAnswer::Read { seq, result } => return self.read_for_write(seq, result),
            EventWriteAnswer::Change { seq, result } => return self.change_read(seq, result),
            EventWriteAnswer::Deleted { seq, result } => self.deleted(seq, result),
            EventWriteAnswer::Removed { seq, result } => self.removed(seq, result),
        }
        Vec::new()
    }

    /// Only the save the box waits on counts. Queued: the box closes, the file goes, a replaced
    /// row's `:errors` entry stops offering it, and `z` can take the save back. Refused: the box
    /// stays with why, so `e` still has the text.
    fn save_answered(&mut self, seq: u64, result: Result<CalendarWriteResponse, OpError>) {
        let mut reviewing = match std::mem::take(&mut self.editing.stage) {
            Stage::Saving(reviewing, sent) if sent == seq => reviewing,
            other => {
                self.editing.stage = other;
                return;
            }
        };
        match result {
            Ok(written) => {
                self.answers
                    .set_write(LastWrite::new(written.row, None, self.tick));
                let purpose = &reviewing.opened.purpose;
                if let Some(old) = purpose.replaces() {
                    self.status.retried(old.row);
                }
                let title = (reviewing.saved.as_ref()).map_or("", |saved| saved.title.as_str());
                let text = self.saved_words(purpose, title);
                self.status.notify_for(text, self.tick, UNDO_TICKS);
            }
            Err(error) => {
                tracing::warn!(code = ?error.code, "an event write request failed");
                let line = error_line(&error);
                reviewing
                    .review
                    .set_error(format!("Could not save: {line}"));
                self.editing.stage = Stage::Review(reviewing);
            }
        }
    }

    /// The notice for a queued save of `purpose`, the event called `title` after it.
    fn saved_words(&self, purpose: &Purpose, title: &str) -> String {
        let (key, title) = (self.ctx.keymap.label(Action::GlobalUndo), escape(title));
        let changes = format!("saved your changes to \"{title}\"");
        match purpose {
            Purpose::Create { replaces: None } => format!("added \"{title}\" · {key} undoes"),
            Purpose::Create { .. } => {
                format!("saved the new event \"{title}\" again · {key} removes it")
            }
            Purpose::Update {
                replaces: Some(_), ..
            } => format!("{changes} again · {key} drops them"),
            Purpose::Update { scope, .. } => {
                let series = (*scope == WriteScope::Series).then_some(" for the series");
                format!("{changes}{} · {key} undoes", series.unwrap_or_default())
            }
        }
    }
}
