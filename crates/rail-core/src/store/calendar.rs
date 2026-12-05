//! The calendar's writes. A sync pass collects everything first, then replaces an account's
//! calendar list and each calendar's events with what the provider returned, so the store holds
//! exactly the provider's last answer. Rows are upserted, never deleted and inserted again, so a
//! calendar or event that is still there keeps its id, and `events.id` is never reused. Every
//! write runs in one `IMMEDIATE` transaction on the writer's connection
//! (`Store::calendar_write`).

use std::collections::BTreeSet;

use rusqlite::{Transaction, TransactionBehavior, params};

use super::calendar_outbox::{self, CalendarOutboxOutcome, CalendarOutboxWrite};
use super::calendar_outbox_clear;
use super::outbox::json;
use super::{Store, StoreError};
use crate::calendar::model::{Attendee, CalendarWindow, EventTime, RemoteCalendar, RemoteEvent};

pub use super::calendar_view::{CalendarRow, EventDetailRow, EventRow, shared_with_account};

/// One calendar write for the writer thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarWrite {
    /// The account's full calendar list: each one is upserted, and the account's other
    /// calendars are deleted with their events.
    Calendars {
        account_id: i64,
        calendars: Vec<RemoteCalendar>,
    },
    /// Every event a read of the calendar returned for `window`: each one is upserted with its
    /// attendees, the calendar's other events are deleted, and the window is recorded.
    Events {
        calendar_id: i64,
        window: CalendarWindow,
        events: Vec<RemoteEvent>,
    },
    /// Delete the account's calendars, their events and attendees (the calendar is turned off).
    Forget { account_id: i64 },
    /// A write to the calendar outbox.
    Outbox(CalendarOutboxWrite),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarOutcome {
    /// The store's id of each calendar written, in the order given.
    Calendars(Vec<i64>),
    /// How many events the write stored, and how many of the calendar's others it deleted.
    Events { stored: usize, deleted: usize },
    /// How many of the account's calendar writes were dropped unsent.
    Forgot { dropped: usize },
    /// Boxed: a claimed or failed row is many times the size of every other outcome.
    Outbox(Box<CalendarOutboxOutcome>),
}

/// Upsert the account's `calendars` by remote id and delete its others; the stored ids, in the
/// order given. A calendar's last window and `synced_at` are kept.
pub(crate) fn replace_calendars(
    tx: &Transaction,
    account_id: i64,
    calendars: &[RemoteCalendar],
) -> Result<Vec<i64>, StoreError> {
    let mut ids = Vec::with_capacity(calendars.len());
    for calendar in calendars {
        ids.push(upsert_calendar(tx, account_id, calendar)?);
    }
    calendar_outbox_clear::clear_removed(tx, account_id, &ids)?;
    tx.execute(
        "DELETE FROM calendars
         WHERE account_id = ?1 AND id NOT IN (SELECT value FROM json_each(?2))",
        params![account_id, json(&ids)],
    )?;
    Ok(ids)
}

fn upsert_calendar(
    tx: &Transaction,
    account_id: i64,
    calendar: &RemoteCalendar,
) -> Result<i64, StoreError> {
    Ok(tx.query_row(
        "INSERT INTO calendars (account_id, remote_id, name, color, is_primary, can_write,
           selected, time_zone, can_meet)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (account_id, remote_id) DO UPDATE SET
           name = excluded.name, color = excluded.color, is_primary = excluded.is_primary,
           can_write = excluded.can_write, selected = excluded.selected,
           time_zone = excluded.time_zone, can_meet = excluded.can_meet
         RETURNING id",
        params![
            account_id,
            calendar.remote_id,
            calendar.name,
            calendar.color,
            calendar.is_primary,
            calendar.can_write,
            calendar.selected,
            calendar.time_zone,
            calendar.can_meet
        ],
        |r| r.get(0),
    )?)
}

/// Upsert the calendar's `events` with their attendees, delete its events not among them, and
/// record `window` and `now` as its last good pass. The number stored and the number deleted.
pub(crate) fn replace_events(
    tx: &Transaction,
    calendar_id: i64,
    window: &CalendarWindow,
    events: &[RemoteEvent],
    now: i64,
) -> Result<(usize, usize), StoreError> {
    let mut kept = BTreeSet::new();
    for event in events {
        let id = upsert_event(tx, calendar_id, event)?;
        replace_attendees(tx, id, &event.attendees)?;
        kept.insert(id);
    }
    let deleted = tx.execute(
        "DELETE FROM events
         WHERE calendar_id = ?1 AND id NOT IN (SELECT value FROM json_each(?2))",
        params![calendar_id, json(&kept)],
    )?;
    calendar_outbox_clear::clear_sent(tx, calendar_id)?;
    tx.execute(
        "UPDATE calendars SET window_start = ?2, window_end = ?3, synced_at = ?4 WHERE id = ?1",
        params![
            calendar_id,
            window.from.as_second(),
            window.to.as_second(),
            now
        ],
    )?;
    Ok((kept.len(), deleted))
}

/// Every column the provider gives, so an update leaves nothing of the event's last version.
const UPSERT_EVENT: &str = "INSERT INTO events (calendar_id, remote_id, series_remote, ical_uid,
       etag, summary, location, body, all_day, starts_at, ends_at, start_date, end_date,
       time_zone, status, my_response, organizer_name, organizer_address, join_url)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
     ON CONFLICT (calendar_id, remote_id) DO UPDATE SET
       series_remote = excluded.series_remote, ical_uid = excluded.ical_uid,
       etag = excluded.etag, summary = excluded.summary, location = excluded.location,
       body = excluded.body, all_day = excluded.all_day, starts_at = excluded.starts_at,
       ends_at = excluded.ends_at, start_date = excluded.start_date,
       end_date = excluded.end_date, time_zone = excluded.time_zone, status = excluded.status,
       my_response = excluded.my_response, organizer_name = excluded.organizer_name,
       organizer_address = excluded.organizer_address, join_url = excluded.join_url
     RETURNING id";

fn upsert_event(
    tx: &Transaction,
    calendar_id: i64,
    event: &RemoteEvent,
) -> Result<i64, StoreError> {
    let time = TimeColumns::of(&event.time);
    let mut stmt = tx.prepare_cached(UPSERT_EVENT)?;
    Ok(stmt.query_row(
        params![
            calendar_id,
            event.remote_id,
            event.series_remote,
            event.ical_uid,
            event.etag,
            event.summary,
            event.location,
            event.body,
            time.all_day,
            time.starts_at,
            time.ends_at,
            time.start_date,
            time.end_date,
            time.zone,
            event.status.as_str(),
            event.my_response.as_str(),
            event.organizer_name,
            event.organizer_address,
            event.join_url
        ],
        |r| r.get(0),
    )?)
}

/// An event's time as its columns: one pair is set and the other is NULL, as the CHECK wants.
struct TimeColumns<'a> {
    all_day: bool,
    starts_at: Option<i64>,
    ends_at: Option<i64>,
    start_date: Option<String>,
    end_date: Option<String>,
    zone: Option<&'a str>,
}

impl<'a> TimeColumns<'a> {
    fn of(time: &'a EventTime) -> Self {
        match time {
            EventTime::Timed { start, end, zone } => Self {
                all_day: false,
                starts_at: Some(start.as_second()),
                ends_at: Some(end.as_second()),
                start_date: None,
                end_date: None,
                zone: zone.as_deref(),
            },
            EventTime::AllDay { start, end } => Self {
                all_day: true,
                starts_at: None,
                ends_at: None,
                start_date: Some(start.to_string()),
                end_date: Some(end.to_string()),
                zone: None,
            },
        }
    }
}

/// Replace the event's attendees with `attendees`; an address named twice keeps its first entry.
fn replace_attendees(
    tx: &Transaction,
    event_id: i64,
    attendees: &[Attendee],
) -> Result<(), StoreError> {
    tx.prepare_cached("DELETE FROM event_attendees WHERE event_id = ?1")?
        .execute([event_id])?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO event_attendees (event_id, address, name, role, response)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (event_id, address) DO NOTHING",
    )?;
    for attendee in attendees {
        insert.execute(params![
            event_id,
            attendee.address,
            attendee.name,
            attendee.role.as_str(),
            attendee.response.as_str()
        ])?;
    }
    Ok(())
}

/// Delete the account's calendars; their events and attendees go through the cascade.
pub(crate) fn forget(tx: &Transaction, account_id: i64) -> Result<(), StoreError> {
    tx.execute("DELETE FROM calendars WHERE account_id = ?1", [account_id])?;
    Ok(())
}

impl Store {
    /// One calendar write in one `IMMEDIATE` transaction; `now` stamps an events write's
    /// `synced_at`.
    ///
    /// # Errors
    /// The store could not be written; nothing of the write is kept.
    pub fn calendar_write(
        &mut self,
        write: &CalendarWrite,
        now: i64,
    ) -> Result<CalendarOutcome, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcome = match write {
            CalendarWrite::Calendars {
                account_id,
                calendars,
            } => CalendarOutcome::Calendars(replace_calendars(&tx, *account_id, calendars)?),
            CalendarWrite::Events {
                calendar_id,
                window,
                events,
            } => {
                let (stored, deleted) = replace_events(&tx, *calendar_id, window, events, now)?;
                CalendarOutcome::Events { stored, deleted }
            }
            CalendarWrite::Forget { account_id } => {
                let dropped = calendar_outbox::forget(&tx, *account_id)?;
                forget(&tx, *account_id)?;
                CalendarOutcome::Forgot { dropped }
            }
            CalendarWrite::Outbox(write) => {
                let outcome = calendar_outbox::outbox_write(&tx, write, now)?;
                CalendarOutcome::Outbox(Box::new(outcome))
            }
        };
        tx.commit()?;
        Ok(outcome)
    }
}
