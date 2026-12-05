//! What an event write is checked against, read as `calendar.event` reads: only the accounts
//! `config.toml` lists with their calendar on, so a calendar, an event or a queued row of any
//! other account is "not found" in the same words as one that never existed.

use super::super::calendar_edit_checks::{Edited, NewIn};
use super::super::calendar_read::{chosen, no_event, readable, shown_event};
use super::no_queued_change;
use crate::accounts::find_account;
use crate::config::{AccountConfig, Config};
use crate::ops::{CalendarInfo, OpError, RowToken};
use crate::store::Store;
use crate::store::calendar::CalendarRow;
use crate::store::calendar_outbox::{CalendarOutboxRow, held_calendar};

/// Readable calendar `id` with its account, and the queued new event `replaces` names.
///
/// # Errors
/// `NotFound` for a calendar no read may see, then for such a row.
pub(super) fn new_in<'a>(
    config: &'a Config,
    store: &Store,
    id: i64,
    replaces: Option<&RowToken>,
) -> Result<NewIn<'a>, OpError> {
    let missing = || OpError::not_found(format!("no calendar #{id}"));
    let calendars = readable(config, store, None)?;
    let calendar = calendars
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(missing)?;
    let (account, account_id, stored) = owner(config, store, &calendar)?.ok_or_else(missing)?;
    let to_take = replaced(config, store, replaces)?;
    Ok(NewIn {
        account,
        account_id,
        calendar,
        stored,
        replaced: to_take,
    })
}

/// Event `id` as a read shows it, with its account and calendar, whether a deletion of it
/// waits, its UID, and the failed change `replaces` names.
///
/// # Errors
/// `NotFound` for an event no read may see, then for such a row.
pub(super) fn edited<'a>(
    config: &'a Config,
    store: &Store,
    id: i64,
    replaces: Option<&RowToken>,
) -> Result<Edited<'a>, OpError> {
    let (shown, calendar) = shown_event(config, store, id)?.ok_or_else(|| no_event(id))?;
    let (account, account_id, stored) =
        owner(config, store, &calendar)?.ok_or_else(|| no_event(id))?;
    let to_take = replaced(config, store, replaces)?;
    let event = &shown.detail.event;
    let series = event.series_remote.as_deref();
    let delete_waiting =
        store.delete_waiting(account_id, &stored.remote_id, &event.remote_id, series)?;
    let ical_uid = store.event_ical_uid(event.id)?;
    Ok(Edited {
        account,
        account_id,
        calendar,
        stored,
        shown,
        delete_waiting,
        ical_uid,
        replaced: to_take,
    })
}

/// The configured account a readable calendar belongs to, its store id, and the calendar as
/// stored; `None` when the store no longer holds it.
fn owner<'a>(
    config: &'a Config,
    store: &Store,
    calendar: &CalendarInfo,
) -> Result<Option<(&'a AccountConfig, i64, CalendarRow)>, OpError> {
    let account = find_account(config, &calendar.account)?;
    let Some(account_id) = store.account_id(&account.address.to_ascii_lowercase())? else {
        return Ok(None);
    };
    let stored = (store.calendars(account_id)?.into_iter()).find(|c| c.id == calendar.id);
    Ok(stored.map(|stored| (account, account_id, stored)))
}

/// The row `replaces` names, when a read may see it.
fn replaced(
    config: &Config,
    store: &Store,
    replaces: Option<&RowToken>,
) -> Result<Option<CalendarOutboxRow>, OpError> {
    let row = replaces.map(|token| visible_row(config, store, token));
    Ok(row.transpose()?.map(|(row, _)| row))
}

/// The store id of the calendar `row` was queued for (`held_calendar`, as `calendar.writes`
/// judges it).
///
/// # Errors
/// `NotFound`, in the words for the row, when the store no longer holds that calendar.
pub(super) fn row_calendar(store: &Store, row: &CalendarOutboxRow) -> Result<i64, OpError> {
    let calendars = store.calendars(row.account_id)?;
    held_calendar(row, &calendars).ok_or_else(|| no_queued_change(row.id))
}

/// The row `token` names, with its account, when a read may see it: the row carries the token,
/// and its account is one `config.toml` lists with its calendar on.
///
/// # Errors
/// `NotFound` otherwise, in the same words as for a row that never existed.
pub(super) fn visible_row<'a>(
    config: &'a Config,
    store: &Store,
    token: &RowToken,
) -> Result<(CalendarOutboxRow, &'a AccountConfig), OpError> {
    let missing = || no_queued_change(token.row);
    let row = (store.calendar_row(token.row)?)
        .filter(|row| row.client_token == token.client_token)
        .ok_or_else(missing)?;
    for account in chosen(config, None)? {
        if store.account_id(&account.address.to_ascii_lowercase())? == Some(row.account_id) {
            return Ok((row, account));
        }
    }
    Err(missing())
}
