//! The calendar's reads: an account's calendars, the events that overlap a span, and one event
//! with its body and attendees.

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::outbox::json;
use super::{Store, StoreError};
use crate::calendar::model::{Attendee, EventStatus, EventTime, Response, Role};
use crate::config::AccountKind;

/// What ends the address Google gives a calendar that is no person's: a group's, a
/// resource's, a holiday list's.
const GOOGLE_CALENDAR_DOMAIN: &str = ".calendar.google.com";

/// Whether the account's calendar `calendar_remote` is another person's Google calendar the
/// account can see: Google names a person's calendar by that person's address, and there its
/// `self` guest is the owner, not the account. The account's primary calendar is its own,
/// whichever address names it. Microsoft 365 calendars are not named so.
#[must_use]
pub fn shared_with_account(
    kind: AccountKind,
    address: &str,
    calendar_remote: &str,
    is_primary: bool,
) -> bool {
    kind == AccountKind::Gmail
        && !is_primary
        && calendar_remote.contains('@')
        && !(calendar_remote.to_ascii_lowercase()).ends_with(GOOGLE_CALENDAR_DOMAIN)
        && !calendar_remote.eq_ignore_ascii_case(address)
}

const CALENDAR_COLUMNS: &str = "id, account_id, remote_id, name, color, is_primary, can_write, \
    selected, time_zone, window_start, window_end, synced_at, can_meet";

fn read_calendar(r: &Row<'_>) -> rusqlite::Result<CalendarRow> {
    Ok(CalendarRow {
        id: r.get(0)?,
        account_id: r.get(1)?,
        remote_id: r.get(2)?,
        name: r.get(3)?,
        color: r.get(4)?,
        is_primary: r.get(5)?,
        can_write: r.get(6)?,
        can_meet: r.get(12)?,
        selected: r.get(7)?,
        time_zone: r.get(8)?,
        window_start: r.get(9)?,
        window_end: r.get(10)?,
        synced_at: r.get(11)?,
    })
}

/// One stored calendar. `window_start`, `window_end` and `synced_at` (Unix seconds) are the last
/// good pass's, `None` before the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarRow {
    pub id: i64,
    pub account_id: i64,
    pub remote_id: String,
    pub name: String,
    pub color: Option<String>,
    pub is_primary: bool,
    pub can_write: bool,
    /// `None` until a pass after the upgrade has read it.
    pub can_meet: Option<bool>,
    pub selected: bool,
    pub time_zone: Option<String>,
    pub window_start: Option<i64>,
    pub window_end: Option<i64>,
    pub synced_at: Option<i64>,
}

impl Store {
    /// The account's calendars, in the order the store first saw them.
    ///
    /// # Errors
    /// The store could not be read.
    pub fn calendars(&self, account_id: i64) -> Result<Vec<CalendarRow>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CALENDAR_COLUMNS} FROM calendars WHERE account_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([account_id], read_calendar)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// How many calendars the store holds for the account, and how many events across them.
    ///
    /// # Errors
    /// The store could not be read.
    pub fn calendar_counts(&self, account_id: i64) -> Result<(u64, u64), StoreError> {
        let (calendars, events): (i64, i64) = self.conn.query_row(
            "SELECT (SELECT count(*) FROM calendars WHERE account_id = ?1),
                    (SELECT count(*) FROM events WHERE calendar_id IN
                       (SELECT id FROM calendars WHERE account_id = ?1))",
            [account_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            u64::try_from(calendars).unwrap_or(0),
            u64::try_from(events).unwrap_or(0),
        ))
    }

    /// The events of `calendars` that overlap a span of local days: a timed event that meets
    /// `[from, to)`, or lies at `from`, and an all-day event that meets `[from_date, to_date)`.
    /// The caller computes `from` and `to` as the local starts of those days.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn events_overlapping(
        &self,
        from: Timestamp,
        to: Timestamp,
        from_date: Date,
        to_date: Date,
        calendars: &[i64],
    ) -> Result<Vec<EventRow>, StoreError> {
        // One SELECT per kind, so each can use its partial index.
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EVENT_COLUMNS} FROM events
             WHERE calendar_id IN (SELECT value FROM json_each(?5)) AND all_day = 0
               AND starts_at < ?2 AND (ends_at > ?1 OR (ends_at = starts_at AND starts_at >= ?1))
             UNION ALL
             SELECT {EVENT_COLUMNS} FROM events
             WHERE calendar_id IN (SELECT value FROM json_each(?5)) AND all_day = 1
               AND start_date < ?4 AND end_date > ?3
             ORDER BY all_day DESC, start_date, starts_at, id"
        ))?;
        let rows = stmt.query_map(
            params![
                from.as_second(),
                to.as_second(),
                from_date.to_string(),
                to_date.to_string(),
                json(&calendars)
            ],
            read_event,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One event with its body, or `None` when no event has the id.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn event_detail(&self, id: i64) -> Result<Option<EventDetailRow>, StoreError> {
        let sql = format!("SELECT {EVENT_COLUMNS}, body, etag FROM events WHERE id = ?1");
        Ok(self.conn.query_row(&sql, [id], read_detail).optional()?)
    }

    /// The event's attendees, in the order the provider listed them; none for an unknown id.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn event_attendees(&self, event_id: i64) -> Result<Vec<Attendee>, StoreError> {
        attendees_of(&self.conn, event_id)
    }

    /// The event's iCalendar UID, as the provider gave it; `None` when it has none or no
    /// event has the id.
    ///
    /// # Errors
    /// The store could not be read.
    pub fn event_ical_uid(&self, event_id: i64) -> Result<Option<String>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT ical_uid FROM events WHERE id = ?1")?;
        let mut rows = stmt.query_map([event_id], |r| r.get::<_, Option<String>>(0))?;
        Ok(rows.next().transpose()?.flatten())
    }
}

/// The attendees of stored event `event_id`, in the order the provider listed them.
pub(super) fn attendees_of(conn: &Connection, event_id: i64) -> Result<Vec<Attendee>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT address, name, role, response FROM event_attendees WHERE event_id = ?1
         ORDER BY rowid",
    )?;
    let rows = stmt.query_map([event_id], |r| {
        let (role, response): (String, String) = (r.get(2)?, r.get(3)?);
        Ok(Attendee {
            address: r.get(0)?,
            name: r.get(1)?,
            role: Role::parse(&role).ok_or_else(|| unknown(2, "role"))?,
            response: Response::parse(&response).ok_or_else(|| unknown(3, "response"))?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Calendar `calendar_id`'s event `remote` with its body; `None` when it holds none.
pub(super) fn event_by_remote(
    conn: &Connection,
    calendar_id: i64,
    remote: &str,
) -> Result<Option<EventDetailRow>, StoreError> {
    let sql = format!(
        "SELECT {EVENT_COLUMNS}, body, etag FROM events WHERE calendar_id = ?1 AND remote_id = ?2"
    );
    let found = conn.query_row(&sql, params![calendar_id, remote], read_detail);
    Ok(found.optional()?)
}

/// Whether calendar `calendar_id` already holds what a new event made under the id `remote`
/// became: an event with that id, or an occurrence of a series with that id.
pub(super) fn holds_event(
    conn: &Connection,
    calendar_id: i64,
    remote: &str,
) -> Result<bool, StoreError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM events
               WHERE calendar_id = ?1 AND (remote_id = ?2 OR series_remote = ?2))";
    Ok(conn.query_row(sql, params![calendar_id, remote], |r| r.get(0))?)
}

fn read_detail(r: &Row<'_>) -> rusqlite::Result<EventDetailRow> {
    Ok(EventDetailRow {
        event: read_event(r)?,
        body: r.get(BODY_COLUMN)?,
        etag: r.get(ETAG_COLUMN)?,
    })
}

/// One stored event and its body, which only a read of the one event carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDetailRow {
    pub event: EventRow,
    pub body: Option<String>,
    pub etag: Option<String>,
}

/// The columns after `EVENT_COLUMNS` in `event_detail`'s SELECT.
const BODY_COLUMN: usize = 17;
const ETAG_COLUMN: usize = 18;

const EVENT_COLUMNS: &str = "id, calendar_id, remote_id, series_remote, summary, location, \
    all_day, starts_at, ends_at, start_date, end_date, time_zone, status, my_response, \
    organizer_name, organizer_address, join_url";

fn read_event(r: &Row<'_>) -> rusqlite::Result<EventRow> {
    let status: String = r.get(12)?;
    let my_response: String = r.get(13)?;
    Ok(EventRow {
        id: r.get(0)?,
        calendar_id: r.get(1)?,
        remote_id: r.get(2)?,
        series_remote: r.get(3)?,
        summary: r.get(4)?,
        location: r.get(5)?,
        time: read_time(r)?,
        status: EventStatus::parse(&status).ok_or_else(|| unknown(12, "status"))?,
        my_response: Response::parse(&my_response).ok_or_else(|| unknown(13, "my_response"))?,
        organizer_name: r.get(14)?,
        organizer_address: r.get(15)?,
        join_url: r.get(16)?,
    })
}

/// Columns 6 to 11 of `EVENT_COLUMNS`. The CHECK keeps one pair of ends set and the other NULL.
fn read_time(r: &Row<'_>) -> rusqlite::Result<EventTime> {
    if r.get(6)? {
        return Ok(EventTime::AllDay {
            start: date_in(r, 9)?,
            end: date_in(r, 10)?,
        });
    }
    Ok(EventTime::Timed {
        start: instant_in(r, 7)?,
        end: instant_in(r, 8)?,
        zone: r.get(11)?,
    })
}

pub(super) fn instant_in(r: &Row<'_>, column: usize) -> rusqlite::Result<Timestamp> {
    Timestamp::from_second(r.get(column)?)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Integer, Box::new(e)))
}

pub(super) fn date_in(r: &Row<'_>, column: usize) -> rusqlite::Result<Date> {
    let text: String = r.get(column)?;
    text.parse().map_err(|e: jiff::Error| {
        rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e))
    })
}

/// A stored value this build does not name.
pub(super) fn unknown(column: usize, name: &str) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(column, name.into(), Type::Text)
}

/// One stored event, without its body, which a list of events does not show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub id: i64,
    pub calendar_id: i64,
    pub remote_id: String,
    /// Set on each occurrence of a recurring event.
    pub series_remote: Option<String>,
    pub summary: String,
    pub location: Option<String>,
    pub time: EventTime,
    pub status: EventStatus,
    pub my_response: Response,
    pub organizer_name: Option<String>,
    pub organizer_address: Option<String>,
    pub join_url: Option<String>,
}
