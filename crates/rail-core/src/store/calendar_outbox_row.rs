//! A calendar outbox row and the change that queues one: their kinds and states, and how a row
//! is read. `calendar_outbox` re-exports them.

use std::fmt;

use rusqlite::Row;

use super::calendar_view::unknown;
use crate::calendar::change::{CalendarChange, ChangeScope};

/// What a row changes; the `kind` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarOutboxKind {
    Respond,
    Create,
    Update,
    Delete,
}

impl CalendarOutboxKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Respond => "respond",
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    /// The kind a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "respond" => Self::Respond,
            "create" => Self::Create,
            "update" => Self::Update,
            "delete" => Self::Delete,
            _ => return None,
        })
    }

    /// The kind of row that queues `change`.
    #[must_use]
    pub fn of(change: &CalendarChange) -> Self {
        match change {
            CalendarChange::Respond { .. } => Self::Respond,
            CalendarChange::Create { .. } => Self::Create,
            CalendarChange::Update { .. } => Self::Update,
            CalendarChange::Delete => Self::Delete,
        }
    }
}

/// Where a row is; the `state` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarOutboxState {
    Pending,
    Inflight,
    Sent,
    Failed,
}

impl CalendarOutboxState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Inflight => "inflight",
            Self::Sent => "sent",
            Self::Failed => "failed",
        }
    }

    /// The state a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pending" => Self::Pending,
            "inflight" => Self::Inflight,
            "sent" => Self::Sent,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

/// A change to queue. Its kind is the change's. `label` is the event's summary when queued, the
/// provider's text, kept as given.
#[derive(Clone, PartialEq, Eq)]
pub struct NewCalendarWrite {
    pub account_id: i64,
    pub change: CalendarChange,
    pub scope: ChangeScope,
    pub calendar_remote: String,
    /// The stored event acted on; `None` for a create, and for an answer to an invitation Rail
    /// holds no stored event for.
    pub event_id: Option<i64>,
    pub event_remote: Option<String>,
    /// Required for scope `Series`.
    pub series_remote: Option<String>,
    pub label: String,
    /// The event's start when queued: Unix seconds for a timed event, `YYYY-MM-DD` for an
    /// all-day one.
    pub starts_at: Option<i64>,
    pub start_date: Option<String>,
    /// Not sent before this, Unix seconds: the undo grace.
    pub not_before: i64,
    pub client_token: String,
    /// The message whose invitation an answer replies to; only an answer has one. A message id
    /// can be reused once its message is gone, so a reader also compares the remote id the
    /// change's snapshot names.
    pub message_id: Option<i64>,
    /// The event's iCalendar UID: an answer to a stored event copies it from the event, an
    /// answer to an invitation from the invitation.
    pub ical_uid: Option<String>,
    /// The key every try of a new event sends; only a create has one.
    pub create_key: Option<String>,
}

/// One row, as the sender needs it. `label` and `last_error` hold provider text, kept as given.
#[derive(Clone, PartialEq, Eq)]
pub struct CalendarOutboxRow {
    pub id: i64,
    pub account_id: i64,
    pub kind: CalendarOutboxKind,
    pub scope: ChangeScope,
    pub calendar_remote: String,
    pub event_id: Option<i64>,
    pub event_remote: Option<String>,
    pub series_remote: Option<String>,
    pub label: String,
    pub starts_at: Option<i64>,
    pub start_date: Option<String>,
    /// The queued change; `None` when the payload does not parse (a change this build cannot
    /// send), which the sender fails as permanent.
    pub change: Option<CalendarChange>,
    pub state: CalendarOutboxState,
    pub not_before: i64,
    pub expires_at: i64,
    pub attempts: u32,
    /// When the row was first claimed. Set means an earlier send may have reached the
    /// provider, so the sender checks before it sends again. In a `Claimed` row it is the
    /// value from before that claim.
    pub inflight_at: Option<i64>,
    pub sent_at: Option<i64>,
    /// Re-reads of its calendar since the row was sent.
    pub rereads: u32,
    pub last_error: Option<String>,
    /// The token the row was queued with: undo and retry must name it.
    pub client_token: String,
    pub created_at: i64,
    /// The message whose invitation the row answers, as `NewCalendarWrite` has it.
    pub message_id: Option<i64>,
    pub ical_uid: Option<String>,
    pub create_key: Option<String>,
    /// A create a try of which ended without Rail learning the provider's answer, and that no
    /// lookup has found since: it may already be on the calendar.
    pub in_doubt: bool,
}

/// Every column of a row, in the order `read_row` reads them.
pub(super) const COLUMNS: &str = "id, account_id, kind, scope, calendar_remote, event_id, \
    event_remote, series_remote, label, starts_at, start_date, payload, state, not_before, \
    expires_at, attempts, inflight_at, sent_at, rereads, last_error, client_token, created_at, \
    message_id, ical_uid, create_key, landed IS NOT NULL";

/// A row as `COLUMNS` reads it. A kind, scope or state this build does not name is an error; a
/// payload that does not parse is a row without its change.
pub(super) fn read_row(r: &Row<'_>) -> rusqlite::Result<CalendarOutboxRow> {
    let text = |i: usize| -> rusqlite::Result<String> { r.get(i) };
    let payload = text(11)?;
    Ok(CalendarOutboxRow {
        id: r.get(0)?,
        account_id: r.get(1)?,
        kind: CalendarOutboxKind::parse(&text(2)?).ok_or_else(|| unknown(2, "kind"))?,
        scope: ChangeScope::parse(&text(3)?).ok_or_else(|| unknown(3, "scope"))?,
        calendar_remote: r.get(4)?,
        event_id: r.get(5)?,
        event_remote: r.get(6)?,
        series_remote: r.get(7)?,
        label: r.get(8)?,
        starts_at: r.get(9)?,
        start_date: r.get(10)?,
        change: serde_json::from_str(&payload).ok(),
        state: CalendarOutboxState::parse(&text(12)?).ok_or_else(|| unknown(12, "state"))?,
        not_before: r.get(13)?,
        expires_at: r.get(14)?,
        attempts: r.get(15)?,
        inflight_at: r.get(16)?,
        sent_at: r.get(17)?,
        rereads: r.get(18)?,
        last_error: r.get(19)?,
        client_token: r.get(20)?,
        created_at: r.get(21)?,
        message_id: r.get(22)?,
        ical_uid: r.get(23)?,
        create_key: r.get(24)?,
        in_doubt: r.get(25)?,
    })
}

impl fmt::Debug for NewCalendarWrite {
    /// Ids, remote ids and times; the label's length only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewCalendarWrite")
            .field("account_id", &self.account_id)
            .field("kind", &CalendarOutboxKind::of(&self.change))
            .field("scope", &self.scope)
            .field("event_id", &self.event_id)
            .field("event_remote", &self.event_remote)
            .field("series_remote", &self.series_remote)
            .field("create_key", &self.create_key)
            .field("label_len", &self.label.len())
            .field("not_before", &self.not_before)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarOutboxRow {
    /// Ids, states and times; the label's and the error's lengths only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarOutboxRow")
            .field("id", &self.id)
            .field("account_id", &self.account_id)
            .field("kind", &self.kind)
            .field("scope", &self.scope)
            .field("event_id", &self.event_id)
            .field("event_remote", &self.event_remote)
            .field("series_remote", &self.series_remote)
            .field("create_key", &self.create_key)
            .field("in_doubt", &self.in_doubt)
            .field("label_len", &self.label.len())
            .field("readable", &self.change.is_some())
            .field("state", &self.state)
            .field("not_before", &self.not_before)
            .field("expires_at", &self.expires_at)
            .field("attempts", &self.attempts)
            .field("inflight_at", &self.inflight_at)
            .field("sent_at", &self.sent_at)
            .field("rereads", &self.rereads)
            .field("last_error_len", &self.last_error.as_ref().map(String::len))
            .finish_non_exhaustive()
    }
}
