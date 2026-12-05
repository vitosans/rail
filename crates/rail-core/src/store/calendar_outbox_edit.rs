//! Which queued changes a save may take the place of, or give back to be edited again: one
//! rule for `replaces` and `calendar.change`, the write that swaps a row for its replacement in
//! one transaction, and the reads the event writes need. `calendar_outbox` re-exports them.
//!
//! A new event is in doubt when a try of it ended without Rail learning the provider's answer.
//! One that is not in doubt had every try end in an answer Rail read, or no try at all, so its
//! text cannot have reached the provider, and a replacement may keep its key. One in doubt is
//! never taken: a replacement under the same key could meet the earlier event.

use rusqlite::{OptionalExtension, Transaction, params};

use super::calendar::CalendarRow;
use super::calendar_outbox::enqueue;
use super::calendar_outbox_row::{
    COLUMNS, CalendarOutboxKind, CalendarOutboxRow, CalendarOutboxState, NewCalendarWrite, read_row,
};
use super::{Store, StoreError};
use crate::calendar::change::CREATE_GONE;
use crate::ops::RowToken;

/// Who would take a queued change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditBy<'a> {
    /// `calendar.change`, which gives the change back to be edited again.
    Change,
    /// A new event of the account's calendar `calendar_remote`, saved again.
    ReplaceCreate {
        account_id: i64,
        calendar_remote: &'a str,
    },
    /// A change to stored event `event_id`, saved again.
    ReplaceUpdate { event_id: i64 },
}

/// Why a queued change cannot be taken, in the order the rule judges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditRefusal {
    /// Not one the taker may edit: an answer, a deletion, a waiting change, a change this build
    /// cannot read, or another kind, account, calendar or event than the taker's.
    NotHere,
    /// Being sent, or sent.
    Sending,
    /// A waiting new event a try of which ended without Rail learning the answer.
    Unsettled,
    /// A failed new event an earlier try may have added.
    MayHaveAdded,
    /// A failed new event an earlier try added, which was deleted or moved since.
    Gone,
}

/// What a replace did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceOutcome {
    /// The new row, or the row already queued with its token.
    Queued { row: i64 },
    /// The replaced row is gone, or its token is not the row's.
    Missing,
    /// The replaced row cannot be taken now; nothing was written.
    Refused(EditRefusal),
}

/// Whether `row` alone can be given back to be edited: a new event not in doubt that waits or
/// failed, or a failed change. `calendar.writes` lists it so, and every taker judges by it.
///
/// # Errors
/// Why it cannot.
pub(crate) fn row_editable(row: &CalendarOutboxRow) -> Result<(), EditRefusal> {
    use CalendarOutboxKind::{Create, Delete, Respond, Update};
    use CalendarOutboxState::{Failed, Inflight, Pending, Sent};
    match (row.kind, row.state) {
        (Respond | Delete, _) => Err(EditRefusal::NotHere),
        _ if row.change.is_none() => Err(EditRefusal::NotHere),
        (_, Inflight | Sent) => Err(EditRefusal::Sending),
        (Update, Pending) => Err(EditRefusal::NotHere),
        (Update, Failed) => Ok(()),
        (Create, _) if !row.in_doubt => Ok(()),
        (Create, Pending) => Err(EditRefusal::Unsettled),
        (Create, Failed) if row.last_error.as_deref() == Some(CREATE_GONE) => {
            Err(EditRefusal::Gone)
        }
        (Create, Failed) => Err(EditRefusal::MayHaveAdded),
    }
}

/// The store id of the calendar `row` was queued for, among its account's `calendars`; none
/// once the store no longer holds that calendar, when no taker may have the row.
#[must_use]
pub fn held_calendar(row: &CalendarOutboxRow, calendars: &[CalendarRow]) -> Option<i64> {
    (calendars.iter())
        .find(|calendar| calendar.remote_id == row.calendar_remote)
        .map(|calendar| calendar.id)
}

/// Whether `by` may take `row`. Only a new event of the taker's own calendar replaces a new
/// event, and only a change to the taker's own event replaces a change; any other kind,
/// account, calendar or event is refused before the row's state is looked at.
///
/// # Errors
/// Why `row` cannot be taken.
pub fn edit_rule(row: &CalendarOutboxRow, by: EditBy<'_>) -> Result<(), EditRefusal> {
    let fits = match by {
        EditBy::Change => true,
        EditBy::ReplaceCreate {
            account_id,
            calendar_remote,
        } => {
            row.kind == CalendarOutboxKind::Create
                && row.account_id == account_id
                && row.calendar_remote == calendar_remote
        }
        EditBy::ReplaceUpdate { event_id } => {
            row.kind == CalendarOutboxKind::Update && row.event_id == Some(event_id)
        }
    };
    if !fits {
        return Err(EditRefusal::NotHere);
    }
    row_editable(row)
}

/// Who `new` is as a taker: a new event of its calendar, or a change to its event. An answer
/// or a deletion takes nothing.
fn taker(new: &NewCalendarWrite) -> Option<EditBy<'_>> {
    match CalendarOutboxKind::of(&new.change) {
        CalendarOutboxKind::Create => Some(EditBy::ReplaceCreate {
            account_id: new.account_id,
            calendar_remote: &new.calendar_remote,
        }),
        CalendarOutboxKind::Update => {
            (new.event_id).map(|event_id| EditBy::ReplaceUpdate { event_id })
        }
        CalendarOutboxKind::Respond | CalendarOutboxKind::Delete => None,
    }
}

/// Queue `new` in place of the row `replaces` names, in the caller's transaction. A token
/// already in the outbox answers with its row and takes nothing. The row is judged again here,
/// since a claim or a try ending in doubt may have come since the handler looked; one `new`
/// may not take writes nothing. The row is deleted first, then `new` is queued, a new event
/// taking the replaced one's key and chosen id, so the key's index never sees two rows.
pub(crate) fn replace(
    tx: &Transaction,
    new: &NewCalendarWrite,
    replaces: &RowToken,
    now: i64,
) -> Result<ReplaceOutcome, StoreError> {
    if let Some(row) = queued_with(tx, &new.client_token)? {
        return Ok(ReplaceOutcome::Queued { row });
    }
    let Some(old) = with_token(tx, replaces)? else {
        return Ok(ReplaceOutcome::Missing);
    };
    let judged = taker(new).map_or(Err(EditRefusal::NotHere), |by| edit_rule(&old, by));
    if let Err(refusal) = judged {
        return Ok(ReplaceOutcome::Refused(refusal));
    }
    tx.execute("DELETE FROM calendar_outbox WHERE id = ?1", [old.id])?;
    let row = if old.kind == CalendarOutboxKind::Create {
        let kept = NewCalendarWrite {
            create_key: old.create_key,
            event_remote: old.event_remote,
            ..new.clone()
        };
        enqueue(tx, &kept, now)?
    } else {
        enqueue(tx, new, now)?
    };
    Ok(ReplaceOutcome::Queued { row })
}

/// The id of the row queued with `client_token`.
fn queued_with(tx: &Transaction, client_token: &str) -> Result<Option<i64>, StoreError> {
    Ok(tx
        .query_row(
            "SELECT id FROM calendar_outbox WHERE client_token = ?1",
            [client_token],
            |r| r.get(0),
        )
        .optional()?)
}

/// The row `token` names, when it carries that token.
fn with_token(tx: &Transaction, token: &RowToken) -> Result<Option<CalendarOutboxRow>, StoreError> {
    let sql = format!("SELECT {COLUMNS} FROM calendar_outbox WHERE id = ?1 AND client_token = ?2");
    let read = tx.query_row(&sql, params![token.row, token.client_token], read_row);
    Ok(read.optional()?)
}

impl Store {
    /// Calendar outbox row `id`, in any state; `None` when there is none.
    ///
    /// # Errors
    /// The store's, or a row whose kind, scope or state this build does not name.
    pub fn calendar_row(&self, id: i64) -> Result<Option<CalendarOutboxRow>, StoreError> {
        let sql = format!("SELECT {COLUMNS} FROM calendar_outbox WHERE id = ?1");
        Ok(self.conn.query_row(&sql, [id], read_row).optional()?)
    }

    /// The id of the row queued with `client_token`, whichever account it is for.
    ///
    /// # Errors
    /// The store's.
    pub fn calendar_row_queued_with(&self, client_token: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM calendar_outbox WHERE client_token = ?1",
                [client_token],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Whether a deletion of the account's event `event_remote` (of series `series_remote`) in
    /// its calendar `calendar_remote` waits, is being sent, or was sent and not yet shown: one
    /// of that occurrence, or of its whole series. These are the rows a read hides it by.
    ///
    /// # Errors
    /// The store's.
    pub fn delete_waiting(
        &self,
        account_id: i64,
        calendar_remote: &str,
        event_remote: &str,
        series_remote: Option<&str>,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM calendar_outbox
               WHERE account_id = ?1 AND calendar_remote = ?2 AND kind = 'delete'
                 AND state IN ('pending', 'inflight', 'sent')
                 AND (event_remote = ?3 OR (scope = 'series' AND series_remote = ?4)))",
            params![account_id, calendar_remote, event_remote, series_remote],
            |r| r.get(0),
        )?)
    }
}
