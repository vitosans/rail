//! The calendar's writes as the operations show them: the mark a read puts on an event that
//! has a change in the calendar outbox, the answer to an invitation (`calendar.respond`), and
//! the queue itself (`calendar.writes`, `calendar.undo`, `calendar.retry`). Terminal-only: no
//! MCP tool reaches them. A queued change's note and whether the organizer is told never leave
//! the daemon.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::actions::{MAX_CLIENT_TOKEN_CHARS, OutboxId, RowToken, checked_token};
use super::calendar::{EventSummary, cut_line};
use super::error::OpError;
use super::untrusted::Untrusted;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, EventStatus, Response};
use crate::store::calendar_outbox::{
    CalendarOutboxKind, CalendarOutboxRow, CalendarOutboxState, row_editable,
};

/// The most characters a note to the organizer has: a note is a line, not a letter.
pub const MAX_NOTE_CHARS: usize = 500;
/// What ends the token of the second row an answer for a whole series may queue: the row for
/// the occurrence answered from, when its answer, as a read shows it, is not the one given (a
/// `needs reply` occurrence included). No client token may end in it.
pub const OCCURRENCE_TOKEN_SUFFIX: &str = "-one";
/// The most characters a `calendar.respond` client token has, so the second row's token, the
/// same with `OCCURRENCE_TOKEN_SUFFIX`, is still one Rail takes.
pub const MAX_RESPOND_TOKEN_CHARS: usize = MAX_CLIENT_TOKEN_CHARS - OCCURRENCE_TOKEN_SUFFIX.len();

/// The refusal of a note that is too long or not one line.
const BAD_NOTE: &str = "A note is one line of at most 500 characters.";
const ORGANIZER: &str = "You organize this event, so there is nothing to answer.";
const NOT_A_GUEST: &str = "You are not a guest of this event, so there is nothing to answer.";
const CANCELLED: &str = "This event was cancelled.";
const DOES_NOT_REPEAT: &str = "This event does not repeat.";

/// `note` as it is sent: trimmed, and `None` when nothing is left. Refused, with the words
/// both front ends show, past `MAX_NOTE_CHARS` characters or with a line break or another
/// control character in it (a tab, and the Unicode line and paragraph separators, included).
///
/// # Errors
/// The refusal's words.
pub fn checked_note(note: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(note) = note.map(str::trim).filter(|note| !note.is_empty()) else {
        return Ok(None);
    };
    if note.chars().count() > MAX_NOTE_CHARS || note.chars().any(breaks_a_line) {
        return Err(BAD_NOTE);
    }
    Ok(Some(note.to_string()))
}

/// Whether `c` has no place in a one-line note: a control character, or the line or
/// paragraph separator.
fn breaks_a_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// Why `event`, as a read shows it, cannot be answered (for `series`, for its whole series),
/// in the words both front ends show; `None` when it can. The organizer's own event, one the
/// account is not a guest of, a cancelled one, and a series answer to an event that does not
/// repeat are refused, in that order.
#[must_use]
pub fn respond_refusal(event: &EventSummary, series: bool) -> Option<&'static str> {
    match event.my_response {
        Response::Organizer => return Some(ORGANIZER),
        Response::None => return Some(NOT_A_GUEST),
        Response::NeedsAction | Response::Accepted | Response::Tentative | Response::Declined => {}
    }
    if event.status == EventStatus::Cancelled {
        return Some(CANCELLED);
    }
    if series && !event.recurring {
        return Some(DOES_NOT_REPEAT);
    }
    None
}

/// The newest change queued for an event, whatever its state: a read draws the queued and
/// sent ones over the stored event, and a failed one only marks it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WriteMark {
    /// The calendar outbox row, with the token `calendar.undo` must name.
    pub row: RowToken,
    pub kind: WriteKind,
    pub state: WriteState,
}

impl fmt::Debug for WriteMark {
    /// The row id, the kind and the state: never the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriteMark")
            .field("row", &self.row.row)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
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
    /// Whether `calendar.change` gives this change back for editing.
    #[serde(default)]
    pub editable: bool,
}

impl QueuedWrite {
    /// `row` as the account named `account` lists it. Its note and whether the organizer is
    /// told stay in the daemon.
    #[must_use]
    pub fn from_row(row: CalendarOutboxRow, account: &str) -> Self {
        let editable = row_editable(&row).is_ok();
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
            answer: row.change.as_ref().and_then(answer_of),
            editable,
        }
    }
}

/// The answer a change sends, when it is a reply to an invitation.
fn answer_of(change: &CalendarChange) -> Option<Answer> {
    match change {
        CalendarChange::Respond { answer, .. } => Some(*answer),
        CalendarChange::Create { .. } | CalendarChange::Update { .. } | CalendarChange::Delete => {
            None
        }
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
            .field("editable", &self.editable)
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
    /// The rows taken back that were new events an earlier try may have added.
    #[serde(default)]
    pub in_doubt: Vec<OutboxId>,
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

/// What `calendar.respond` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RespondTarget {
    /// A stored event, `EventSummary::id`: the occurrence alone, or with `series` every
    /// occurrence of its series.
    Event { id: i64, series: bool },
    /// The invitation in a message, by the store's message id. The invitation sets what it
    /// covers, so `series` is refused.
    Invitation {
        message: i64,
        #[serde(default)]
        series: bool,
    },
}

/// `calendar.respond`: answer an invitation. The answer is queued in the calendar outbox, and
/// the account's calendar task sends it to the provider.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarRespondRequest {
    pub target: RespondTarget,
    pub answer: Answer,
    /// A note to the organizer: one line of at most `MAX_NOTE_CHARS` characters, trimmed;
    /// an empty one is none.
    #[serde(default)]
    pub note: Option<String>,
    /// Wait `UNDO_GRACE` before sending, so the answer can be taken back.
    #[serde(default)]
    pub grace: bool,
    /// Made by the client, at most `MAX_RESPOND_TOKEN_CHARS`, and not ending in
    /// `OCCURRENCE_TOKEN_SUFFIX`, which the daemon keeps for a second row's token; a replay
    /// finds the rows it made.
    pub client_token: String,
}

impl CalendarRespondRequest {
    /// The note to send (`checked_note`), once the token is one Rail takes: `checked_token`'s
    /// rule, at most `MAX_RESPOND_TOKEN_CHARS`, and not ending in `OCCURRENCE_TOKEN_SUFFIX`.
    /// Neither the token nor the note is quoted.
    ///
    /// # Errors
    /// `InvalidInput` for a bad token or note.
    pub fn checked(&self) -> Result<Option<String>, OpError> {
        checked_token(&self.client_token)?;
        if self.client_token.len() > MAX_RESPOND_TOKEN_CHARS {
            return Err(OpError::invalid_input(format!(
                "A client token is at most {MAX_RESPOND_TOKEN_CHARS} characters."
            )));
        }
        if self.client_token.ends_with(OCCURRENCE_TOKEN_SUFFIX) {
            return Err(OpError::invalid_input(format!(
                "A client token may not end in {OCCURRENCE_TOKEN_SUFFIX}."
            )));
        }
        checked_note(self.note.as_deref()).map_err(OpError::invalid_input)
    }
}

impl fmt::Debug for CalendarRespondRequest {
    /// The target, the answer and the grace; the note's length only, and never the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarRespondRequest")
            .field("target", &self.target)
            .field("answer", &self.answer)
            .field("note_chars", &self.note.as_ref().map(|n| n.chars().count()))
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

/// What `calendar.respond` did. Each outcome is an object named by its `outcome` field, which
/// the schema states at its top as every operation's answer does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[schemars(extend("type" = "object"))]
pub enum RespondOutcome {
    /// Queued: `row` is the answer's row, with the token `calendar.undo` must name. For an
    /// answer to a whole series from an occurrence whose answer, as a read shows it, is not
    /// the one given (a `needs reply` occurrence included), `occurrence` is a second row, for
    /// that occurrence alone, sent after the first.
    Queued {
        row: RowToken,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurrence: Option<RowToken>,
    },
    /// The occurrence already has the answer and no note goes with it: nothing was queued.
    Already,
}
