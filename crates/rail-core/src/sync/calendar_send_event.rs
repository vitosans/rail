//! The calendar task's sends of new events, changes and deletions. A change to one occurrence
//! is checked against a copy read just before, field by field, and sends only what that copy
//! does not show yet; a change to a whole series goes as queued unless the copy already shows
//! all of it. A new event goes under its create key. A deletion of an event already gone counts
//! as sent.

use super::calendar::CalendarTask;
use super::calendar_send::{Called, NO_EVENT, Unsent, Went, event_target, service, unsendable};
use crate::calendar::change::{CREATE_GONE, ChangeScope};
use crate::calendar::event::{EventChanges, EventDraft};
use crate::calendar::field_check::{FieldCheck, conflict_words, field_check};
use crate::provider::ProviderError;
use crate::provider::calendar::Created;
use crate::store::calendar_outbox::CalendarOutboxRow;

impl CalendarTask {
    /// Send `row`'s deletion of the event it names. One the provider no longer has is what
    /// the deletion asked for, so it counts as sent.
    pub(super) async fn send_delete(&self, row: &CalendarOutboxRow) -> Called {
        let Some(target) = event_target(row) else {
            return unsendable(NO_EVENT);
        };
        match self.parts.calendar.delete(&target).await {
            Ok(()) | Err(ProviderError::NotFound) => went(None),
            Err(error) => refused(error),
        }
    }

    /// Send `row`'s `changes`, made from the version `base_etag` and entered in `zone`. The
    /// event is read afresh first, and nothing is sent when the copy already shows every change;
    /// for a whole series, a meeting asked for counts as shown when the copy has one. Else a
    /// whole series goes as queued, on the fresh copy's version, with no version to check and no
    /// conflict; one occurrence sends what the field check leaves, and fails when a field
    /// changed elsewhere. The check takes a new description as the provider reads it back, and
    /// whether the copy has a meeting.
    pub(super) async fn send_update(
        &self,
        row: &CalendarOutboxRow,
        base_etag: Option<&str>,
        changes: &EventChanges,
        zone: &str,
    ) -> Called {
        let Some(target) = event_target(row) else {
            return unsendable(NO_EVENT);
        };
        let calendar = &self.parts.calendar;
        let fresh = match calendar.event(&target).await {
            Ok(fresh) => fresh,
            Err(error) => return refused(error),
        };
        let one = row.scope == ChangeScope::One;
        let (base, etag) = (base_etag.filter(|_| one), Some(fresh.etag.as_str()));
        let read_back = |text: &str| calendar.read_back(text);
        let meets = fresh.has_meeting;
        let changes = match field_check(changes, base, &fresh.event, etag, &read_back, meets) {
            FieldCheck::AlreadyThere => return went(None),
            FieldCheck::Send(left) if !one && meets && only_a_meeting(&left) => return went(None),
            _ if !one => changes.clone(),
            FieldCheck::Send(left) => *left,
            FieldCheck::Conflict(fields) => {
                let words = conflict_words(&fields, service(self.parts.kind));
                return unsent(Unsent::Conflicted(words));
            }
        };
        match calendar.update(&target, &changes, zone, &fresh).await {
            Ok(()) => went(None),
            Err(error) => refused(error),
        }
    }

    /// Send `row`'s new event `draft`, its times read in `zone`, under the row's create key;
    /// a row with no key is not one Rail can send. A row in doubt is looked up first. The id
    /// the provider gives is the row's event. A try that may have made the event leaves the row
    /// in doubt, and a failure about to give up on a row in doubt looks it up once first.
    pub(super) async fn send_create(
        &self,
        row: &CalendarOutboxRow,
        draft: &EventDraft,
        zone: &str,
    ) -> Called {
        let Some(key) = row.create_key.as_deref() else {
            return unsendable(NO_EVENT);
        };
        if row.in_doubt
            && let Some(settled) = self.look_before_post(row, key).await
        {
            return settled;
        }
        let looked = row.in_doubt;
        let calendar = &self.parts.calendar;
        let called = match calendar
            .create(&row.calendar_remote, draft, zone, key)
            .await
        {
            Ok(Created::Made(Some(id))) => went(Some(id)),
            Ok(Created::Made(None)) => return self.find_made(row, key).await,
            Ok(Created::Gone) => in_doubt(ProviderError::permanent(CREATE_GONE)),
            Ok(Created::Taken(error)) => return self.after_taken(row, key, error, looked).await,
            Err(error) => create_refused(error),
        };
        self.before_failing(row, key, called, looked).await
    }
}

/// How a create's own error leaves it: in doubt after a refusal that may come after the
/// provider made the event (a transient one, a conflict), with the doubt as it was after a
/// clean one (permanent, or no calendar) and after a refused login, which reached no event.
fn create_refused(error: ProviderError) -> Called {
    match error {
        ProviderError::Transient { .. } | ProviderError::Conflict => in_doubt(error),
        ProviderError::NeedsAuth { .. }
        | ProviderError::NotFound
        | ProviderError::Permanent { .. }
        | ProviderError::CursorExpired
        | ProviderError::PageTokenRejected => refused(error),
    }
}

/// Whether `left`, what the field check leaves of a change, asks for nothing but a meeting.
fn only_a_meeting(left: &EventChanges) -> bool {
    let rest = EventChanges {
        meeting: None,
        ..left.clone()
    };
    left.meeting.is_some() && rest.is_empty()
}

/// A change that went through the calendar, naming the event `found` when the send learned it.
pub(super) fn went(found: Option<String>) -> Called {
    Called {
        found,
        result: Ok(Went::Calendar),
    }
}

fn unsent(why: Unsent) -> Called {
    Called {
        found: None,
        result: Err(why),
    }
}

pub(super) fn refused(error: ProviderError) -> Called {
    unsent(Unsent::Refused(error))
}

/// A refusal that leaves a new event in doubt.
pub(super) fn in_doubt(error: ProviderError) -> Called {
    unsent(Unsent::InDoubt(error))
}
