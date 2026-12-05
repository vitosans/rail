//! Clearing the calendar outbox's sent rows: a re-read of a calendar clears the rows it shows,
//! in the order they were sent, and a calendar that is removed takes its sent rows with it.
//! Every clear runs in the caller's transaction.

use rusqlite::{Transaction, params};

use super::StoreError;
use super::calendar_outbox::CLEAR_AFTER_REREADS;
use super::calendar_view::{EventDetailRow, attendees_of, event_by_remote, holds_event};
use super::outbox::json;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{EventChanges, EventTimes};
use crate::calendar::event_rules::plain_description;
use crate::calendar::model::{Attendee, EventStatus, Response};

/// One sent row as a re-read clears it.
struct SentRow {
    id: i64,
    series: bool,
    event_remote: Option<String>,
    series_remote: Option<String>,
    payload: String,
    rereads: u32,
}

impl SentRow {
    /// Whether the two rows answer for one occurrence: the same occurrence, or the same series
    /// when either of them is for the whole series.
    fn overlaps(&self, other: &Self) -> bool {
        let occurrence = self.event_remote.is_some() && self.event_remote == other.event_remote;
        let series = self.series_remote.is_some()
            && self.series_remote == other.series_remote
            && (self.series || other.series);
        occurrence || series
    }

    /// The row's change; none for a payload this build cannot read.
    fn change(&self) -> Option<CalendarChange> {
        serde_json::from_str(&self.payload).ok()
    }
}

/// The sent rows of calendar `calendar_id`, oldest first.
fn sent_rows(tx: &Transaction, calendar_id: i64) -> Result<Vec<SentRow>, StoreError> {
    let mut stmt = tx.prepare(
        "SELECT o.id, o.scope, o.event_remote, o.series_remote, o.payload, o.rereads
         FROM calendar_outbox o JOIN calendars c
           ON c.account_id = o.account_id AND c.remote_id = o.calendar_remote
         WHERE c.id = ?1 AND o.state = 'sent' ORDER BY o.id",
    )?;
    let rows = stmt.query_map([calendar_id], |r| {
        Ok(SentRow {
            id: r.get(0)?,
            series: r.get::<_, String>(1)? == ChangeScope::Series.as_str(),
            event_remote: r.get(2)?,
            series_remote: r.get(3)?,
            payload: r.get(4)?,
            rereads: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A successful events write of calendar `calendar_id` is one re-read for its sent rows. The
/// newest answer must win on every occurrence, and the rows of one occurrence are sent in the
/// order they were made, so they clear in that order too: oldest first, a row is held while an
/// older row it overlaps (`SentRow::overlaps`) is kept in this pass. A row that is not held
/// goes when the calendar now shows its change or its event is gone; otherwise it counts the
/// re-read. Every row goes at `CLEAR_AFTER_REREADS`, held or not. A row whose payload does not
/// parse never shows, so it only counts. Runs in the events write's transaction, so a failed
/// write counts nothing.
pub(crate) fn clear_sent(tx: &Transaction, calendar_id: i64) -> Result<(), StoreError> {
    let sent = sent_rows(tx, calendar_id)?;
    let mut kept: Vec<&SentRow> = Vec::new();
    for row in &sent {
        let rereads = row.rereads.saturating_add(1);
        let held = kept.iter().any(|older| older.overlaps(row));
        let (event, change) = (row.event_remote.as_deref(), row.change());
        let clears = rereads >= CLEAR_AFTER_REREADS
            || (!held && shown(tx, calendar_id, event, change.as_ref())?);
        if clears {
            tx.execute("DELETE FROM calendar_outbox WHERE id = ?1", [row.id])?;
        } else {
            tx.execute(
                "UPDATE calendar_outbox SET rereads = ?2 WHERE id = ?1",
                params![row.id, rereads],
            )?;
            kept.push(row);
        }
    }
    Ok(())
}

/// Whether the calendar's stored copy shows `change`, made to occurrence `event_remote` (for a
/// new event, the id it was made under). An answer shows as `my_response`, a change as every
/// field it changed, a deletion as the event cancelled; for all three a gone event counts as
/// shown. A new event shows as an event holding its id, as its own or as its series'. A row
/// with no event, or a change this build cannot read, never shows.
fn shown(
    tx: &Transaction,
    calendar_id: i64,
    event_remote: Option<&str>,
    change: Option<&CalendarChange>,
) -> Result<bool, StoreError> {
    let (Some(remote), Some(change)) = (event_remote, change) else {
        return Ok(false);
    };
    if let CalendarChange::Create { .. } = change {
        return holds_event(tx, calendar_id, remote);
    }
    let Some(stored) = event_by_remote(tx, calendar_id, remote)? else {
        return Ok(true);
    };
    Ok(match change {
        CalendarChange::Respond { answer, .. } => {
            stored.event.my_response == Response::from(*answer)
        }
        CalendarChange::Update { changes, .. } => {
            let attendees = attendees_of(tx, stored.event.id)?;
            changes_shown(&stored, &attendees, changes)
        }
        CalendarChange::Delete => stored.event.status == EventStatus::Cancelled,
        CalendarChange::Create { .. } => false,
    })
}

/// Whether `stored`, with its `attendees`, shows every field `changes` changes: each text and
/// the times equal to the new value (an empty place as none; descriptions as Rail saves them,
/// so a provider's CRLF line ends and final newline make no difference), every added guest
/// there with their role, every removed one gone, every moved one in their new role or gone,
/// and a link when a meeting was asked for. Addresses compare without regard to ASCII case.
fn changes_shown(stored: &EventDetailRow, attendees: &[Attendee], changes: &EventChanges) -> bool {
    let event = &stored.event;
    let place = event.location.as_deref().unwrap_or_default();
    let body = plain_description(stored.body.as_deref().unwrap_or_default());
    let fields = (changes.title.as_ref()).is_none_or(|title| event.summary == title.after)
        && (changes.place.as_ref()).is_none_or(|change| place == change.after)
        && (changes.times.as_ref())
            .is_none_or(|times| EventTimes::from(&event.time) == times.after)
        && (changes.description.as_ref()).is_none_or(|text| body == plain_description(&text.after))
        && (changes.meeting.is_none() || event.join_url.is_some());
    let at = |address: &str| (attendees.iter()).find(|a| a.address.eq_ignore_ascii_case(address));
    let guests = (changes.added.iter())
        .all(|guest| at(&guest.address).is_some_and(|a| a.role == guest.role))
        && changes.removed.iter().all(|gone| at(gone.get()).is_none())
        && (changes.role_changed.iter())
            .all(|moved| at(moved.address.get()).is_none_or(|a| a.role == moved.role));
    fields && guests
}

/// Delete the sent rows of the account's calendars that `kept` does not name, before those
/// calendars go: no re-read of a removed calendar will clear them. Unsent rows stay for the
/// sender, which fails them when the provider no longer has the calendar.
pub(crate) fn clear_removed(
    tx: &Transaction,
    account_id: i64,
    kept: &[i64],
) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM calendar_outbox
         WHERE account_id = ?1 AND state = 'sent' AND calendar_remote IN (
           SELECT remote_id FROM calendars
           WHERE account_id = ?1 AND id NOT IN (SELECT value FROM json_each(?2)))",
        params![account_id, json(&kept)],
    )?;
    Ok(())
}
