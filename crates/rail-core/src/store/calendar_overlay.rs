//! The calendar outbox drawn over the stored events when they are read, so a change the user
//! queued shows before the provider has it and until a re-read shows it. The stored events
//! are never changed: undoing a row shows them as they are again.

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{OptionalExtension, Row};

use super::calendar_outbox::{CalendarOutboxKind, CalendarOutboxState};
use super::calendar_view::{EventDetailRow, EventRow};
use super::outbox::json;
use super::{Store, StoreError};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, Attendee, Response};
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

/// One outbox row as the overlay draws it.
struct Overlay {
    /// The stored calendar the row's calendar is: the same account and remote id.
    calendar_id: i64,
    row: i64,
    kind: CalendarOutboxKind,
    state: CalendarOutboxState,
    scope: ChangeScope,
    event_remote: Option<String>,
    series_remote: Option<String>,
    change: CalendarChange,
}

impl Overlay {
    /// Whether the row is about `event`: its occurrence, or for scope `Series` any occurrence
    /// of its series, in the same calendar.
    fn covers(&self, event: &EventRow) -> bool {
        if self.calendar_id != event.calendar_id {
            return false;
        }
        let series = self.scope == ChangeScope::Series
            && self.series_remote.is_some()
            && self.series_remote == event.series_remote;
        series || self.event_remote.as_deref() == Some(event.remote_id.as_str())
    }

    fn mark(&self) -> WriteMark {
        WriteMark {
            row: self.row,
            kind: self.kind.into(),
            state: self.state.into(),
        }
    }

    /// The answer the row draws; none for a failed row, which only marks its event.
    fn answer(&self) -> Option<Answer> {
        if self.state == CalendarOutboxState::Failed {
            return None;
        }
        match self.change {
            CalendarChange::Respond { answer, .. } => Some(answer),
        }
    }
}

/// What the rows make of one event: the answer of the newest row that draws one, and the
/// mark of the newest row of any state. The rows are in id order.
fn draw(event: &EventRow, rows: &[Overlay]) -> (Option<Answer>, Option<WriteMark>) {
    let covering: Vec<&Overlay> = rows.iter().filter(|row| row.covers(event)).collect();
    let answer = covering.iter().rev().find_map(|row| row.answer());
    let mark = covering.last().map(|row| row.mark());
    (answer, mark)
}

/// `event` with `answer` as its own response.
fn answered(event: EventRow, answer: Option<Answer>) -> EventRow {
    match answer {
        Some(answer) => EventRow {
            my_response: Response::from(answer),
            ..event
        },
        None => event,
    }
}

/// `attendees` with `answer` as the response of the one at the account's address `own`,
/// compared without regard to ASCII case as Rail compares addresses. An answer given through
/// another address (an alias, a group) changes no attendee until the re-read.
fn attendees_answered(attendees: Vec<Attendee>, own: &str, answer: Answer) -> Vec<Attendee> {
    attendees
        .into_iter()
        .map(|attendee| {
            if attendee.address.eq_ignore_ascii_case(own) {
                Attendee {
                    response: Response::from(answer),
                    ..attendee
                }
            } else {
                attendee
            }
        })
        .collect()
}

/// A row as `OVERLAY_ROWS` reads it; `None` for one the overlay leaves out. A payload that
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
        kind,
        state,
        scope,
        event_remote: r.get(5)?,
        series_remote: r.get(6)?,
        change,
    }))
}

/// The outbox rows of the stored calendars `?1` names, oldest first. A row names its
/// calendar by the account and the remote id, which is how it outlives the stored calendar.
const OVERLAY_ROWS: &str = "SELECT c.id, o.id, o.kind, o.state, o.scope, o.event_remote,
       o.series_remote, o.payload
     FROM calendar_outbox o JOIN calendars c
       ON c.account_id = o.account_id AND c.remote_id = o.calendar_remote
     WHERE c.id IN (SELECT value FROM json_each(?1))
     ORDER BY o.id";

impl Store {
    /// `events_overlapping`, each event as a read shows it: the answer of its newest live row
    /// (pending, inflight or sent) as its own response, and the mark of its newest row.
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
        let events = self.events_overlapping(from, to, from_date, to_date, calendars)?;
        let rows = self.overlay_rows(calendars)?;
        Ok(events
            .into_iter()
            .map(|event| {
                let (answer, write) = draw(&event, &rows);
                ShownEvent {
                    event: answered(event, answer),
                    write,
                }
            })
            .collect())
    }

    /// `event_detail` and `event_attendees`, as a read shows them: as `events_shown` draws the
    /// event, and the answer as the response of the attendee at the account's address. `None`
    /// when no event has the id.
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
        let Some(detail) = self.event_detail(id)? else {
            return Ok(None);
        };
        let mut attendees = self.event_attendees(id)?;
        let calendar_id = detail.event.calendar_id;
        let rows: Vec<Overlay> = (self.overlay_rows(&[calendar_id])?.into_iter())
            .filter(|row| !left_out.contains(&row.row))
            .collect();
        let (answer, write) = draw(&detail.event, &rows);
        if let (Some(answer), Some(own)) = (answer, self.own_address(calendar_id)?) {
            attendees = attendees_answered(attendees, &own, answer);
        }
        let detail = EventDetailRow {
            event: answered(detail.event, answer),
            ..detail
        };
        Ok(Some(ShownDetail {
            detail,
            attendees,
            write,
        }))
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

    fn overlay_rows(&self, calendars: &[i64]) -> Result<Vec<Overlay>, StoreError> {
        let mut stmt = self.conn.prepare(OVERLAY_ROWS)?;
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
