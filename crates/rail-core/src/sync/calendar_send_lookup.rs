//! The calendar task's lookups of a new event by its create key. A try of a create that ended
//! without Rail learning the answer leaves the row in doubt: the event may exist. So a resend
//! looks the key up first, a failure about to give up on a row in doubt looks once, and so does
//! a create whose answer named no usable id or said the key was used. A found event settles the
//! row as sent. A lookup counts no attempt of its own and sends nothing.

use super::calendar::CalendarTask;
use super::calendar_send::{Called, Unsent};
use super::calendar_send_event::{in_doubt, refused, went};
use crate::calendar::change::{CREATE_GONE, NOT_RESENT};
use crate::config::AccountKind;
use crate::provider::ProviderError;
use crate::provider::calendar::KeyLookup;
use crate::store::calendar_outbox::CalendarOutboxRow;
use crate::store::outbox::{Failure, MAX_ATTEMPTS};

impl CalendarTask {
    /// Before a resend of `row`, which is in doubt: the lookup of `key`. A found event is sent
    /// with no post; one deleted since fails, still in doubt; a failed lookup is the refusal
    /// (the row backs off, or waits for a login), still in doubt. `None` when nothing was
    /// found and the event goes again under the same key: always on Google, whose absence is
    /// trusted, and on Microsoft 365 only when the user retried the row (its claim carries no
    /// first claim); otherwise Microsoft 365's absence fails the row, still in doubt.
    pub(super) async fn look_before_post(
        &self,
        row: &CalendarOutboxRow,
        key: &str,
    ) -> Option<Called> {
        match self.look_up(row, key).await {
            Ok(KeyLookup::Live(id)) => Some(went(Some(id))),
            Ok(KeyLookup::Gone) => Some(in_doubt(ProviderError::permanent(CREATE_GONE))),
            Ok(KeyLookup::Absent) if self.trusts_absence(row) => None,
            Ok(KeyLookup::Absent) => Some(in_doubt(ProviderError::permanent(NOT_RESENT))),
            Err(error) => Some(refused(error)),
        }
    }

    /// Whether an absent lookup of `row` lets it go again: on Google, or on a Microsoft 365
    /// row the user retried.
    fn trusts_absence(&self, row: &CalendarOutboxRow) -> bool {
        self.parts.kind == AccountKind::Gmail || row.inflight_at.is_none()
    }

    /// After a 2xx that named no id Rail can use: the event was made, so the row is sent and
    /// never posted again; one lookup names the event when it can.
    pub(super) async fn find_made(&self, row: &CalendarOutboxRow, key: &str) -> Called {
        let found = match self.look_up(row, key).await {
            Ok(KeyLookup::Live(id)) => Some(id),
            Ok(KeyLookup::Gone | KeyLookup::Absent) | Err(_) => None,
        };
        went(found)
    }

    /// After the provider said `key` was used before (`error` says how): on Microsoft 365 one
    /// lookup first, a found event being sent. Otherwise, and always on Google, whose answer
    /// already read the key, the row settles with `error`, in doubt. `looked` says whether a
    /// lookup already ran in this send.
    pub(super) async fn after_taken(
        &self,
        row: &CalendarOutboxRow,
        key: &str,
        error: ProviderError,
        looked: bool,
    ) -> Called {
        if self.parts.kind == AccountKind::M365 {
            if let Ok(KeyLookup::Live(id)) = self.look_up(row, key).await {
                return went(Some(id));
            }
            return in_doubt(error);
        }
        self.before_failing(row, key, in_doubt(error), looked).await
    }

    /// `called` as it settles `row`, unless it would fail a create in doubt (one that was, or
    /// that this try leaves so) and no lookup ran in this send (`looked`): then one lookup
    /// first, and a found event is sent instead.
    pub(super) async fn before_failing(
        &self,
        row: &CalendarOutboxRow,
        key: &str,
        called: Called,
        looked: bool,
    ) -> Called {
        if looked || !self.fails_in_doubt(row, &called) {
            return called;
        }
        match self.look_up(row, key).await {
            Ok(KeyLookup::Live(id)) => went(Some(id)),
            Ok(KeyLookup::Gone | KeyLookup::Absent) | Err(_) => called,
        }
    }

    /// Whether `called` moves `row` to failed, a permanent refusal or a transient one at its
    /// last attempt, while the new event is in doubt.
    fn fails_in_doubt(&self, row: &CalendarOutboxRow, called: &Called) -> bool {
        let (error, doubt) = match &called.result {
            Err(Unsent::InDoubt(error)) => (error, true),
            Err(Unsent::Refused(error)) => (error, row.in_doubt),
            Ok(_) | Err(Unsent::Unsendable(_) | Unsent::Conflicted(_)) => return false,
        };
        let last = row.attempts.saturating_add(1) >= MAX_ATTEMPTS;
        doubt
            && match self.failure(row, error) {
                Some(Failure::Permanent(_)) => true,
                Some(Failure::Transient { .. }) => last,
                None => false,
            }
    }

    /// The lookup of `row`'s create key `key`, logged with the row id and the outcome.
    async fn look_up(
        &self,
        row: &CalendarOutboxRow,
        key: &str,
    ) -> Result<KeyLookup, ProviderError> {
        let found = self.parts.calendar.created(&row.calendar_remote, key).await;
        let outcome = match &found {
            Ok(KeyLookup::Live(_)) => "live",
            Ok(KeyLookup::Gone) => "gone",
            Ok(KeyLookup::Absent) => "absent",
            Err(error) => error.code(),
        };
        tracing::info!(account = %self.parts.name, row = row.id, outcome, "a new event was looked up by its key");
        found
    }
}
