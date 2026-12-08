//! `x` (`calendar.delete`) on the chosen event: the checks, the event read afresh, the box that
//! says who is told, and `calendar.delete` with grace. A new event Rail is still adding opens
//! its box at once and is taken back with `calendar.undo`; when the answer says an earlier try
//! may have added it, `:errors` lists the warning. Only the newest deletion's answer gives a
//! notice; a refusal or a doubt warning always does.

use rail_core::ops::{
    CalendarDeleteRequest, CalendarUndoResponse, CalendarWriteResponse, EventDetail, EventSummary,
    OpError, PROVISIONAL, RowToken, UNDO_DOUBT, WriteScope, WriteState, calendar_label,
    calendar_service, client_token,
};

use super::CalendarScreen;
use super::details::{title, when_line};
use super::edit::Next;
use super::editing::Stage;
use super::undo::LastWrite;
use crate::tui::app::Effect;
use crate::tui::event_file::summary::{delete_rows, guests_told};
use crate::tui::keys::Action;
use crate::tui::modals::{DeleteBox, Modal};
use crate::tui::screens::mail::UNDO_TICKS;

/// `x` on a new event Rail is sending now, and a removal that came too late.
const TOO_LATE: &str =
    "Too late: Rail is adding this event now. Delete it once the next sync shows it.";

/// What the open delete box would remove.
pub(super) enum Doomed {
    /// A stored event, as read for `x`.
    Stored(Box<EventDetail>),
    /// A new event Rail is still adding: its queued row, and its title.
    New { row: RowToken, title: String },
}

/// The newest deletion or removal sent, until its answer comes back.
pub(super) struct Waiting {
    seq: u64,
    /// The event's title, escaped.
    title: String,
    /// A deletion of the whole series.
    series: bool,
}

impl CalendarScreen {
    /// `x`: the checks, then the event read afresh for the box. A new event Rail is still
    /// adding opens its box at once: taking it back needs no read.
    pub(super) fn delete_event(&mut self) -> Vec<Effect> {
        let event = match self.event_to_write() {
            Ok(event) => event,
            Err(effects) => return effects,
        };
        if event.id < 0 {
            return self.remove_box(&event);
        }
        match self.write_refusal(&event) {
            Some(refusal) => self.refuse(refusal),
            None => self.read_event(event.id, Next::Delete),
        }
    }

    /// The box for a new event Rail is still adding, while it waits; too late once it is being
    /// sent. The box says Rail has not confirmed it, true whether a try was made or not.
    fn remove_box(&mut self, event: &EventSummary) -> Vec<Effect> {
        let Some(mark) = event.write.clone() else {
            return self.refuse(PROVISIONAL);
        };
        if matches!(mark.state, WriteState::Sending | WriteState::Sent) {
            return self.refuse(TOO_LATE);
        }
        let Some((calendar, account)) = self.calendar_account(event.calendar_id) else {
            return self.not_held();
        };
        let (summary, label) = (title(&event.summary), calendar_label(calendar));
        let when = when_line(event, &self.ctx.clock);
        let mut rows = delete_rows(&summary, when.as_deref(), &label, 0);
        let service = calendar_service(account.kind);
        rows.push(format!("Rail has not confirmed it with {service} yet."));
        let details = rows.split_off(1);
        self.modal = Some(Modal::Delete(DeleteBox::provisional(
            summary.clone(),
            details,
        )));
        let doomed = Doomed::New {
            row: mark.row,
            title: summary,
        };
        self.editing.stage = Stage::Delete(Box::new(doomed));
        Vec::new()
    }

    /// The fresh read for `x`: the box saying who is told it is cancelled.
    pub(super) fn delete_shown(&mut self, shown: Box<EventDetail>) -> Vec<Effect> {
        let Some((calendar, account)) = self.calendar_account(shown.event.calendar_id) else {
            return self.not_held();
        };
        let guests = (shown.attendees.iter()).map(|a| (a.address.get().as_str(), a.role));
        let told = guests_told(guests, &account.address);
        let (summary, label) = (title(&shown.event.summary), calendar_label(calendar));
        let when = when_line(&shown.event, &self.ctx.clock);
        let mut rows = delete_rows(&summary, when.as_deref(), &label, told);
        let details = rows.split_off(1);
        let doomed = DeleteBox::new(summary, details, shown.event.recurring);
        self.modal = Some(Modal::Delete(doomed));
        self.editing.stage = Stage::Delete(Box::new(Doomed::Stored(shown)));
        Vec::new()
    }

    /// The delete box answered yes: `calendar.delete` with grace for the event it was opened
    /// on, in `scope`, or the new event taken back, whatever is chosen now.
    pub(super) fn delete_chosen(&mut self, scope: WriteScope) -> Vec<Effect> {
        let doomed = match std::mem::take(&mut self.editing.stage) {
            Stage::Delete(doomed) => *doomed,
            other => {
                self.editing.stage = other;
                return Vec::new();
            }
        };
        self.editing.sent += 1;
        let seq = self.editing.sent;
        let (effect, title, series) = match doomed {
            Doomed::Stored(shown) => {
                let request = CalendarDeleteRequest {
                    event: shown.event.id,
                    scope,
                    grace: true,
                    client_token: client_token(),
                };
                let series = scope == WriteScope::Series;
                let title = title(&shown.event.summary);
                (self.ctx.link.delete(request, seq), title, series)
            }
            Doomed::New { row, title } => (self.ctx.link.remove_new(row, seq), title, false),
        };
        self.editing.waiting = Some(Waiting { seq, title, series });
        vec![effect]
    }

    /// The waiting deletion or removal, taken, when `seq` is it.
    fn newest(&mut self, seq: u64) -> Option<Waiting> {
        self.editing.waiting.take_if(|waiting| waiting.seq == seq)
    }

    /// `calendar.delete` answered: the newest deletion's notice, and `z` can take it back; an
    /// older one a later `x` replaced says nothing. A refusal always says why.
    pub(super) fn deleted(&mut self, seq: u64, result: Result<CalendarWriteResponse, OpError>) {
        let newest = self.newest(seq);
        let written = match result {
            Ok(written) => written,
            Err(error) => return self.change_failed("Could not delete the event", &error),
        };
        let Some(Waiting { title, series, .. }) = newest else {
            return;
        };
        self.answers
            .set_write(LastWrite::new(written.row, None, self.tick));
        let key = self.ctx.keymap.label(Action::GlobalUndo);
        let series = if series { " for the series" } else { "" };
        let text = format!("deleted \"{title}\"{series} · {key} undoes");
        self.status.notify_for(text, self.tick, UNDO_TICKS);
    }

    /// `calendar.undo` for a new event answered. When an earlier try may have added it,
    /// `:errors` lists that first, so the notice stays on the removal; a `z` that held the row
    /// is spent. Too late says what to do instead.
    pub(super) fn removed(&mut self, seq: u64, result: Result<CalendarUndoResponse, OpError>) {
        let newest = self.newest(seq);
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => return self.change_failed("Could not remove the new event", &error),
        };
        if !answer.in_doubt.is_empty() {
            let now = self.ctx.clock.now();
            self.status.error(UNDO_DOUBT.to_string(), now, self.tick);
        }
        let held = (self.answers.write_record())
            .is_some_and(|last| last.rows.iter().any(|row| answer.undone.contains(&row.row)));
        if held {
            self.answers.last = None;
        }
        let Some(Waiting { title, .. }) = newest else {
            return;
        };
        if answer.undone.is_empty() {
            self.status.notify(TOO_LATE, self.tick);
        } else {
            let text = format!("removed the new event \"{title}\"");
            self.status.notify(text, self.tick);
        }
    }
}
