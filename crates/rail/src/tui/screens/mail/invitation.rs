//! Mail's part in invitations: the hint the reader puts after an invitation's waiting answer,
//! and the notice when a calendar change fails while the calendar screen is not in front.

use std::collections::HashMap;
use std::slice;

use rail_core::ops::AccountSyncStatus;

use super::MailScreen;
use crate::tui::data::DaemonEvent;
use crate::tui::keys::Action;
use crate::tui::screens::reader::AnswerHint;
use crate::tui::text::escape;

/// The last `calendar.writes.failed` each account's status brought, by the account's address:
/// a rise from it gives mail's notice (`calendar_writes`).
pub(super) type FailedWrites = HashMap<String, u64>;

impl MailScreen {
    /// What follows an invitation's waiting answer in the thread of `account_id`: that the
    /// account's calendar is off (as its pushed status says, unknown counting as off), else the
    /// first key that answers; `None` with no key bound or an account no longer configured.
    pub(super) fn answer_hint(&self, account_id: i64) -> Option<AnswerHint> {
        let entry = self.accounts.get(self.account_index_of(account_id)?)?;
        let status = self.status.status_of(entry);
        if status.and_then(|s| s.calendar.as_ref()).is_none() {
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
            DaemonEvent::Lost(_) | DaemonEvent::Refreshed(_) | DaemonEvent::Woke(_) => return,
        };
        for status in statuses {
            let Some(calendar) = &status.calendar else {
                continue;
            };
            let failed = calendar.writes.failed;
            let before = self.failed_writes.insert(status.address.clone(), failed);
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

#[cfg(test)]
#[path = "invitation_tests.rs"]
mod tests;
