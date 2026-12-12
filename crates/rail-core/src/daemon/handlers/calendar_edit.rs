//! `calendar.create`, `calendar.update` and `calendar.delete`: a new event, a change to a
//! stored one or its deletion, queued in the calendar outbox for the account's calendar task
//! to send; and `calendar.change`, which gives a queued change back to be edited again. Each
//! request is judged in one order, against the store as a read shows it, so a hand-written
//! request meets the refusals the front ends give: the tokens, a token already queued (which
//! answers its row before anything else is looked at), what the account can see (`targets`),
//! then `calendar_edit_checks`. No MCP tool reaches them.

mod rows;
mod targets;

use rows::{change_row, new_event, update_row};
use targets::{edited, new_in, row_calendar, visible_row};

use super::calendar_edit_checks::{checked_create, checked_delete, checked_update, taken};
use super::calendar_read::open;
use super::calendar_write::{outbox, unexpected};
use crate::auth::unix_now;
use crate::calendar::change::CalendarChange;
use crate::config::AccountKind;
use crate::daemon::registry::Call;
use crate::ops::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarCreateRequest, CalendarDeleteRequest,
    CalendarUpdateRequest, CalendarWriteResponse, OpError, PROVISIONAL, RowToken, checked_token,
    edit_words,
};
use crate::paths::Paths;
use crate::store::Store;
use crate::store::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxWrite, EditBy, NewCalendarWrite, ReplaceOutcome,
};

pub(super) async fn create(
    call: Call,
    request: CalendarCreateRequest,
) -> Result<CalendarWriteResponse, OpError> {
    checked_tokens(&request.client_token, request.replaces.as_ref())?;
    // The writer opens (and migrates) the store before the reader does.
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    let now = unix_now();
    let planned = call
        .ctx
        .blocking(move || plan_create(&paths, &request, now))
        .await?;
    queue(&call, planned).await
}

pub(super) async fn delete(
    call: Call,
    request: CalendarDeleteRequest,
) -> Result<CalendarWriteResponse, OpError> {
    checked_tokens(&request.client_token, None)?;
    checked_event(request.event)?;
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    let now = unix_now();
    let planned = call
        .ctx
        .blocking(move || plan_delete(&paths, &request, now))
        .await?;
    queue(&call, planned).await
}

pub(super) async fn update(
    call: Call,
    request: CalendarUpdateRequest,
) -> Result<CalendarWriteResponse, OpError> {
    checked_tokens(&request.client_token, request.replaces.as_ref())?;
    checked_event(request.event)?;
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    let now = unix_now();
    let planned = call
        .ctx
        .blocking(move || plan_update(&paths, &request, now))
        .await?;
    queue(&call, planned).await
}

pub(super) async fn change(
    call: Call,
    request: CalendarChangeRequest,
) -> Result<CalendarChangeResponse, OpError> {
    checked_row(&request.row)?;
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    call.ctx
        .blocking(move || given_back(&paths, &request.row))
        .await
}

/// What a write queues.
enum Planned {
    /// A row is already queued with the request's token: its answer.
    Known(RowToken),
    /// `new`, in place of the row `replaces` names when given, for an account of `kind`.
    Queue {
        new: Box<NewCalendarWrite>,
        replaces: Option<RowToken>,
        kind: AccountKind,
    },
}

fn plan_create(
    paths: &Paths,
    request: &CalendarCreateRequest,
    now: i64,
) -> Result<Planned, OpError> {
    let (config, store) = open(paths)?;
    if let Some(known) = known(&store, &request.client_token)? {
        return Ok(known);
    }
    let target = new_in(&config, &store, request.calendar, request.replaces.as_ref())?;
    let (draft, zone) = checked_create(&target, request)?;
    let new = new_event(&target, (draft, zone), request, now);
    Ok(Planned::Queue {
        new: Box::new(new),
        replaces: request.replaces.clone(),
        kind: target.account.kind,
    })
}

fn plan_delete(
    paths: &Paths,
    request: &CalendarDeleteRequest,
    now: i64,
) -> Result<Planned, OpError> {
    let (config, store) = open(paths)?;
    if let Some(known) = known(&store, &request.client_token)? {
        return Ok(known);
    }
    let target = edited(&config, &store, request.event, None)?;
    checked_delete(&target, request.scope)?;
    let grace = (request.grace, now);
    let token = &request.client_token;
    let new = change_row(&target, CalendarChange::Delete, request.scope, grace, token);
    Ok(Planned::Queue {
        new: Box::new(new),
        replaces: None,
        kind: target.account.kind,
    })
}

fn plan_update(
    paths: &Paths,
    request: &CalendarUpdateRequest,
    now: i64,
) -> Result<Planned, OpError> {
    let (config, store) = open(paths)?;
    if let Some(known) = known(&store, &request.client_token)? {
        return Ok(known);
    }
    let target = edited(&config, &store, request.event, request.replaces.as_ref())?;
    let checked = checked_update(&target, request)?;
    let new = update_row(&target, checked, request, now);
    Ok(Planned::Queue {
        new: Box::new(new),
        replaces: request.replaces.clone(),
        kind: target.account.kind,
    })
}

/// The queued change `token` names, given back to be edited again when the rule for edits
/// takes it.
fn given_back(paths: &Paths, token: &RowToken) -> Result<CalendarChangeResponse, OpError> {
    let (config, store) = open(paths)?;
    let (row, account) = visible_row(&config, &store, token)?;
    let calendar = row_calendar(&store, &row)?;
    taken(&row, EditBy::Change, account)?;
    let (text, changes) = match &row.change {
        Some(CalendarChange::Create { text, .. }) => (Some(text.clone()), None),
        Some(CalendarChange::Update { changes, .. }) => (None, Some(changes.clone())),
        Some(CalendarChange::Respond { .. } | CalendarChange::Delete) | None => (None, None),
    };
    Ok(CalendarChangeResponse {
        kind: row.kind.into(),
        state: row.state.into(),
        calendar,
        event: row.event_id,
        scope: row.scope.into(),
        text,
        changes,
    })
}

/// Queue what `planned` names, publish the depth and wake the account's calendar task, and
/// answer the row.
async fn queue(call: &Call, planned: Planned) -> Result<CalendarWriteResponse, OpError> {
    let (new, replaces, kind) = match planned {
        Planned::Known(row) => return Ok(CalendarWriteResponse { row }),
        Planned::Queue {
            new,
            replaces,
            kind,
        } => (new, replaces, kind),
    };
    let client_token = new.client_token.clone();
    let row = match replaces {
        None => enqueued(call, new).await?,
        Some(replaces) => replaced_by(call, new, replaces, kind).await?,
    };
    call.ctx.sync.calendar_changed(&call.ctx).await;
    Ok(CalendarWriteResponse {
        row: RowToken { row, client_token },
    })
}

async fn enqueued(call: &Call, new: Box<NewCalendarWrite>) -> Result<i64, OpError> {
    match outbox(call, CalendarOutboxWrite::Enqueue(new)).await? {
        CalendarOutboxOutcome::Enqueued { row } => Ok(row),
        _ => Err(unexpected()),
    }
}

/// Queue `new` in place of `replaces`, which the store judges again; the new row.
async fn replaced_by(
    call: &Call,
    new: Box<NewCalendarWrite>,
    replaces: RowToken,
    kind: AccountKind,
) -> Result<i64, OpError> {
    let id = replaces.row;
    let write = CalendarOutboxWrite::Replace { new, replaces };
    let CalendarOutboxOutcome::Replaced(outcome) = outbox(call, write).await? else {
        return Err(unexpected());
    };
    match outcome {
        ReplaceOutcome::Queued { row } => Ok(row),
        ReplaceOutcome::Missing => Err(no_queued_change(id)),
        ReplaceOutcome::Refused(refusal) => {
            Err(OpError::invalid_input(edit_words(refusal, id, kind)))
        }
    }
}

/// The request's token, and the row it takes the place of (`checked_row`).
fn checked_tokens(client_token: &str, replaces: Option<&RowToken>) -> Result<(), OpError> {
    checked_token(client_token)?;
    replaces.map_or(Ok(()), checked_row)
}

/// A queued row named with a positive id and a token Rail takes.
fn checked_row(row: &RowToken) -> Result<(), OpError> {
    if row.row <= 0 {
        return Err(OpError::invalid_input("a row id is a positive number"));
    }
    checked_token(&row.client_token)
}

/// An event id below zero is a new event Rail is still adding: it has no stored event yet.
fn checked_event(id: i64) -> Result<(), OpError> {
    if id < 0 {
        return Err(OpError::invalid_input(PROVISIONAL));
    }
    Ok(())
}

/// The answer for the row already queued with `client_token`, whichever account it is for.
fn known(store: &Store, client_token: &str) -> Result<Option<Planned>, OpError> {
    let row = store.calendar_row_queued_with(client_token)?;
    Ok(row.map(|row| {
        Planned::Known(RowToken {
            row,
            client_token: client_token.to_string(),
        })
    }))
}

fn no_queued_change(row: i64) -> OpError {
    OpError::not_found(format!("no queued change r{row}"))
}
