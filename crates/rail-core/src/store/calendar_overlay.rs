//! The calendar outbox drawn over the stored events when they are read, so a change the user
//! queued shows before the provider has it and until a re-read shows it. The stored events
//! are never changed: undoing a row shows them as they are again. How each kind of change
//! draws is `calendar_overlay_event`'s; the reads are here.

use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{OptionalExtension, Row};

use super::calendar_outbox::{CalendarOutboxKind, CalendarOutboxState};
use super::calendar_overlay_event::{Overlay, Span, draw, draw_detail, meets};
use super::calendar_view::{EventDetailRow, EventRow, event_by_remote, holds_event};
use super::outbox::json;
use super::{Store, StoreError};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, Attendee};
use crate::ops::WriteMark;

/// A stored event as a read shows it: the account's live outbox rows drawn over it, and the
/// mark of its newest row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownEvent {
    pub event: EventRow,
    pub write: Option<WriteMark>,
}

/// One stored event with its body and attendees, as a read shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownDetail {
    pub detail: EventDetailRow,
    pub attendees: Vec<Attendee>,
    pub write: Option<WriteMark>,
}

/// A row as `OVERLAY_FROM` reads it; `None` for one the overlay leaves out. A payload that
/// does not parse is a change this build cannot send, which the sender fails as permanent;
/// until then it draws nothing and marks nothing.
fn read_overlay(r: &Row<'_>) -> rusqlite::Result<Option<Overlay>> {
    let (kind, state, scope, payload): (String, String, String, String) =
        (r.get(2)?, r.get(3)?, r.get(4)?, r.get(7)?);
    let parsed = (
        CalendarOutboxKind::parse(&kind),
        CalendarOutboxState::parse(&state),
        ChangeScope::parse(&scope),
        serde_json::from_str::<CalendarChange>(&payload),
    );
    let (Some(kind), Some(state), Some(scope), Ok(change)) = parsed else {
        return Ok(None);
    };
    Ok(Some(Overlay {
        calendar_id: r.get(0)?,
        row: r.get(1)?,
        client_token: r.get(8)?,
        kind,
        state,
        scope,
        event_remote: r.get(5)?,
        series_remote: r.get(6)?,
        address: r.get(9)?,
        change,
    }))
}

/// The outbox rows on stored calendars, each with its stored calendar and its account's
/// address. A row names its calendar by the account and the remote id, which is how it
/// outlives the stored calendar.
const OVERLAY_FROM: &str = "SELECT c.id, o.id, o.kind, o.state, o.scope, o.event_remote,
       o.series_remote, o.payload, o.client_token, a.address
     FROM calendar_outbox o JOIN calendars c
       ON c.account_id = o.account_id AND c.remote_id = o.calendar_remote
     JOIN accounts a ON a.id = o.account_id";

impl Store {
    /// `events_overlapping`, each event as a read shows it: its live rows (pending, inflight
    /// or sent) drawn over it in id order, and the mark of its newest row. An event a live
    /// deletion covers is left out. An event a live change moves is shown where its new times
    /// fall: loaded when it moves into the span, left out when it moves out. A live new event
    /// of an asked calendar shows as a provisional event while its times meet the span and no
    /// stored event is what it became.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn events_shown(
        &self,
        from: Timestamp,
        to: Timestamp,
        from_date: Date,
        to_date: Date,
        calendars: &[i64],
    ) -> Result<Vec<ShownEvent>, StoreError> {
        let span = Span {
            from,
            to,
            from_date,
            to_date,
        };
        let stored = self.events_overlapping(from, to, from_date, to_date, calendars)?;
        let rows = self.overlay_rows(calendars)?;
        let moved_in = self.moved_in(&stored, &rows)?;
        let read = stored.into_iter().map(|event| (event, false));
        let loaded = moved_in.into_iter().map(|event| (event, true));
        let mut shown: Vec<ShownEvent> = (read.chain(loaded))
            .filter_map(|(event, loaded)| shown_in(&span, event, loaded, &rows))
            .collect();
        shown.extend(self.provisional_events(&rows, &span)?);
        Ok(shown)
    }

    /// The stored events of the live changes in `rows` that move one occurrence, which
    /// `read` does not hold already.
    fn moved_in(&self, read: &[EventRow], rows: &[Overlay]) -> Result<Vec<EventRow>, StoreError> {
        let wanted: BTreeSet<(i64, &str)> = (rows.iter())
            .filter_map(|row| Some((row.calendar_id, row.moves()?)))
            .collect();
        let held = |calendar: i64, remote: &str| {
            (read.iter()).any(|event| event.calendar_id == calendar && event.remote_id == remote)
        };
        let mut loaded = Vec::new();
        for (calendar, remote) in wanted.into_iter().filter(|(c, r)| !held(*c, r)) {
            loaded.extend(event_by_remote(&self.conn, calendar, remote)?.map(|d| d.event));
        }
        Ok(loaded)
    }

    /// The provisional events of the live new events in `rows` whose times meet `span`.
    fn provisional_events(
        &self,
        rows: &[Overlay],
        span: &Span,
    ) -> Result<Vec<ShownEvent>, StoreError> {
        let mut drawn = Vec::new();
        for row in rows {
            let Some(event) = row.provisional() else {
                continue;
            };
            if meets(&event.time, span) && !self.already_stored(row)? {
                let write = Some(row.mark());
                drawn.push(ShownEvent { event, write });
            }
        }
        Ok(drawn)
    }

    /// Whether the event new event `row` makes is stored already, under the id it chose:
    /// then that event shows instead of a provisional one. A row with no id yet cannot tell.
    fn already_stored(&self, row: &Overlay) -> Result<bool, StoreError> {
        match row.event_remote.as_deref() {
            Some(remote) => holds_event(&self.conn, row.calendar_id, remote),
            None => Ok(false),
        }
    }

    /// `event_detail` and `event_attendees`, as a read shows them: as `events_shown` draws the
    /// event, a deletion marking it without hiding it, and an answer as the response of the
    /// attendee at the account's address. An id below zero is a provisional event, `-row`.
    /// `None` when no event has the id.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn event_shown(&self, id: i64) -> Result<Option<ShownDetail>, StoreError> {
        self.event_shown_without(id, &[])
    }

    /// `event_shown` with the outbox rows whose ids are in `left_out` not drawn: the event as
    /// it reads without them. An answer is judged this way on a second try of the same
    /// request, without the rows the first try queued.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn event_shown_without(
        &self,
        id: i64,
        left_out: &[i64],
    ) -> Result<Option<ShownDetail>, StoreError> {
        if id < 0 {
            return self.provisional_shown(id, left_out);
        }
        let Some(detail) = self.event_detail(id)? else {
            return Ok(None);
        };
        let attendees = self.event_attendees(id)?;
        let calendar_id = detail.event.calendar_id;
        let rows: Vec<Overlay> = (self.overlay_rows(&[calendar_id])?.into_iter())
            .filter(|row| !left_out.contains(&row.row))
            .collect();
        let own = self.own_address(calendar_id)?;
        Ok(Some(draw_detail(detail, attendees, &rows, own.as_deref())))
    }

    /// The detail of provisional event `id`, `-row`: the live new event `row`'s draft. `None`
    /// for any other id, for a row in `left_out`, and for a new event stored already.
    fn provisional_shown(
        &self,
        id: i64,
        left_out: &[i64],
    ) -> Result<Option<ShownDetail>, StoreError> {
        let Some(row) = id.checked_neg().filter(|row| !left_out.contains(row)) else {
            return Ok(None);
        };
        let sql = format!("{OVERLAY_FROM} WHERE o.id = ?1");
        let read = self.conn.query_row(&sql, [row], read_overlay).optional()?;
        let Some(row) = read.flatten() else {
            return Ok(None);
        };
        if self.already_stored(&row)? {
            return Ok(None);
        }
        Ok(row.provisional_detail())
    }

    /// The newest live row (pending, inflight or sent) that draws an answer over `event`,
    /// leaving out the rows in `left_out`; with `whole_series`, only a row for its whole
    /// series counts. The row's id and its answer.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn live_answer_over(
        &self,
        event: &EventRow,
        left_out: &[i64],
        whole_series: bool,
    ) -> Result<Option<(i64, Answer)>, StoreError> {
        let rows = self.overlay_rows(&[event.calendar_id])?;
        let counted = |row: &&Overlay| {
            !left_out.contains(&row.row)
                && row.covers(event)
                && (!whole_series || row.scope == ChangeScope::Series)
        };
        Ok((rows.iter().rev().filter(counted)).find_map(|row| Some((row.row, row.answer()?))))
    }

    /// The outbox rows of the stored calendars `calendars` names, oldest first.
    fn overlay_rows(&self, calendars: &[i64]) -> Result<Vec<Overlay>, StoreError> {
        let sql =
            format!("{OVERLAY_FROM} WHERE c.id IN (SELECT value FROM json_each(?1)) ORDER BY o.id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([json(&calendars)], read_overlay)?;
        let mut drawn = Vec::new();
        for row in rows {
            drawn.extend(row?);
        }
        Ok(drawn)
    }

    /// The address of the account the stored calendar belongs to.
    fn own_address(&self, calendar_id: i64) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT a.address FROM calendars c JOIN accounts a ON a.id = c.account_id
                 WHERE c.id = ?1",
                [calendar_id],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// `event` as a read of `span` shows it, drawn over by `rows`; `None` when a deletion hides
/// it, or when its drawn times leave the span. An event `loaded` for a change that moves it
/// always meets the span by its drawn times; one the read returned does unless they changed.
fn shown_in(span: &Span, event: EventRow, loaded: bool, rows: &[Overlay]) -> Option<ShownEvent> {
    let stored_time = event.time.clone();
    let drawn = draw(event, rows);
    let moved = loaded || drawn.event.time != stored_time;
    if drawn.hidden || (moved && !meets(&drawn.event.time, span)) {
        return None;
    }
    Some(ShownEvent {
        event: drawn.event,
        write: drawn.write,
    })
}
