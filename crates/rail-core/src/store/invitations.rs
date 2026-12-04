//! The meeting invitation a message carries, written with its body, and read back with its
//! message. A body fetched again replaces the parsed columns and keeps the answer; a body
//! without an invitation deletes the row.

use std::fmt;

use jiff::civil::Date;
use rusqlite::{OptionalExtension, Row, Transaction, params};

use super::calendar_outbox::CalendarOutboxRow;
use super::calendar_view::{date_in, instant_in, unknown};
use super::outbox::json;
use super::view::read_vouched;
use super::{Store, StoreError};
use crate::calendar::change::CalendarChange;
use crate::calendar::invitation::{InviteMethod, InviteStart};
use crate::calendar::model::{Answer, Response};
use crate::config::AccountKind;
use crate::ops::AnsweredBy;
use crate::provider::Body;
use crate::provider::auth_results::aligned;

/// An invitation as the store keeps it, with the message that carried it and the account the
/// message is in. Every text but the account's address came from an email or its provider.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredInvitation {
    pub message_id: i64,
    pub account_id: i64,
    pub account_kind: AccountKind,
    /// The account's address, lower case.
    pub account_address: String,
    pub message_remote: String,
    pub thread_remote: String,
    /// The message's Message-ID header.
    pub invitation_id: Option<String>,
    pub subject: String,
    /// When the provider received the message, Unix milliseconds.
    pub received_ms: i64,
    pub method: InviteMethod,
    pub ical_uid: Option<String>,
    pub sequence: i32,
    /// The occurrence, as written after its name.
    pub recurrence_id: Option<String>,
    pub recurring: bool,
    pub organizer: Option<String>,
    /// The account's own address, when the invitation lists it as a guest.
    pub attendee: Option<String>,
    pub summary: Option<String>,
    pub starts: Option<InviteStart>,
    /// Microsoft 365: the event the request points to.
    pub event_remote: Option<String>,
    /// Microsoft 365 says so, or a newer request for the same event replaces it: on Gmail, one
    /// whose organizer stands verified, or any when this one's does not (`replaced_by`).
    pub outdated: bool,
    /// The answer recorded on the invitation, and how it was given.
    pub answered: Option<(Answer, AnsweredBy)>,
    /// The From domains the message's receiving server vouched for.
    pub vouched_domains: Vec<String>,
}

impl StoredInvitation {
    /// What a list or a queued answer calls it: the summary, else the subject, else nothing.
    #[must_use]
    pub fn label(&self) -> String {
        self.summary.clone().unwrap_or_else(|| self.subject.clone())
    }

    /// Whether the invitation names an organizer the receiving server did not vouch for. An
    /// email can name any meeting's UID and organizer, and Gmail links no message to its
    /// event, so only the server's word stands for the organizer. Microsoft 365 links the
    /// message to its event itself, and an invitation that names no organizer claims none.
    #[must_use]
    pub fn organizer_unverified(&self) -> bool {
        unverified(
            self.account_kind,
            self.organizer.as_deref(),
            &self.vouched_domains,
        )
    }

    /// Whether one of `newer`, the newer requests in the same account for the same UID and
    /// occurrence from the same organizer, each given by its vouched domains, replaces this
    /// one: one whose organizer stands verified does, and any does when this one's does not
    /// either. An email can copy the UID and organizer, so an unverified one never replaces a
    /// verified one.
    fn replaced_by(&self, newer: &[Vec<String>]) -> bool {
        let organizer = self.organizer.as_deref();
        let verified = |vouched: &Vec<String>| !unverified(self.account_kind, organizer, vouched);
        !newer.is_empty() && (self.organizer_unverified() || newer.iter().any(verified))
    }
}

/// Whether an invitation in an account of `kind` names an `organizer` outside the domains the
/// receiving server vouched for (`vouched`), as `StoredInvitation::organizer_unverified` says.
fn unverified(kind: AccountKind, organizer: Option<&str>, vouched: &[String]) -> bool {
    match (kind, organizer) {
        (AccountKind::Gmail, Some(organizer)) => !aligned(organizer, vouched),
        (AccountKind::Gmail, None) | (AccountKind::M365, _) => false,
    }
}

/// The bounds of the invitations a list holds: requests received since `received_since_ms`
/// (Unix milliseconds), or for an event that starts after `now` (Unix seconds) or on `today`
/// or later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvitationWindow {
    pub received_since_ms: i64,
    pub now: i64,
    pub today: Date,
}

/// An invitation's columns, its message's, its thread's remote id and its account's, with what
/// `outdated` is worked out from: the row's own flag, and the newer requests in the same
/// account for the same event. Microsoft 365's names the event by the event it points to, and
/// any newer one outdates it. Google's names it by its UID and occurrence (an update of one
/// occurrence leaves the series' invitation standing), from the same organizer: the UID and
/// the organizer are the email's text, so the last column lists each such newer request's
/// message id and vouched domains, and `StoredInvitation::replaced_by` decides. Newer is a
/// higher sequence, then a later arrival. One lookup per key, so each starts from its own
/// index (`invitations_by_uid`, `invitations_by_event`) rather than the account's mail.
pub(super) const INVITATION_SELECT: &str = "SELECT i.message_id, m.account_id, a.kind, a.address,
    m.remote_id, t.remote_id, m.message_id, m.subject, m.internal_date, i.method, i.ical_uid,
    i.sequence, i.recurrence_id, i.recurring, i.organizer, i.attendee, i.summary, i.starts_at,
    i.ends_at, i.start_date, i.end_date, i.start_text, i.event_remote,
    i.outdated OR EXISTS (
      SELECT 1 FROM invitations n JOIN messages nm ON nm.id = n.message_id
      WHERE n.event_remote = i.event_remote
        AND nm.account_id = m.account_id AND n.message_id <> i.message_id
        AND n.method = 'request'
        AND (n.sequence > i.sequence
          OR (n.sequence = i.sequence AND nm.internal_date > m.internal_date))),
    i.answer, i.answered_by, m.vouched_domains,
    (SELECT json_group_array(json_array(nm.id, nm.vouched_domains))
      FROM invitations n JOIN messages nm ON nm.id = n.message_id
      WHERE n.ical_uid = i.ical_uid AND n.recurrence_id IS i.recurrence_id
        AND n.organizer IS i.organizer AND nm.account_id = m.account_id AND n.message_id <> i.message_id
        AND n.method = 'request'
        AND (n.sequence > i.sequence
          OR (n.sequence = i.sequence AND nm.internal_date > m.internal_date)))
  FROM invitations i JOIN messages m ON m.id = i.message_id
    JOIN threads t ON t.id = m.thread_id JOIN accounts a ON a.id = m.account_id";

/// What `invitations_in` adds to `INVITATION_SELECT`: the accounts (`?1`, a JSON array), the
/// window (`?2` to `?4`), the one message (`?5`, or NULL) and the limit (`?6`).
pub(super) const IN_WINDOW: &str = "WHERE m.account_id IN (SELECT value FROM json_each(?1))
    AND i.method = 'request'
    AND (m.internal_date >= ?2 OR i.starts_at > ?3 OR i.start_date >= ?4)
    AND (?5 IS NULL OR i.message_id = ?5)
  ORDER BY m.internal_date DESC, i.message_id DESC LIMIT ?6";

impl Store {
    /// The invitation message `message` carries, with its message; `None` when it carries
    /// none or no message has the id.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn invitation(&self, message: i64) -> Result<Option<StoredInvitation>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!("{INVITATION_SELECT} WHERE i.message_id = ?1"))?;
        let mut rows = stmt.query_map([message], read_invitation)?;
        Ok(rows.next().transpose()?)
    }

    /// The requests of `accounts` inside `window`, newest arrival first, at most `limit`;
    /// with `message`, only that message's.
    ///
    /// # Errors
    /// The store could not be read, or holds a value this build does not know.
    pub fn invitations_in(
        &self,
        accounts: &[i64],
        window: InvitationWindow,
        message: Option<i64>,
        limit: usize,
    ) -> Result<Vec<StoredInvitation>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!("{INVITATION_SELECT} {IN_WINDOW}"))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(
            params![
                json(&accounts),
                window.received_since_ms,
                window.now,
                window.today.to_string(),
                message,
                limit
            ],
            read_invitation,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// A row as `INVITATION_SELECT` reads it.
fn read_invitation(r: &Row<'_>) -> rusqlite::Result<StoredInvitation> {
    let (kind, method): (String, String) = (r.get(2)?, r.get(9)?);
    let read = StoredInvitation {
        message_id: r.get(0)?,
        account_id: r.get(1)?,
        account_kind: AccountKind::parse(&kind).ok_or_else(|| unknown(2, "kind"))?,
        account_address: r.get(3)?,
        message_remote: r.get(4)?,
        thread_remote: r.get(5)?,
        invitation_id: r.get(6)?,
        subject: r.get(7)?,
        received_ms: r.get(8)?,
        method: parse_method(&method).ok_or_else(|| unknown(9, "method"))?,
        ical_uid: r.get(10)?,
        sequence: r.get(11)?,
        recurrence_id: r.get(12)?,
        recurring: r.get(13)?,
        organizer: r.get(14)?,
        attendee: r.get(15)?,
        summary: r.get(16)?,
        starts: read_starts(r)?,
        event_remote: r.get(22)?,
        outdated: r.get(23)?,
        answered: read_answered(r)?,
        vouched_domains: read_vouched_column(r)?,
    };
    let replaced = read.replaced_by(&read_newer(r)?);
    Ok(StoredInvitation {
        outdated: read.outdated || replaced,
        ..read
    })
}

/// Column 26: the message's vouched domains, none when the column is empty or unreadable.
fn read_vouched_column(r: &Row<'_>) -> rusqlite::Result<Vec<String>> {
    let (message, json): (i64, Option<String>) = (r.get(0)?, r.get(26)?);
    Ok(vouched(message, json))
}

/// Column 27: the vouched domains of each newer request with the same UID and organizer, each
/// read as `read_vouched_column` reads the row's own.
fn read_newer(r: &Row<'_>) -> rusqlite::Result<Vec<Vec<String>>> {
    let json: String = r.get(27)?;
    let newer: Vec<(i64, Option<String>)> =
        serde_json::from_str(&json).map_err(|_| unknown(27, "newer requests"))?;
    Ok((newer.into_iter())
        .map(|(message, json)| vouched(message, json))
        .collect())
}

/// Message `message`'s vouched domains column `json`, none when it is empty or unreadable.
fn vouched(message: i64, json: Option<String>) -> Vec<String> {
    json.map(|json| read_vouched(message, &json))
        .unwrap_or_default()
}

fn parse_method(text: &str) -> Option<InviteMethod> {
    match text {
        "request" => Some(InviteMethod::Request),
        "cancel" => Some(InviteMethod::Cancel),
        _ => None,
    }
}

/// Columns 17 to 21: whichever form of start the row was written with.
fn read_starts(r: &Row<'_>) -> rusqlite::Result<Option<InviteStart>> {
    let (starts_at, start_date, start_text): (Option<i64>, Option<String>, Option<String>) =
        (r.get(17)?, r.get(19)?, r.get(21)?);
    if starts_at.is_some() {
        return Ok(Some(InviteStart::Instant {
            start: instant_in(r, 17)?,
            end: instant_in(r, 18)?,
        }));
    }
    if start_date.is_some() {
        return Ok(Some(InviteStart::Date {
            start: date_in(r, 19)?,
            end: date_in(r, 20)?,
        }));
    }
    Ok(start_text.map(|text| InviteStart::Text { text }))
}

/// Columns 24 and 25: the answer recorded, with how it was given.
fn read_answered(r: &Row<'_>) -> rusqlite::Result<Option<(Answer, AnsweredBy)>> {
    let (answer, by): (Option<String>, Option<String>) = (r.get(24)?, r.get(25)?);
    let (Some(answer), Some(by)) = (answer, by) else {
        return Ok(None);
    };
    let answer = match Response::parse(&answer) {
        Some(Response::Accepted) => Answer::Accepted,
        Some(Response::Tentative) => Answer::Tentative,
        Some(Response::Declined) => Answer::Declined,
        _ => return Err(unknown(24, "answer")),
    };
    let by = AnsweredBy::parse(&by).ok_or_else(|| unknown(25, "answered_by"))?;
    Ok(Some((answer, by)))
}

impl fmt::Debug for StoredInvitation {
    /// Ids, the provider's remote ids, flags and the sequence; the lengths of the texts from
    /// the email. No address, UID, Message-ID, subject or summary.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredInvitation")
            .field("message_id", &self.message_id)
            .field("account_id", &self.account_id)
            .field("account_kind", &self.account_kind)
            .field("message_remote", &self.message_remote)
            .field("method", &self.method)
            .field("sequence", &self.sequence)
            .field("recurring", &self.recurring)
            .field("has_uid", &self.ical_uid.is_some())
            .field("has_organizer", &self.organizer.is_some())
            .field("has_attendee", &self.attendee.is_some())
            .field("summary_len", &self.summary.as_ref().map(String::len))
            .field("event_remote", &self.event_remote)
            .field("outdated", &self.outdated)
            .field("answered", &self.answered)
            .finish_non_exhaustive()
    }
}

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

/// Record on its invitation the answer a sent row gave `by` its route, at `now`. Only a
/// row answering an invitation in mail has one, and only while its message is still the one
/// the answer was queued from, in the row's account: message ids are reused, so the message's
/// remote id must match the queued one.
pub(super) fn record_answer(
    tx: &Transaction,
    row: &CalendarOutboxRow,
    by: AnsweredBy,
    now: i64,
) -> Result<(), StoreError> {
    let Some(CalendarChange::Respond {
        answer,
        invitation: Some(reply),
        ..
    }) = &row.change
    else {
        return Ok(());
    };
    let Some(message) = row.message_id else {
        return Ok(());
    };
    tx.execute(
        "UPDATE invitations SET answer = ?1, answered_at = ?2, answered_by = ?3
         WHERE message_id = ?4 AND EXISTS (SELECT 1 FROM messages
             WHERE id = ?4 AND remote_id = ?5 AND account_id = ?6)",
        params![
            answer.as_str(),
            now,
            by.as_str(),
            message,
            reply.message_remote,
            row.account_id
        ],
    )?;
    Ok(())
}
