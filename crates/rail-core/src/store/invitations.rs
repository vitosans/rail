//! The meeting invitation a message carries, written with its body. A body fetched again
//! replaces the parsed columns and keeps the answer; a body without an invitation deletes the
//! row.

use rusqlite::{OptionalExtension, Transaction, params};

use super::StoreError;
use crate::calendar::invitation::InviteStart;
use crate::provider::Body;

const UPSERT: &str = "INSERT INTO invitations (message_id, method, ical_uid, sequence,
    recurrence_id, recurring, organizer, attendee, summary, starts_at, ends_at, start_date,
    end_date, start_text, event_remote, outdated)
  VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
  ON CONFLICT(message_id) DO UPDATE SET
    method = excluded.method, ical_uid = excluded.ical_uid, sequence = excluded.sequence,
    recurrence_id = excluded.recurrence_id, recurring = excluded.recurring,
    organizer = excluded.organizer, attendee = excluded.attendee, summary = excluded.summary,
    starts_at = excluded.starts_at, ends_at = excluded.ends_at,
    start_date = excluded.start_date, end_date = excluded.end_date,
    start_text = excluded.start_text, event_remote = excluded.event_remote,
    outdated = excluded.outdated";

/// The five time columns, all written each time so a start that changes form leaves no old
/// value behind.
#[derive(Default)]
struct TimeColumns {
    starts_at: Option<i64>,
    ends_at: Option<i64>,
    start_date: Option<String>,
    end_date: Option<String>,
    start_text: Option<String>,
}

impl TimeColumns {
    fn of(starts: Option<&InviteStart>) -> Self {
        match starts {
            Some(InviteStart::Instant { start, end }) => Self {
                starts_at: Some(start.as_second()),
                ends_at: Some(end.as_second()),
                ..Self::default()
            },
            Some(InviteStart::Date { start, end }) => Self {
                start_date: Some(start.to_string()),
                end_date: Some(end.to_string()),
                ..Self::default()
            },
            Some(InviteStart::Text { text }) => Self {
                start_text: Some(text.clone()),
                ..Self::default()
            },
            None => Self::default(),
        }
    }
}

/// Write the invitation `body` carries for message `message` of account `account`, or delete
/// the message's row when it carries none. A body whose provider could not say leaves the row
/// as it is.
pub(super) fn store_invitation(
    tx: &Transaction,
    account: i64,
    message: i64,
    body: &Body,
) -> Result<(), StoreError> {
    if body.invitation_unknown {
        return Ok(());
    }
    let Some(facts) = &body.invitation else {
        tx.execute(
            "DELETE FROM invitations WHERE message_id = ?1",
            params![message],
        )?;
        return Ok(());
    };
    let attendee = own_address(tx, account, &facts.attendees)?;
    let times = TimeColumns::of(facts.starts.as_ref());
    tx.execute(
        UPSERT,
        params![
            message,
            facts.method.as_str(),
            facts.ical_uid,
            facts.sequence,
            facts.recurrence_id,
            facts.recurring,
            facts.organizer,
            attendee,
            facts.summary,
            times.starts_at,
            times.ends_at,
            times.start_date,
            times.end_date,
            times.start_text,
            facts.event_remote,
            facts.outdated
        ],
    )?;
    Ok(())
}

/// The account's own address (stored lower case) when it is one of `attendees`.
fn own_address(
    tx: &Transaction,
    account: i64,
    attendees: &[String],
) -> Result<Option<String>, StoreError> {
    let address: Option<String> = tx
        .query_row(
            "SELECT address FROM accounts WHERE id = ?1",
            params![account],
            |r| r.get(0),
        )
        .optional()?;
    Ok(address.filter(|address| attendees.contains(address)))
}
