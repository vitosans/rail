//! `e` (`calendar.edit`) on the chosen event: the checks, the event read afresh, the scope box
//! for a repeating event, its file in the chosen mode, and the review of the changes. A waiting
//! or failed change opens again through `reopen`. A read whose answer has lost its place (a
//! later key, another choice, the screen hidden) is dropped.

use rail_core::config::AccountKind;
use rail_core::ops::{
    CalendarChangeResponse, CalendarInfo, CalendarUpdateRequest, EventChanges, EventDetail,
    EventSummary, OpError, RowToken, TEAMS_DESCRIPTION, WriteKind, WriteScope, WriteState,
    calendar_label, client_token, edit_refusal, meeting_refusal,
};

use super::CalendarScreen;
use super::details::{title, when_line};
use super::editing::{Opened, Purpose, Saved, Stage, Write, file_message};
use super::new_event::UNREAD;
use crate::tui::app::Effect;
use crate::tui::event_file::changes::changes;
use crate::tui::event_file::summary::{update_notes, update_rows};
use crate::tui::event_file::{FileContext, FileMode, Outcome, UNCHANGED, render};
use crate::tui::modals::{EventReview, Modal, ScopeBox};
use crate::tui::screens::mail::AccountEntry;
use crate::tui::screens::mail::status::error_line;

/// The notice while a read for a change is out.
pub(super) const READING: &str = "Reading the event…";

/// What a read for a change is for.
pub(super) enum Next {
    /// `e`: the scope box or the file.
    Edit,
    /// `x`: the delete box.
    Delete,
    /// `calendar.change` for the queued change `.0`.
    Change(RowToken),
    /// The event of the failed change `row`, which `change` gave back.
    Reopen {
        row: RowToken,
        change: Box<CalendarChangeResponse>,
    },
}

/// `calendar.update` for `changes` to `shown` in `scope`, with grace and a new token. A change
/// to a whole series keeps no etag.
pub(super) fn update_request(
    shown: &EventDetail,
    scope: WriteScope,
    changes: &EventChanges,
    zone: String,
    replaces: Option<&RowToken>,
) -> CalendarUpdateRequest {
    CalendarUpdateRequest {
        event: shown.event.id,
        scope,
        base_etag: shown.etag.clone().filter(|_| scope == WriteScope::One),
        changes: changes.clone(),
        zone,
        replaces: replaces.cloned(),
        grace: true,
        client_token: client_token(),
    }
}

/// The file mode for a change in `scope`.
pub(super) fn mode_of(scope: WriteScope) -> FileMode {
    match scope {
        WriteScope::One => FileMode::EditOne,
        WriteScope::Series => FileMode::EditSeries,
    }
}

/// A deletion of `event` is waiting or being sent: nothing else may change it.
pub(super) fn delete_waiting(event: &EventSummary) -> bool {
    (event.write.as_ref()).is_some_and(|mark| {
        mark.kind == WriteKind::Delete
            && matches!(mark.state, WriteState::Queued | WriteState::Sending)
    })
}

/// Whether `e` and `x` act on `event` at all: a stored event, or a new event whose create
/// still waits. One being sent, sent, failed or unmarked only refuses.
pub(super) fn takes_change_keys(event: &EventSummary) -> bool {
    let waiting = (WriteKind::Create, WriteState::Queued);
    event.id >= 0 || (event.write.as_ref()).is_some_and(|mark| (mark.kind, mark.state) == waiting)
}

/// Why the calendar cannot take `changes` to `shown`, in the daemon's words: a meeting it
/// cannot make, or a description changed on a Microsoft 365 event with a meeting link.
fn change_refusal(opened: &Opened, shown: &EventDetail, changes: &EventChanges) -> Option<String> {
    let (kind, calendar) = (opened.context.provider, &opened.calendar);
    let label = calendar_label(calendar);
    let meeting = (changes.meeting)
        .and_then(|meeting| meeting_refusal(kind, meeting, calendar.can_meet, &label));
    let teams = kind == AccountKind::M365
        && changes.description.is_some()
        && shown.event.join_url.is_some();
    meeting.or_else(|| teams.then(|| TEAMS_DESCRIPTION.to_string()))
}

impl CalendarScreen {
    /// The chosen event for `e` or `x`, after a read still out is dropped. Nothing chosen, and
    /// the calendars not read yet, say so; `Err` holds what to return then.
    pub(super) fn event_to_write(&mut self) -> Result<EventSummary, Vec<Effect>> {
        self.drop_read();
        if self.choice.id.is_none() {
            let text = self.choose_first();
            return Err(self.refuse(text));
        }
        if let Some(asked) = self.calendars_unread() {
            self.status.notify(UNREAD, self.tick);
            return Err(asked);
        }
        self.chosen_event().cloned().ok_or_else(Vec::new)
    }

    /// Why `event` cannot be changed or deleted, in the daemon's words: a read-only calendar,
    /// an event the account does not organize, or a deletion waiting or being sent.
    pub(super) fn write_refusal(&self, event: &EventSummary) -> Option<String> {
        let calendar = self.calendar_info(event.calendar_id)?;
        edit_refusal(calendar, Some(event), delete_waiting(event))
    }

    /// `words` as the notice, and nothing sent.
    pub(super) fn refuse(&mut self, words: impl Into<String>) -> Vec<Effect> {
        self.status.notify(words, self.tick);
        Vec::new()
    }

    /// A read or write for a change failed: the error notice, `what`, then why.
    pub(super) fn change_failed(&mut self, what: &str, error: &OpError) {
        tracing::warn!(code = ?error.code, "a calendar change request failed");
        let text = format!("{what}: {}", error_line(error));
        self.status.error(text, self.ctx.clock.now(), self.tick);
    }

    /// Calendar `id` and its account, when `calendar.list` gave it and Rail has the account.
    pub(super) fn calendar_account(&self, id: i64) -> Option<(&CalendarInfo, &AccountEntry)> {
        let calendar = self.calendar_info(id)?;
        let account = self.accounts.iter().find(|a| a.name == calendar.account)?;
        Some((calendar, account))
    }

    /// Calendar `id` and the file context for `mode` on it: the clock's zone, the account's
    /// address and kind, and a meeting offered where the calendar can make one.
    pub(super) fn file_context(
        &self,
        id: i64,
        mode: FileMode,
    ) -> Option<(CalendarInfo, FileContext)> {
        let (calendar, account) = self.calendar_account(id)?;
        let context = FileContext {
            mode,
            zone: self.zone_name()?,
            own_address: account.address.clone(),
            offer_meeting: calendar.can_meet == Some(true),
            provider: account.kind,
        };
        Some((calendar.clone(), context))
    }

    /// `e`: the checks, then the event read afresh. A new event Rail is still adding, and a
    /// change to the event that failed, open from the queued change instead.
    pub(super) fn edit_event(&mut self) -> Vec<Effect> {
        let event = match self.event_to_write() {
            Ok(event) => event,
            Err(effects) => return effects,
        };
        if event.id < 0 {
            return self.edit_provisional(event.write);
        }
        if let Some(refusal) = self.write_refusal(&event) {
            return self.refuse(refusal);
        }
        match event.write {
            Some(mark) if (mark.kind, mark.state) == (WriteKind::Update, WriteState::Failed) => {
                self.read_change(mark.row)
            }
            _ => self.read_event(event.id, Next::Edit),
        }
    }

    /// A new read out for `next`, the notice saying so: its number. A note read still out is
    /// dropped.
    pub(super) fn next_read(&mut self, next: Next) -> u64 {
        self.drop_note_read();
        self.editing.sent += 1;
        self.editing.stage = Stage::Reading(self.editing.sent, next);
        self.status.notify(READING, self.tick);
        self.editing.sent
    }

    /// A read still out, the event's or the note's, is dropped, and its notice with it.
    pub(super) fn drop_read(&mut self) {
        self.editing.drop_read();
        self.status.dismiss(READING);
        self.drop_note_read();
    }

    /// What read `seq` was for, when it is the one out. Its notice goes either way; a box opened
    /// over the screen while it was out keeps its keys, so the answer is dropped.
    pub(super) fn answered_read(&mut self, seq: u64) -> Option<Next> {
        let next = self.editing.take_read(seq)?;
        self.drop_read();
        let covered = self.modal.is_some() || self.sign_in.is_some();
        (!covered).then_some(next)
    }

    /// The stored event `event` read afresh, for `next`.
    pub(super) fn read_event(&mut self, event: i64, next: Next) -> Vec<Effect> {
        let seq = self.next_read(next);
        vec![self.ctx.link.read_for_write(event, seq)]
    }

    /// A read for a change answered, when it is the one out: the checks again, as the
    /// inspector's copy may be stale, then what it was for.
    pub(super) fn read_for_write(
        &mut self,
        seq: u64,
        result: Result<Box<EventDetail>, OpError>,
    ) -> Vec<Effect> {
        let Some(next) = self.answered_read(seq) else {
            return Vec::new();
        };
        let shown = match result {
            Ok(shown) => shown,
            Err(error) => {
                self.change_failed("Could not read the event", &error);
                return Vec::new();
            }
        };
        if let Some(refusal) = self.write_refusal(&shown.event) {
            return self.refuse(refusal);
        }
        match next {
            Next::Edit => self.edit_shown(shown),
            Next::Delete => self.delete_shown(shown),
            Next::Reopen { row, change } => self.reopen_update(shown, row, *change),
            Next::Change(_) => Vec::new(),
        }
    }

    /// The fresh read for `e`: a repeating event asks the scope first.
    fn edit_shown(&mut self, shown: Box<EventDetail>) -> Vec<Effect> {
        if !shown.event.recurring {
            return self.open_edit(shown, WriteScope::One);
        }
        let when = when_line(&shown.event, &self.ctx.clock);
        let scope = ScopeBox::new(title(&shown.event.summary), when.into_iter().collect());
        self.modal = Some(Modal::Scope(scope));
        self.editing.stage = Stage::Scope(shown);
        Vec::new()
    }

    /// The scope box answered: the file for `scope`.
    pub(super) fn edit_scope(&mut self, scope: WriteScope) -> Vec<Effect> {
        match std::mem::take(&mut self.editing.stage) {
            Stage::Scope(shown) => self.open_edit(shown, scope),
            other => {
                self.editing.stage = other;
                Vec::new()
            }
        }
    }

    /// `shown`'s file for `scope`, and the editor on it.
    fn open_edit(&mut self, shown: Box<EventDetail>, scope: WriteScope) -> Vec<Effect> {
        let calendar = shown.event.calendar_id;
        let Some((calendar, context)) = self.file_context(calendar, mode_of(scope)) else {
            return self.not_held();
        };
        let text = render(&shown, &context);
        let key = format!("event-{}-{}", shown.event.id, std::process::id());
        let replaces = None;
        let purpose = Purpose::Update {
            shown,
            scope,
            replaces,
        };
        self.open_file(&key, calendar, context, text, purpose)
    }

    /// A change's saved file: its first error alone, `UNCHANGED` when it changes nothing, else
    /// its rows and notes, refused in the box when the calendar cannot take them.
    pub(super) fn review_changes(&mut self, opened: Box<Opened>, text: &str) -> Vec<Effect> {
        let Purpose::Update { shown, scope, .. } = &opened.purpose else {
            return Vec::new();
        };
        let icons = self.ctx.icons;
        let changed = match changes(shown, text, &opened.context) {
            Ok(Outcome::Changed(changed)) => changed,
            Ok(Outcome::Unchanged) => {
                drop(opened);
                return self.refuse(UNCHANGED);
            }
            Err(error) => {
                let review = EventReview::changes_error(&file_message(error), icons);
                return self.show_review(opened, review, None);
            }
        };
        let (series, zone) = (*scope == WriteScope::Series, &opened.context.zone);
        let when = when_line(&shown.event, &self.ctx.clock);
        let summary = title(&shown.event.summary);
        let rows = update_rows(&summary, when.as_deref(), series, &changed, zone);
        let guests = (shown.attendees.iter()).map(|a| (a.address.get().as_str(), a.role));
        let notes = update_notes(guests, &changed, &opened.context.own_address);
        let mut review = EventReview::changes(rows, notes, icons);
        let saved = match change_refusal(&opened, shown, &changed) {
            Some(refusal) => {
                review.set_error(refusal);
                None
            }
            None => Some(Saved {
                title: (changed.title.as_ref()).map_or(summary, |title| title.after.clone()),
                write: Write::Changes(changed),
            }),
        };
        self.show_review(opened, review, saved)
    }
}
