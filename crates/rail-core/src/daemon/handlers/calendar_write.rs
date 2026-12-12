//! `calendar.writes`, `calendar.undo` and `calendar.retry`: the calendar outbox as the front
//! ends see and change it. No MCP tool reaches them. The queue lists only the accounts
//! `config.toml` has with their calendar on; undo and retry act on a row only when its token
//! matches, whichever account it belongs to.

use std::collections::HashMap;

use super::calendar_read::{chosen, open};
use super::reply_budget::{REPLY_BUDGET_BYTES, fill_to_budget};
use crate::daemon::registry::Call;
use crate::ops::{
    CalendarRetryRequest, CalendarRetryResponse, CalendarUndoRequest, CalendarUndoResponse,
    CalendarWritesRequest, CalendarWritesResponse, MAX_UNDO_ROWS, OpError, QueuedWrite,
    checked_token,
};
use crate::paths::Paths;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, held_calendar};

pub(super) async fn writes(
    call: Call,
    request: CalendarWritesRequest,
) -> Result<CalendarWritesResponse, OpError> {
    // The writer opens (and migrates) the store; the handle is not kept.
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || queued(&paths, request.account.as_deref()))
        .await
}

pub(super) async fn undo(
    call: Call,
    request: CalendarUndoRequest,
) -> Result<CalendarUndoResponse, OpError> {
    if request.rows.is_empty()
        || request.rows.len() > MAX_UNDO_ROWS
        || request.rows.iter().any(|r| r.row <= 0)
    {
        return Err(OpError::invalid_input(format!(
            "an undo takes 1 to {MAX_UNDO_ROWS} positive row ids"
        )));
    }
    for row in &request.rows {
        checked_token(&row.client_token)?;
    }
    let write = CalendarOutboxWrite::Undo { rows: request.rows };
    let CalendarOutboxOutcome::Undone {
        undone,
        too_late,
        in_doubt,
    } = outbox(&call, write).await?
    else {
        return Err(unexpected());
    };
    call.ctx.sync.calendar_changed(&call.ctx).await;
    Ok(CalendarUndoResponse {
        undone,
        too_late,
        in_doubt,
    })
}

pub(super) async fn retry(
    call: Call,
    request: CalendarRetryRequest,
) -> Result<CalendarRetryResponse, OpError> {
    let row = request.row;
    if row.row <= 0 {
        return Err(OpError::invalid_input("a row id is a positive number"));
    }
    checked_token(&row.client_token)?;
    let write = CalendarOutboxWrite::Retry {
        id: row.row,
        client_token: row.client_token,
    };
    let CalendarOutboxOutcome::Retried(retried) = outbox(&call, write).await? else {
        return Err(unexpected());
    };
    call.ctx.sync.calendar_changed(&call.ctx).await;
    Ok(CalendarRetryResponse { retried })
}

/// The rows of the accounts the request covers, by id, as many as the reply's size allows. A
/// row whose calendar the store no longer holds is never offered for editing.
fn queued(paths: &Paths, account: Option<&str>) -> Result<CalendarWritesResponse, OpError> {
    let (config, store) = open(paths)?;
    let mut accounts = HashMap::new();
    for account in chosen(&config, account)? {
        if let Some(id) = store.account_id(&account.address.to_ascii_lowercase())? {
            accounts.insert(id, (account.name.clone(), store.calendars(id)?));
        }
    }
    let ids: Vec<i64> = accounts.keys().copied().collect();
    let writes: Vec<QueuedWrite> = store
        .calendar_writes(&ids)?
        .into_iter()
        .filter_map(|row| {
            let (name, calendars) = accounts.get(&row.account_id)?;
            let held = held_calendar(&row, calendars).is_some();
            let mut write = QueuedWrite::from_row(row, name);
            write.editable &= held;
            Some(write)
        })
        .collect();
    let (writes, truncated) = fill_to_budget(writes, REPLY_BUDGET_BYTES);
    Ok(CalendarWritesResponse { writes, truncated })
}

/// `write` through the store's writer, and the outbox's answer.
pub(super) async fn outbox(
    call: &Call,
    write: CalendarOutboxWrite,
) -> Result<CalendarOutboxOutcome, OpError> {
    let writer = call.ctx.sync.writer(&call.ctx).await?;
    match writer.calendar(CalendarWrite::Outbox(write)).await? {
        CalendarOutcome::Outbox(outcome) => Ok(*outcome),
        _ => Err(unexpected()),
    }
}

pub(super) fn unexpected() -> OpError {
    OpError::internal("the store answered a calendar outbox write unexpectedly")
}
