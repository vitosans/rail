//! Mail's part in invitations: `y` in the reader (which message's invitation it answers, or the
//! notice saying why it cannot), sending the answer through the calendar link with grace, the
//! hint the reader puts after an invitation's waiting answer, and the notice when a calendar
//! change fails while the calendar screen is not in front. The link's answers are the
//! actions' (`actions/calendar_answers.rs`).

use std::collections::HashMap;
use std::slice;

use rail_core::calendar::invitation::InviteMethod;
use rail_core::calendar::model::Answer;
use rail_core::ops::{AccountSyncStatus, CalendarRespondRequest, RespondTarget, client_token};
use rail_core::store::invitation_view::InvitationView;
use rail_core::store::view::MessageView;

use super::{AccountEntry, MailScreen};
use crate::tui::app::Effect;
use crate::tui::data::DaemonEvent;
use crate::tui::keys::Action;
use crate::tui::modals::{AnswerBox, Modal};
use crate::tui::screens::calendar::note_prompt;
use crate::tui::screens::reader::{AnswerHint, Reader, answer_form};
use crate::tui::text::escape;

const NO_INVITATION: &str = "This conversation has no invitation to answer.";
const CANCELLED: &str = "This event was cancelled.";
const OUTDATED: &str = "A newer invitation for this event has arrived; answer that one.";

/// Mail's invitation state.
#[derive(Default)]
pub(super) struct Invitations {
    /// The last `calendar.writes.failed` each account's status brought, by the account's
    /// address: a rise from it gives `calendar_writes`'s notice.
    failed: HashMap<String, u64>,
    /// The message whose invitation the open answer box, or the note prompt after it, answers.
    answering: Option<i64>,
}

impl Invitations {
    /// The box or its note prompt closed without an answer: it answers nothing now.
    pub(super) fn stop_answering(&mut self) {
        self.answering = None;
    }
}

impl MailScreen {
    /// `y` in the reader: the answer box for the invitation of the cursor's message, else of the
    /// thread's newest message that has one, by receive time (a SEQUENCE compares only within
    /// one meeting); or the notice saying why not. Nothing is sent.
    pub(super) fn answer_invitation(&mut self) -> Vec<Effect> {
        let Some(reader) = self.reader.as_ref() else {
            return Vec::new();
        };
        let chosen = chosen_invitation(reader);
        let account_id = reader.detail().account_id;
        if let Some(text) = self.refusal(chosen.map(|(_, view)| view), account_id) {
            self.status.notify(text, self.tick);
            return Vec::new();
        }
        if let Some((message, view)) = chosen {
            let answer_box = AnswerBox::invitation(answer_form(view, &self.ctx.clock));
            self.invitations.answering = Some(message);
            self.modal = Some(Modal::Answer(answer_box));
        }
        Vec::new()
    }

    /// Why `view`, in the thread of `account_id`, cannot be answered from here, checked in this
    /// order: none, cancelled, outdated, the account's calendar off. `None` when it can.
    fn refusal(&self, view: Option<&InvitationView>, account_id: i64) -> Option<String> {
        let Some(view) = view else {
            return Some(NO_INVITATION.to_string());
        };
        if view.method == InviteMethod::Cancel {
            return Some(CANCELLED.to_string());
        }
        if view.outdated {
            return Some(OUTDATED.to_string());
        }
        let entry = self.accounts.get(self.account_index_of(account_id)?)?;
        if self.calendar_on(entry) {
            return None;
        }
        let label = escape(&entry.label);
        let calendar = self.ctx.keymap.label(Action::CalendarSwitch);
        let palette = self.ctx.keymap.label(Action::GlobalPalette);
        Some(format!(
            "Calendar off for {label}: {calendar}, then {palette} and choose \"Turn the calendar \
             on for {label}\"."
        ))
    }

    /// The box's or the note prompt's answer, which closes it: `calendar.respond`, with grace,
    /// for the invitation of the message the box was opened on, through the calendar link. The
    /// answer is the record `z` takes back from now.
    pub(super) fn send_invitation_answer(
        &mut self,
        answer: Answer,
        series: bool,
        note: Option<String>,
    ) -> Vec<Effect> {
        self.recheck_answering();
        self.modal = None;
        let Some(message) = self.invitations.answering.take() else {
            return Vec::new();
        };
        let request = CalendarRespondRequest {
            target: RespondTarget::Invitation { message, series },
            answer,
            note,
            grace: true,
            client_token: client_token(),
        };
        let seq = self.calendar_record();
        vec![self.ctx.calendar.respond_for_mail(request, seq)]
    }

    /// The message the open box or its note prompt answers, looked up again in the reader's
    /// thread: when it can no longer be answered (gone, no invitation, cancelled, outdated, the
    /// calendar off) the modal closes with the notice saying why; else an open box is drawn
    /// again from it.
    pub(super) fn recheck_answering(&mut self) {
        let (Some(message), Some(reader)) = (self.invitations.answering, self.reader.as_ref())
        else {
            return;
        };
        let detail = reader.detail();
        let found = detail.messages.iter().find(|m| m.id == message);
        let view = found.and_then(|m| m.invitation.as_ref());
        if let Some(text) = self.refusal(view, detail.account_id) {
            self.modal = None;
            self.invitations.answering = None;
            self.status.notify(text, self.tick);
            return;
        }
        let redrawn = view.map(|view| AnswerBox::invitation(answer_form(view, &self.ctx.clock)));
        if let (Some(answer_box), Some(Modal::Answer(_))) = (redrawn, &self.modal) {
            self.modal = Some(Modal::Answer(answer_box));
        }
    }

    /// `A`, `T` or `D` in the box: the calendar's note prompt in its place, whose `Enter` sends
    /// the answer.
    pub(super) fn ask_invitation_note(&mut self, answer: Answer, series: bool) -> Vec<Effect> {
        self.modal = Some(note_prompt(answer, series));
        Vec::new()
    }

    /// The account's calendar is on, as its pushed status says; unknown counts as off.
    fn calendar_on(&self, entry: &AccountEntry) -> bool {
        let status = self.status.status_of(entry);
        status.and_then(|s| s.calendar.as_ref()).is_some()
    }

    /// What follows an invitation's waiting answer in the thread of `account_id`: that the
    /// account's calendar is off (as its pushed status says, unknown counting as off), else the
    /// first key that answers; `None` with no key bound or an account no longer configured.
    pub(super) fn answer_hint(&self, account_id: i64) -> Option<AnswerHint> {
        let entry = self.accounts.get(self.account_index_of(account_id)?)?;
        if !self.calendar_on(entry) {
            return Some(AnswerHint::CalendarOff(entry.label.clone()));
        }
        let key = self.ctx.keymap.bindings(Action::CalendarAnswer).first()?;
        Some(AnswerHint::Key(key.to_string()))
    }

    /// The calendar's failed changes in the statuses `event` brings, recorded per account. A
    /// status without a calendar (the calendar off, or an engine just started whose calendar
    /// has not put its status up yet) is skipped and keeps the count recorded before. A rise
    /// from that count, in a push while the calendar screen is not in front, gives the notice
    /// once; an account's first count, a connection's statuses and a fall only record. The
    /// calendar screen in front shows its own notice.
    pub(in crate::tui::screens) fn calendar_writes(
        &mut self,
        event: &DaemonEvent,
        calendar_shown: bool,
    ) {
        let (statuses, pushed) = match event {
            DaemonEvent::Connected(statuses) => (statuses.as_slice(), false),
            DaemonEvent::Progress(status) => (slice::from_ref(status.as_ref()), true),
            DaemonEvent::Lost(_)
            | DaemonEvent::Refreshed(_)
            | DaemonEvent::Woke(_)
            | DaemonEvent::SplitChanged(_)
            | DaemonEvent::SplitStatus(_)
            | DaemonEvent::SplitTraining(_) => return,
        };
        for status in statuses {
            let Some(calendar) = &status.calendar else {
                continue;
            };
            let failed = calendar.writes.failed;
            let before = (self.invitations.failed).insert(status.address.clone(), failed);
            let rose = before.is_some_and(|before| failed > before);
            if rose && pushed && !calendar_shown {
                self.not_sent_notice(status);
            }
        }
    }

    /// `Not sent: a calendar change for work. C, then :errors, says why.`, with the account's
    /// label (escaped) and the key that shows the calendar.
    fn not_sent_notice(&mut self, status: &AccountSyncStatus) {
        let entry =
            (self.accounts.iter()).find(|a| a.address.eq_ignore_ascii_case(&status.address));
        let label = entry.map_or(status.name.as_str(), |a| a.label.as_str());
        let key = self.ctx.keymap.label(Action::CalendarSwitch);
        let text = format!(
            "Not sent: a calendar change for {}. {key}, then :errors, says why.",
            escape(label)
        );
        self.status.notify(text, self.tick);
    }
}

/// The cursor's message when it has an invitation, else the thread's newest message that has
/// one, by receive time: its id and its invitation.
fn chosen_invitation(reader: &Reader) -> Option<(i64, &InvitationView)> {
    let has_one = |m: &&MessageView| m.invitation.is_some();
    let messages = &reader.detail().messages;
    let newest = || {
        messages
            .iter()
            .filter(has_one)
            .max_by_key(|m| m.internal_date)
    };
    let message = reader.message_at_cursor().filter(has_one).or_else(newest)?;
    Some((message.id, message.invitation.as_ref()?))
}

#[cfg(test)]
#[path = "invitation_tests.rs"]
mod tests;
