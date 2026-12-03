//! `calendar.respond`: answer an invitation on a stored event. The answer is judged on the
//! event as a read shows it, leaving out the rows an earlier try of the same request queued,
//! so a second try answers what the first did. It is queued in the calendar outbox for the
//! account's calendar task to send. No MCP tool reaches it.

use super::calendar_read::{open, readable};
use super::calendar_write::{outbox, unexpected};
use crate::accounts::find_account;
use crate::auth::unix_now;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, EventTime, Response};
use crate::config::{AccountConfig, AccountKind, Config};
use crate::daemon::registry::Call;
use crate::ops::{
    CalendarRespondRequest, EventSummary, OCCURRENCE_TOKEN_SUFFIX, OpError, RespondOutcome,
    RespondTarget, RowToken, UNDO_GRACE, respond_refusal,
};
use crate::paths::Paths;
use crate::store::Store;
use crate::store::calendar::EventRow;
use crate::store::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite};

/// The refusal of an event on another person's calendar the account can see.
const SHARED_CALENDAR: &str =
    "This event is on a calendar shared with you, so Rail does not answer it for its owner.";
/// What ends the address Google gives a calendar that is no person's: a group's, a
/// resource's, a holiday list's.
const GOOGLE_CALENDAR_DOMAIN: &str = ".calendar.google.com";

pub(super) async fn respond(
    call: Call,
    request: CalendarRespondRequest,
) -> Result<RespondOutcome, OpError> {
    let note = request.checked()?;
    // The writer opens (and migrates) the store before the reader does.
    call.ctx.sync.writer(&call.ctx).await?;
    let paths = call.ctx.paths.clone();
    let now = unix_now();
    let planned = call
        .ctx
        .blocking(move || plan(&paths, &request, note, now))
        .await?;
    let Some(rows) = planned else {
        return Ok(RespondOutcome::Already);
    };
    let row = enqueue(&call, rows.answer).await?;
    let occurrence = match rows.occurrence {
        Some(new) => Some(enqueue(&call, new).await),
        None => None,
    };
    call.ctx.sync.calendar_changed(&call.ctx).await;
    Ok(RespondOutcome::Queued {
        row,
        occurrence: occurrence.transpose()?,
    })
}

/// What a request queues: the answer's row, then, for an answer to a whole series from an
/// occurrence whose answer, as a read shows it, is not the one given (a `needs reply`
/// occurrence included), a row for that occurrence alone.
struct Rows {
    answer: NewCalendarWrite,
    occurrence: Option<NewCalendarWrite>,
}

/// The rows the request queues, after its checks in their order: the event readable, the
/// refusals, another person's calendar; `None` when the occurrence already has the answer and
/// no note goes with it.
fn plan(
    paths: &Paths,
    request: &CalendarRespondRequest,
    note: Option<String>,
    now: i64,
) -> Result<Option<Rows>, OpError> {
    let RespondTarget::Event { id, series } = request.target;
    let missing = || OpError::not_found(format!("no calendar event #{id}"));
    let (config, store) = open(paths)?;
    let shown = store.event_shown(id)?.ok_or_else(missing)?.detail.event;
    let owner = owner(&config, &store, &shown)?.ok_or_else(missing)?;
    let own = own_rows(&store, &owner, request)?;
    let event = without(&store, shown, &own)?;
    if let Some(words) = respond_refusal(&EventSummary::from(event.clone()), series) {
        return Err(OpError::invalid_input(words));
    }
    if shared_with_account(&owner) {
        return Err(OpError::invalid_input(SHARED_CALENDAR));
    }
    let holds_answer = event.my_response == Response::from(request.answer);
    // A retry answers with its first try's rows, even once a re-read shows their answer.
    let is_retry = !own.ids.is_empty();
    if !series && note.is_none() && holds_answer && !is_retry {
        return Ok(None);
    }
    let grace = i64::try_from(UNDO_GRACE.as_secs()).unwrap_or(10);
    let answering = Answering {
        owner: &owner,
        event: &event,
        answer: request.answer,
        note,
        not_before: if request.grace { now + grace } else { now },
    };
    let token = &request.client_token;
    let (scope, occurrence) = match (series, holds_answer && !own.has_occurrence) {
        (false, _) => (ChangeScope::One, None),
        (true, true) => (ChangeScope::Series, None),
        (true, false) => {
            let occurrence = answering.row(ChangeScope::One, occurrence_token(token));
            (ChangeScope::Series, Some(occurrence))
        }
    };
    let answer = answering.row(scope, token.clone());
    Ok(Some(Rows { answer, occurrence }))
}

/// The token of the occurrence's own row after a series answer queued under `token`.
fn occurrence_token(token: &str) -> String {
    format!("{token}{OCCURRENCE_TOKEN_SUFFIX}")
}

/// The rows an earlier try of the same request queued, found by their tokens.
struct OwnRows {
    ids: Vec<i64>,
    /// Whether one of them is the occurrence's own row after a series answer.
    has_occurrence: bool,
}

fn own_rows(
    store: &Store,
    owner: &Owner<'_>,
    request: &CalendarRespondRequest,
) -> Result<OwnRows, OpError> {
    let answer = &request.client_token;
    let occurrence = occurrence_token(answer);
    let rows = store.calendar_writes(&[owner.account_id])?;
    let ids = (rows.iter())
        .filter(|row| row.client_token == *answer || row.client_token == occurrence)
        .map(|row| row.id)
        .collect();
    let has_occurrence = rows.iter().any(|row| row.client_token == occurrence);
    Ok(OwnRows {
        ids,
        has_occurrence,
    })
}

/// `shown` as it reads without `own`: a second try is judged as the first was.
fn without(store: &Store, shown: EventRow, own: &OwnRows) -> Result<EventRow, OpError> {
    if own.ids.is_empty() {
        return Ok(shown);
    }
    let again = store.event_shown_without(shown.id, &own.ids)?;
    Ok(again.map_or(shown, |again| again.detail.event))
}

/// The account and calendar an event belongs to.
struct Owner<'a> {
    account: &'a AccountConfig,
    account_id: i64,
    calendar_remote: String,
    /// Whether the calendar is the account's primary one.
    is_primary: bool,
}

/// Who `event` belongs to, when a read may see it: an account `config.toml` lists with its
/// calendar on, as `calendar.event` reads.
fn owner<'a>(
    config: &'a Config,
    store: &Store,
    event: &EventRow,
) -> Result<Option<Owner<'a>>, OpError> {
    let calendars = readable(config, store, None)?;
    let Some(seen) = calendars.iter().find(|c| c.id == event.calendar_id) else {
        return Ok(None);
    };
    let account = find_account(config, &seen.account)?;
    let Some(account_id) = store.account_id(&account.address.to_ascii_lowercase())? else {
        return Ok(None);
    };
    let calendar = (store.calendars(account_id)?.into_iter()).find(|c| c.id == event.calendar_id);
    Ok(calendar.map(|calendar| Owner {
        account,
        account_id,
        calendar_remote: calendar.remote_id,
        is_primary: calendar.is_primary,
    }))
}

/// Whether the owner's calendar is another person's Google calendar the account can see:
/// Google names a person's calendar by that person's address, and there its `self` guest is
/// the owner, not the account. The account's primary calendar is its own, whichever address
/// names it. Microsoft 365 calendars are not named so.
fn shared_with_account(owner: &Owner<'_>) -> bool {
    let (account, calendar_remote) = (owner.account, owner.calendar_remote.as_str());
    account.kind == AccountKind::Gmail
        && !owner.is_primary
        && calendar_remote.contains('@')
        && !(calendar_remote.to_ascii_lowercase()).ends_with(GOOGLE_CALENDAR_DOMAIN)
        && !calendar_remote.eq_ignore_ascii_case(&account.address)
}

/// One answer as its rows carry it.
struct Answering<'a> {
    owner: &'a Owner<'a>,
    event: &'a EventRow,
    answer: Answer,
    note: Option<String>,
    not_before: i64,
}

impl Answering<'_> {
    /// The row for `scope` under `client_token`. Every row names the event's series, when it
    /// has one, so the outbox sends one series' rows in order.
    fn row(&self, scope: ChangeScope, client_token: String) -> NewCalendarWrite {
        let (starts_at, start_date) = match &self.event.time {
            EventTime::Timed { start, .. } => (Some(start.as_second()), None),
            EventTime::AllDay { start, .. } => (None, Some(start.to_string())),
        };
        NewCalendarWrite {
            account_id: self.owner.account_id,
            change: CalendarChange::Respond {
                answer: self.answer,
                comment: self.note.clone(),
                notify: true,
            },
            scope,
            calendar_remote: self.owner.calendar_remote.clone(),
            event_id: Some(self.event.id),
            event_remote: Some(self.event.remote_id.clone()),
            series_remote: self.event.series_remote.clone(),
            label: self.event.summary.clone(),
            starts_at,
            start_date,
            not_before: self.not_before,
            client_token,
        }
    }
}

/// Queue `new`; the row, or the one already queued under its token.
async fn enqueue(call: &Call, new: NewCalendarWrite) -> Result<RowToken, OpError> {
    let client_token = new.client_token.clone();
    let CalendarOutboxOutcome::Enqueued { row } =
        outbox(call, CalendarOutboxWrite::Enqueue(new)).await?
    else {
        return Err(unexpected());
    };
    Ok(RowToken { row, client_token })
}
