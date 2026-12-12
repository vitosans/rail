//! The calendar outbox: the changes the user makes to a calendar, queued until the account's
//! calendar task sends them. A row is `pending` until it is claimed, `inflight` while it is sent,
//! then `sent` until a re-read of its calendar shows the change, or `failed`. A row keeps its own
//! remote ids, label and start, so it does not depend on the stored event, which a sync pass may
//! delete. Every write runs in the caller's transaction (`Store::calendar_write`).

use std::collections::BTreeSet;
use std::time::Duration;

use rusqlite::{OptionalExtension, Transaction, params};

use super::StoreError;
use super::calendar_outbox_edit::replace;
pub(crate) use super::calendar_outbox_edit::row_editable;
pub use super::calendar_outbox_edit::{
    EditBy, EditRefusal, ReplaceOutcome, edit_rule, held_calendar,
};
use super::calendar_outbox_row::{COLUMNS, read_row};
pub use super::calendar_outbox_row::{
    CalendarOutboxKind, CalendarOutboxRow, CalendarOutboxState, NewCalendarWrite,
};
use super::invitations::record_answer;
use super::outbox::{Failure, MAX_ATTEMPTS, json};
use crate::ops::{AnsweredBy, RowToken};

/// Seconds in a day: `MAX_WRITE_AGE` is set, and named to the user, in days.
const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// How long a queued change may wait to be sent, from its queuing or its retry. One still
/// unsent then fails rather than reach the provider late: after a long sign-in wait, or an
/// account removed and added again, the user may no longer want it.
pub const MAX_WRITE_AGE: Duration = Duration::from_secs(7 * SECONDS_PER_DAY);

/// How many failed rows an account keeps. A failed row stays until the user retries or undoes
/// it; past this many the oldest goes, so an account that keeps failing cannot grow the store
/// without end.
pub const MAX_FAILED_WRITES: usize = 200;

/// How many re-reads of its calendar a sent row waits for its change to show. A provider may
/// take a moment to show a change it took, and a change to an event outside the read window
/// never shows; past this many the row goes and the stored copy stands.
pub const CLEAR_AFTER_REREADS: u32 = 2;

/// One calendar outbox write, carried as `CalendarWrite::Outbox`. Its `Debug` shows no client
/// token.
#[derive(Clone, PartialEq, Eq)]
pub enum CalendarOutboxWrite {
    /// Queue a change. A token already queued answers with its row and writes nothing. Boxed:
    /// a new row is many times the size of the other writes.
    Enqueue(Box<NewCalendarWrite>),
    /// The account's next row to send, now inflight.
    Claim { account_id: i64 },
    /// The provider took the change: the row stays, `sent`, until a re-read shows it. An answer
    /// that still names no event went by mail and goes; a new event with no id stays sent. An
    /// answer to an invitation in mail is recorded on the invitation. In this write and the next
    /// two, `found` is the event the provider found for an answer to an invitation that named
    /// none, even when the answer then failed: a row still sending and naming no event takes it.
    /// In the next two writes, `doubt` says the try ended without Rail learning whether the
    /// provider made a new event: a create row is then marked in doubt (`landed`), at the
    /// write's time. Nothing marks any other kind, and nothing clears the mark.
    Sent { id: i64, found: Option<String> },
    Fail {
        id: i64,
        failure: Failure,
        found: Option<String>,
        doubt: bool,
    },
    /// Inflight back to pending, no attempt counted (the account needs a login).
    Release {
        id: i64,
        found: Option<String>,
        doubt: bool,
    },
    /// Every inflight row of the account back to pending (daemon start); a create goes in doubt.
    Recover { account_id: i64 },
    /// Take back the named rows that are still pending or failed.
    Undo { rows: Vec<RowToken> },
    /// Queue a failed row again, now.
    Retry { id: i64, client_token: String },
    /// Queue `new` in place of the row `replaces` names, when the rule for edits lets `new`
    /// take it: the row goes and `new` is queued in one transaction, a new event keeping the
    /// replaced one's key. A token already queued answers with its row and writes nothing.
    Replace {
        new: Box<NewCalendarWrite>,
        replaces: RowToken,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarOutboxOutcome {
    /// The row queued, or the one already queued with the token.
    Enqueued {
        row: i64,
    },
    Claimed(Option<CalendarOutboxRow>),
    Done,
    /// Whether the row is `failed` now, and the row as it is now; none when it is gone.
    Failed {
        gave_up: bool,
        row: Option<CalendarOutboxRow>,
    },
    /// The rows moved back to pending.
    Recovered(Vec<i64>),
    /// The rows taken back, and the rows that were not, in the order named; `in_doubt` holds
    /// the rows taken back that were new events an earlier try may have added.
    Undone {
        undone: Vec<i64>,
        too_late: Vec<i64>,
        in_doubt: Vec<i64>,
    },
    /// Whether the row is queued again.
    Retried(bool),
    Replaced(ReplaceOutcome),
}

/// `now` plus `MAX_WRITE_AGE`: when a row queued or retried at `now` expires.
fn expiry(now: i64) -> i64 {
    now.saturating_add(i64::try_from(MAX_WRITE_AGE.as_secs()).unwrap_or(i64::MAX))
}

/// Queue `new` as `pending`, to expire `MAX_WRITE_AGE` from `now`. A token already in the
/// outbox answers with that row and writes nothing.
pub(crate) fn enqueue(
    tx: &Transaction,
    new: &NewCalendarWrite,
    now: i64,
) -> Result<i64, StoreError> {
    let known: Option<i64> = tx
        .query_row(
            "SELECT id FROM calendar_outbox WHERE client_token = ?1",
            [&new.client_token],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = known {
        return Ok(id);
    }
    tx.execute(
        "INSERT INTO calendar_outbox (account_id, kind, scope, calendar_remote, event_id,
           event_remote, series_remote, label, starts_at, start_date, payload, not_before,
           expires_at, client_token, created_at, message_id, ical_uid, create_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
           ?18)",
        params![
            new.account_id,
            CalendarOutboxKind::of(&new.change).as_str(),
            new.scope.as_str(),
            new.calendar_remote,
            new.event_id,
            new.event_remote,
            new.series_remote,
            new.label,
            new.starts_at,
            new.start_date,
            json(&new.change),
            new.not_before,
            expiry(now),
            new.client_token,
            now,
            new.message_id,
            new.ical_uid,
            new.create_key
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

/// The columns an `UPDATE` sets to mark a new event in doubt, from parameter `?{n}`: the
/// settle's time when its try left the event in doubt, else NULL. A create row takes
/// `landed = 'maybe'` and that time; any other row, or a NULL, keeps both columns.
fn doubt_columns(n: usize) -> String {
    let marked = format!("?{n} IS NOT NULL AND kind = 'create'");
    format!(
        "landed = CASE WHEN {marked} THEN 'maybe' ELSE landed END,
         doubt_at = CASE WHEN {marked} THEN ?{n} ELSE doubt_at END"
    )
}

/// The condition, on a row aliased `o`, that it waits for no older row: none of the account's
/// older pending or inflight rows names the same occurrence, series, iCalendar UID or message,
/// names as its event the series `o` names, or names as its series the event `o` names. The
/// event a send finds for an invitation can be a series' own event, which an answer from the
/// calendar names as its series. An answer to an invitation may name no occurrence yet. A
/// Google one carries the event's UID when the invitation or its stored event has one, which
/// keeps it in order with the event's answers from the calendar. One with no UID and no stored
/// event (a Microsoft 365 one with no stored event always) has only its message to order it,
/// until a send finds the event, which the row then names. A Microsoft 365 answer from mail to
/// an invitation Rail holds no event for is not ordered against answers to that event from the
/// calendar until a send of it finds the event; an older calendar answer waiting to retry can
/// be sent after it. A create waits for nothing. `next_due` and `Store::calendar_next_due`
/// share it, so the time the sender sleeps until is a time a claim can take a row.
pub(super) const WAITS_FOR_NONE: &str = "(o.kind = 'create' OR NOT EXISTS (
    SELECT 1 FROM calendar_outbox p
    WHERE p.account_id = o.account_id AND p.id < o.id
      AND p.state IN ('pending', 'inflight')
      AND (p.event_remote = o.event_remote OR p.series_remote = o.series_remote
        OR p.event_remote = o.series_remote OR p.series_remote = o.event_remote
        OR p.ical_uid = o.ical_uid OR p.message_id = o.message_id)))";

/// The account's oldest due pending row that waits for no older one (`WAITS_FOR_NONE`), so
/// the provider sees one event's changes in the order the user made them.
fn next_due(
    tx: &Transaction,
    account: i64,
    now: i64,
) -> Result<Option<CalendarOutboxRow>, StoreError> {
    Ok(tx
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM calendar_outbox o
                 WHERE o.account_id = ?1 AND o.state = 'pending' AND o.not_before <= ?2
                   AND {WAITS_FOR_NONE}
                 ORDER BY o.id LIMIT 1"
            ),
            params![account, now],
            read_row,
        )
        .optional()?)
}

/// The account's next row to send (`next_due`), now inflight. Its first claim is recorded in
/// `inflight_at`, which only a retry of a create clears; the row returned carries the value
/// from before this claim, so the sender knows whether an earlier send may have reached the
/// provider, and for a create whether the user retried it.
///
/// A due row whose `expires_at` has come fails here, not sent again and with no attempt
/// counted, and the claim goes on to the next: the sender never sees it. Its error says it was
/// not sent when it was never claimed (for a create, when it is not in doubt), and that the
/// earlier try may have reached the calendar when it was. A claim that answers `None` may so
/// still have failed rows.
pub(crate) fn claim_next(
    tx: &Transaction,
    account: i64,
    now: i64,
) -> Result<Option<CalendarOutboxRow>, StoreError> {
    while let Some(row) = next_due(tx, account, now)? {
        if row.expires_at <= now {
            let tried = match row.kind {
                CalendarOutboxKind::Create => row.in_doubt,
                _ => row.inflight_at.is_some(),
            };
            let error = if tried {
                unconfirmed_error()
            } else {
                expired_error()
            };
            to_failed(tx, &row, row.attempts, &error, None)?;
            continue;
        }
        tx.execute(
            "UPDATE calendar_outbox SET state = 'inflight',
               inflight_at = COALESCE(inflight_at, ?2)
             WHERE id = ?1",
            params![row.id, now],
        )?;
        return Ok(Some(CalendarOutboxRow {
            state: CalendarOutboxState::Inflight,
            ..row
        }));
    }
    Ok(None)
}

/// The error a row takes when it expires unsent.
fn expired_error() -> String {
    let days = MAX_WRITE_AGE.as_secs() / SECONDS_PER_DAY;
    format!("Not sent within {days} days, so Rail did not send it late. Retry to send it now.")
}

/// The error a row takes when it expires after a claim: that try may have reached the provider
/// (the row was released for a login, queued again on a restart, or refused for a while), so
/// the error does not say it was not sent.
fn unconfirmed_error() -> String {
    let days = MAX_WRITE_AGE.as_secs() / SECONDS_PER_DAY;
    format!(
        "Tried but not confirmed within {days} days, so Rail did not try again. The earlier try \
         may have reached the calendar. Retry to check and send it."
    )
}

fn one(tx: &Transaction, id: i64) -> Result<Option<CalendarOutboxRow>, StoreError> {
    Ok(tx
        .query_row(
            &format!("SELECT {COLUMNS} FROM calendar_outbox WHERE id = ?1"),
            [id],
            read_row,
        )
        .optional()?)
}

/// The event a send found for row `id`, which named none: the row takes it while it is still
/// sending, so a later change to that event waits behind it. A row that names an event keeps it.
fn take_found(tx: &Transaction, id: i64, found: Option<&str>) -> Result<(), StoreError> {
    if let Some(event) = found {
        tx.execute(
            "UPDATE calendar_outbox SET event_remote = ?2
             WHERE id = ?1 AND state = 'inflight' AND event_remote IS NULL",
            params![id, event],
        )?;
    }
    Ok(())
}

/// The inflight row reached the provider. It takes the event `found`, if any, and its answer is
/// recorded on its invitation in mail. An answer that still names no event went by mail and
/// goes: no re-read could show it. Any other is `sent` at `now`, an earlier attempt's error
/// gone; a new event the provider named no id for stays so until re-reads clear it. A row that
/// is not inflight is left as it is.
fn mark_sent(tx: &Transaction, id: i64, found: Option<&str>, now: i64) -> Result<(), StoreError> {
    take_found(tx, id, found)?;
    let inflight = one(tx, id)?.filter(|row| row.state == CalendarOutboxState::Inflight);
    let Some(row) = inflight else {
        return Ok(());
    };
    let by_mail = row.kind == CalendarOutboxKind::Respond && row.event_remote.is_none();
    let by = if by_mail {
        AnsweredBy::Mail
    } else {
        AnsweredBy::Calendar
    };
    record_answer(tx, &row, by, now)?;
    if by_mail {
        tx.execute("DELETE FROM calendar_outbox WHERE id = ?1", [id])?;
        return Ok(());
    }
    tx.execute(
        "UPDATE calendar_outbox SET state = 'sent', sent_at = ?2, last_error = NULL
         WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

/// Record a failure: back to pending until `retry_at`, or (permanent, or attempt
/// `MAX_ATTEMPTS`) `failed`; a create marked in doubt at `doubt_at` when given. Whether the
/// row is failed now, and the row as it is now.
fn fail(
    tx: &Transaction,
    id: i64,
    failure: &Failure,
    doubt_at: Option<i64>,
) -> Result<(bool, Option<CalendarOutboxRow>), StoreError> {
    let Some(row) = one(tx, id)? else {
        return Ok((false, None));
    };
    let attempts = row.attempts.saturating_add(1);
    match failure {
        Failure::Transient { error, retry_at } if attempts < MAX_ATTEMPTS => {
            tx.execute(
                &format!(
                    "UPDATE calendar_outbox SET state = 'pending', attempts = ?2,
                       last_error = ?3, not_before = ?4, {} WHERE id = ?1",
                    doubt_columns(5)
                ),
                params![id, attempts, error, retry_at, doubt_at],
            )?;
        }
        Failure::Transient { error, .. } => {
            let gave_up = format!("gave up after {MAX_ATTEMPTS} attempts: {error}");
            to_failed(tx, &row, attempts, &gave_up, doubt_at)?;
        }
        Failure::Permanent(error) => to_failed(tx, &row, attempts, error, doubt_at)?,
    }
    let now = one(tx, id)?;
    let gave_up = now
        .as_ref()
        .is_some_and(|r| r.state == CalendarOutboxState::Failed);
    Ok((gave_up, now))
}

/// Every move to `failed` comes here: the row takes `attempts` and `error`, and a create the
/// doubt at `doubt_at` when given. Past `MAX_FAILED_WRITES` the account's oldest other failed
/// rows go; the row that just failed stays, so the user always sees the latest failure.
fn to_failed(
    tx: &Transaction,
    row: &CalendarOutboxRow,
    attempts: u32,
    error: &str,
    doubt_at: Option<i64>,
) -> Result<(), StoreError> {
    tx.execute(
        &format!(
            "UPDATE calendar_outbox SET state = 'failed', attempts = ?2, last_error = ?3, {}
             WHERE id = ?1",
            doubt_columns(4)
        ),
        params![row.id, attempts, error, doubt_at],
    )?;
    let others_kept = i64::try_from(MAX_FAILED_WRITES.saturating_sub(1)).unwrap_or(i64::MAX);
    tx.execute(
        "DELETE FROM calendar_outbox WHERE id IN (
           SELECT id FROM calendar_outbox
           WHERE account_id = ?1 AND state = 'failed' AND id != ?2
           ORDER BY id DESC LIMIT -1 OFFSET ?3)",
        params![row.account_id, row.id, others_kept],
    )?;
    Ok(())
}

/// Inflight back to pending; a create marked in doubt at `doubt_at` when given.
fn release(tx: &Transaction, id: i64, doubt_at: Option<i64>) -> Result<(), StoreError> {
    tx.execute(
        &format!(
            "UPDATE calendar_outbox SET state = 'pending', {}
             WHERE id = ?1 AND state = 'inflight'",
            doubt_columns(2)
        ),
        params![id, doubt_at],
    )?;
    Ok(())
}

/// The restart rule: the account's inflight rows are sent again; their ids. Their first claim
/// stays, so the sender checks before it sends them, and a create among them is in doubt from
/// `now`: its send may have reached the provider.
fn recover(tx: &Transaction, account: i64, now: i64) -> Result<Vec<i64>, StoreError> {
    let mut stmt = tx.prepare(&format!(
        "UPDATE calendar_outbox SET state = 'pending', {}
         WHERE account_id = ?1 AND state = 'inflight' RETURNING id",
        doubt_columns(2)
    ))?;
    let ids = stmt.query_map(params![account, now], |r| r.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

/// Delete the named rows that are pending or failed and carry their token; the rest are too
/// late. A row named again is answered once, where it is first named. The rows taken back that
/// were new events in doubt are named a third time.
fn undo(tx: &Transaction, rows: &[RowToken]) -> Result<CalendarOutboxOutcome, StoreError> {
    let (mut undone, mut too_late, mut in_doubt) = (Vec::new(), Vec::new(), Vec::new());
    let mut named = BTreeSet::new();
    for RowToken { row, client_token } in rows {
        if !named.insert(*row) {
            continue;
        }
        let deleted: Option<bool> = tx
            .query_row(
                "DELETE FROM calendar_outbox
                 WHERE id = ?1 AND client_token = ?2 AND state IN ('pending', 'failed')
                 RETURNING landed IS NOT NULL",
                params![row, client_token],
                |r| r.get(0),
            )
            .optional()?;
        match deleted {
            Some(doubt) => {
                undone.push(*row);
                in_doubt.extend(doubt.then_some(*row));
            }
            None => too_late.push(*row),
        }
    }
    Ok(CalendarOutboxOutcome::Undone {
        undone,
        too_late,
        in_doubt,
    })
}

/// `failed` back to `pending`, due `now`, with its attempts and error gone and a new
/// `MAX_WRITE_AGE` to be sent in. Its first claim stays, so the sender checks the provider
/// before it sends again, except on a create: there it goes, so the next claim tells the
/// sender the user asked for it again, and the doubt and the key stay. False for any other
/// row or a token that is not the row's.
fn retry(tx: &Transaction, id: i64, client_token: &str, now: i64) -> Result<bool, StoreError> {
    let changed = tx.execute(
        "UPDATE calendar_outbox SET state = 'pending', attempts = 0, last_error = NULL,
           not_before = ?3, expires_at = ?4,
           inflight_at = CASE WHEN kind = 'create' THEN NULL ELSE inflight_at END
         WHERE id = ?1 AND client_token = ?2 AND state = 'failed'",
        params![id, client_token, now, expiry(now)],
    )?;
    Ok(changed == 1)
}

/// Delete every row of the account, its calendar being turned off; how many were not known to
/// be sent. An inflight row may already have reached the provider, but nothing records that it
/// did, so it counts as dropped.
pub(crate) fn forget(tx: &Transaction, account_id: i64) -> Result<usize, StoreError> {
    let unsent: i64 = tx.query_row(
        "SELECT count(*) FROM calendar_outbox
         WHERE account_id = ?1 AND state IN ('pending', 'inflight', 'failed')",
        [account_id],
        |r| r.get(0),
    )?;
    tx.execute(
        "DELETE FROM calendar_outbox WHERE account_id = ?1",
        [account_id],
    )?;
    Ok(usize::try_from(unsent).unwrap_or(0))
}

/// Apply one outbox write in the caller's transaction.
pub(crate) fn outbox_write(
    tx: &Transaction,
    write: &CalendarOutboxWrite,
    now: i64,
) -> Result<CalendarOutboxOutcome, StoreError> {
    Ok(match write {
        CalendarOutboxWrite::Enqueue(new) => CalendarOutboxOutcome::Enqueued {
            row: enqueue(tx, new, now)?,
        },
        CalendarOutboxWrite::Claim { account_id } => {
            CalendarOutboxOutcome::Claimed(claim_next(tx, *account_id, now)?)
        }
        CalendarOutboxWrite::Sent { id, found } => {
            mark_sent(tx, *id, found.as_deref(), now)?;
            CalendarOutboxOutcome::Done
        }
        CalendarOutboxWrite::Fail {
            id,
            failure,
            found,
            doubt,
        } => {
            take_found(tx, *id, found.as_deref())?;
            let (gave_up, row) = fail(tx, *id, failure, doubt.then_some(now))?;
            CalendarOutboxOutcome::Failed { gave_up, row }
        }
        CalendarOutboxWrite::Release { id, found, doubt } => {
            take_found(tx, *id, found.as_deref())?;
            release(tx, *id, doubt.then_some(now))?;
            CalendarOutboxOutcome::Done
        }
        CalendarOutboxWrite::Recover { account_id } => {
            CalendarOutboxOutcome::Recovered(recover(tx, *account_id, now)?)
        }
        CalendarOutboxWrite::Undo { rows } => undo(tx, rows)?,
        CalendarOutboxWrite::Retry { id, client_token } => {
            CalendarOutboxOutcome::Retried(retry(tx, *id, client_token, now)?)
        }
        CalendarOutboxWrite::Replace { new, replaces } => {
            CalendarOutboxOutcome::Replaced(replace(tx, new, replaces, now)?)
        }
    })
}
