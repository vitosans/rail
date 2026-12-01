//! The calendar's writes as the operations show them: the mark a read puts on an event that
//! has a change in the calendar outbox.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::store::calendar_outbox::{CalendarOutboxKind, CalendarOutboxState};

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
