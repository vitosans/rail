//! The calendar's writes as the operations show them: the mark a read puts on an event that
//! has a change in the calendar outbox, and the queue itself (`calendar.writes`,
//! `calendar.undo`, `calendar.retry`). Terminal-only: no MCP tool reaches them. A queued
//! change's note and whether the organizer is told never leave the daemon.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::actions::{OutboxId, RowToken};
use super::calendar::cut_line;
use super::untrusted::Untrusted;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::Answer;
use crate::store::calendar_outbox::{CalendarOutboxKind, CalendarOutboxRow, CalendarOutboxState};

/// The newest change queued for an event, whatever its state: a read draws the queued and
/// sent ones over the stored event, and a failed one only marks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WriteMark {
    /// The calendar outbox row.
    pub row: i64,
    pub kind: WriteKind,
    pub state: WriteState,
}

/// What a queued change does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteKind {
    /// An answer to an invitation.
    Respond,
    Create,
    Update,
    Delete,
}

/// Where a queued change is on its way to the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteState {
    /// Waiting to be sent: its undo grace, a backoff after a failure, or the account's turn.
    Queued,
    /// Being sent now.
    Sending,
    /// Sent; drawn until a re-read of its calendar shows it.
    Sent,
    /// Refused, or given up on; retrying sends it again.
    Failed,
}

impl From<CalendarOutboxKind> for WriteKind {
    fn from(kind: CalendarOutboxKind) -> Self {
        match kind {
            CalendarOutboxKind::Respond => Self::Respond,
            CalendarOutboxKind::Create => Self::Create,
            CalendarOutboxKind::Update => Self::Update,
            CalendarOutboxKind::Delete => Self::Delete,
        }
    }
}

impl From<CalendarOutboxState> for WriteState {
    fn from(state: CalendarOutboxState) -> Self {
        match state {
            CalendarOutboxState::Pending => Self::Queued,
            CalendarOutboxState::Inflight => Self::Sending,
            CalendarOutboxState::Sent => Self::Sent,
            CalendarOutboxState::Failed => Self::Failed,
        }
    }
}

/// What a queued change covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteScope {
    /// The one occurrence acted on.
    One,
    /// Every occurrence of its series.
    Series,
}

impl From<ChangeScope> for WriteScope {
    fn from(scope: ChangeScope) -> Self {
        match scope {
            ChangeScope::One => Self::One,
            ChangeScope::Series => Self::Series,
        }
    }
}

/// When the event a queued change acts on started, as the row was queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WriteStart {
    /// Unix seconds.
    Timed { starts_at: i64 },
    /// The first day, `YYYY-MM-DD`.
    AllDay { start_date: String },
}

/// One change in the calendar outbox, as `calendar.writes` lists it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueuedWrite {
    /// The row, with the token `calendar.undo` and `calendar.retry` must name.
    pub row: RowToken,
    /// The account's name, as `config.toml` has it.
    pub account: String,
    pub kind: WriteKind,
    pub state: WriteState,
    pub scope: WriteScope,
    /// The event's title when the change was queued, cut to `MAX_LINE_CHARS`.
    pub label: Untrusted<String>,
    pub starts: Option<WriteStart>,
    /// Sends that failed and may be tried again.
    pub attempts: u32,
    /// Unix seconds: not sent before then.
    pub not_before: i64,
    /// Unix seconds: still unsent then, the change fails.
    pub expires_at: i64,
    /// Why the last send failed, Rail's words with the provider's after a colon, cut to
    /// `MAX_LINE_CHARS`.
    pub last_error: Option<Untrusted<String>>,
    /// The answer an invitation reply sends; `None` for a change this build cannot read.
    pub answer: Option<Answer>,
}

impl QueuedWrite {
    /// `row` as the account named `account` lists it. Its note and whether the organizer is
    /// told stay in the daemon.
    #[must_use]
    pub fn from_row(row: CalendarOutboxRow, account: &str) -> Self {
        let starts = match (row.starts_at, row.start_date) {
            (Some(starts_at), _) => Some(WriteStart::Timed { starts_at }),
            (None, Some(start_date)) => Some(WriteStart::AllDay { start_date }),
            (None, None) => None,
        };
        Self {
            row: RowToken {
                row: row.id,
                client_token: row.client_token,
            },
            account: account.to_string(),
            kind: row.kind.into(),
            state: row.state.into(),
            scope: row.scope.into(),
            label: Untrusted::new(cut_line(row.label)),
            starts,
            attempts: row.attempts,
            not_before: row.not_before,
            expires_at: row.expires_at,
            last_error: row.last_error.map(|error| Untrusted::new(cut_line(error))),
            answer: row.change.as_ref().map(answer_of),
        }
    }
}

/// The answer a change sends, when it is a reply to an invitation.
fn answer_of(change: &CalendarChange) -> Answer {
    match change {
        CalendarChange::Respond { answer, .. } => *answer,
    }
}

impl fmt::Debug for QueuedWrite {
    /// The row id, states, times and lengths only: never the label, the error or the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueuedWrite")
            .field("row", &self.row.row)
            .field("account", &self.account)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("scope", &self.scope)
            .field("label_len", &self.label.get().len())
            .field("starts", &self.starts)
            .field("attempts", &self.attempts)
            .field("not_before", &self.not_before)
            .field("expires_at", &self.expires_at)
            .field(
                "last_error_len",
                &self.last_error.as_ref().map(|e| e.get().len()),
            )
            .field("answer", &self.answer)
            .finish_non_exhaustive()
    }
}

/// `calendar.writes`: the queued changes of the accounts with their calendar on, sent ones
/// too, by row id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarWritesRequest {
    /// An account's name or address; every account with its calendar on when absent.
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarWritesResponse {
    pub writes: Vec<QueuedWrite>,
    /// True when the reply left out the newest rows to stay within its size.
    pub truncated: bool,
}

/// `calendar.undo`: take back queued changes. A pending row (not sent yet) and a failed one
/// can be taken back; an inflight one (being sent now), a sent one and an unknown one are too
/// late.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarUndoRequest {
    /// 1 to `MAX_UNDO_ROWS` rows, each with the token it was queued with.
    pub rows: Vec<RowToken>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarUndoResponse {
    /// The pending and failed rows taken back.
    pub undone: Vec<OutboxId>,
    /// Being sent, sent, or unknown (a token that is not the row's included).
    pub too_late: Vec<OutboxId>,
}

/// `calendar.retry`: queue a failed change again, due now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarRetryRequest {
    /// The row, with the token it was queued with.
    pub row: RowToken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarRetryResponse {
    /// False when the row is not a failed one.
    pub retried: bool,
}
