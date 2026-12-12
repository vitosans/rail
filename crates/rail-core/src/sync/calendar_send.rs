//! The calendar task's sends: the account's queued calendar changes, one at a time, and the
//! depth of its calendar outbox on the board. Every outbox write here is stamped by the task's
//! clock, so the store judges what is due and what expired as the task does.

use std::collections::BTreeSet;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use super::calendar::{CalendarTask, Plan, is_stopped, window_at};
use super::engine::{SyncError, stopped};
use super::manager::retry_delay;
use super::outbox::{MAX_IDLE, MIN_IDLE, words};
use super::status::StatusBoard;
use crate::calendar::change::{CalendarChange, InvitationReply};
use crate::calendar::model::Answer;
use crate::config::AccountKind;
use crate::ops::{CalendarQueueDepth, OpError};
use crate::provider::ProviderError;
use crate::provider::calendar::EventTarget;
use crate::provider::http::Dialect;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{
    CalendarOutboxKind, CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxWrite,
};
use crate::store::outbox::Failure;

/// The shortest wait before the next send: a row read as due that no claim took (an undo came
/// first) is not read again at once.
pub(crate) const MIN_SEND_WAIT: Duration = Duration::from_secs(1);
/// The wait after the outbox could not be read or written: mail's wait after a failed claim.
pub(crate) const SEND_ERROR_WAIT: Duration = MAX_IDLE;
/// Why a row whose change this build cannot read failed.
const UNREADABLE: &str = "Rail could not read this queued change";
/// Why a row that names no event failed.
pub(super) const NO_EVENT: &str = "This queued change names no event";

/// The outbox as one read saw it.
struct Queue {
    depth: CalendarQueueDepth,
    /// When the next pending row is due, Unix seconds.
    due: Option<i64>,
}

/// How a send step ended.
enum SendEnd {
    /// Nothing more to send now: the wait before the next send, when one is planned.
    Wait(Option<Duration>),
    /// The account needs a login.
    Paused(SyncError),
    /// Stop came while a row was sent.
    Stopped,
}

/// Why a row's change did not go out.
pub(super) enum Unsent {
    /// Rail cannot send it; Rail's words for why.
    Unsendable(&'static str),
    Refused(ProviderError),
    /// A refusal that leaves a new event in doubt: the try may have made it.
    InDoubt(ProviderError),
    /// The event changed elsewhere after the change was made; Rail's words for what changed.
    Conflicted(String),
}

/// How a row's change went out.
pub(super) enum Went {
    /// Through the provider's calendar, which a re-read shows.
    Calendar,
    /// By mail to the organizer, which no calendar shows.
    Mail,
}

/// What a send did: the event the provider found for a row that named none, even when the
/// send then failed, and how the change went.
pub(super) struct Called {
    pub(super) found: Option<String>,
    pub(super) result: Result<Went, Unsent>,
}

/// Put `depth` on the account's calendar status when it has one that shows another. Nothing
/// is published when nothing would change, since every update tells every subscriber.
pub(crate) fn publish_depth(board: &StatusBoard, address: &str, depth: CalendarQueueDepth) {
    let shown = board
        .get(address)
        .and_then(|status| status.calendar)
        .map(|calendar| calendar.writes);
    if shown.is_none_or(|writes| writes == depth) {
        return;
    }
    board.update(address, |status| {
        if let Some(calendar) = status.calendar.as_mut() {
            calendar.writes = depth;
        }
    });
}

impl CalendarTask {
    /// Before a pass: the outbox's depth on the board, rows left inflight queued again, and the
    /// rows due sent, unless the task is paused. When the next send is due, if one is planned.
    pub(super) async fn before_pass(
        &self,
        plan: &mut Plan,
        stop: &watch::Receiver<bool>,
    ) -> Option<Instant> {
        let error_wait = Some(Instant::now() + SEND_ERROR_WAIT);
        let Some(mut queue) = self.look().await else {
            return error_wait;
        };
        if plan.paused {
            return None;
        }
        if queue.depth.sending > 0 {
            match self.recover().await {
                Some(recovered) => queue = recovered,
                None => return error_wait,
            }
        }
        match self.send_due(queue.due, stop, &mut plan.touched).await {
            SendEnd::Wait(wait) => wait.map(|wait| Instant::now() + wait),
            SendEnd::Paused(error) => {
                self.pause(&error, plan);
                None
            }
            SendEnd::Stopped => None,
        }
    }

    /// Read the outbox's depth and next due time, and show the depth; `None` when the read
    /// failed.
    async fn look(&self) -> Option<Queue> {
        let id = self.parts.account_id;
        let read = self
            .read(move |store| {
                Ok(Queue {
                    depth: store.calendar_queue_depth(id)?,
                    due: store.calendar_next_due(id)?,
                })
            })
            .await;
        match read {
            Ok(queue) => {
                publish_depth(&self.parts.board, &self.parts.address, queue.depth);
                Some(queue)
            }
            Err(error) => {
                tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not read the calendar outbox");
                None
            }
        }
    }

    /// Every row of the account left inflight back to pending, then the outbox read again;
    /// `None` when either failed.
    async fn recover(&self) -> Option<Queue> {
        let recover = CalendarOutboxWrite::Recover {
            account_id: self.parts.account_id,
        };
        match self.outbox(recover).await {
            Ok(CalendarOutboxOutcome::Recovered(rows)) => {
                tracing::info!(account = %self.parts.name, rows = rows.len(), "calendar changes left sending are queued again");
            }
            other => {
                let error = other.err().unwrap_or_else(unexpected);
                tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not queue again the calendar changes left sending");
                return None;
            }
        }
        self.look().await
    }

    /// Send the rows due from `due` on, one at a time, until none is due, the account needs a
    /// login, stop comes, or the outbox fails.
    async fn send_due(
        &self,
        mut due: Option<i64>,
        stop: &watch::Receiver<bool>,
        touched: &mut BTreeSet<String>,
    ) -> SendEnd {
        loop {
            let Some(at) = due else {
                return SendEnd::Wait(None);
            };
            let now = (self.parts.clock)();
            if at > now {
                return SendEnd::Wait(Some(until(at, now)));
            }
            // A stop that came before the claim takes no row; one sent already lands.
            if is_stopped(stop) {
                return SendEnd::Stopped;
            }
            let row = match self.claim().await {
                Ok(row) => row,
                Err(end) => return end,
            };
            let refused = self.send_row(row, stop, touched).await;
            let queue = self.look().await;
            if let Some(error) = refused {
                return SendEnd::Paused(error);
            }
            if is_stopped(stop) {
                return SendEnd::Stopped;
            }
            let Some(queue) = queue else {
                return SendEnd::Wait(Some(SEND_ERROR_WAIT));
            };
            due = queue.due;
        }
    }

    /// Claim the next due row and show the new depth: the row, or how the step ends when no
    /// row was due or the claim failed.
    async fn claim(&self) -> Result<CalendarOutboxRow, SendEnd> {
        let claim = CalendarOutboxWrite::Claim {
            account_id: self.parts.account_id,
        };
        let claimed = match self.outbox(claim).await {
            Ok(CalendarOutboxOutcome::Claimed(row)) => row,
            other => {
                let error = other.err().unwrap_or_else(unexpected);
                tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not take the next calendar change to send");
                return Err(SendEnd::Wait(Some(SEND_ERROR_WAIT)));
            }
        };
        // A claim can fail rows that waited too long. A failed read leaves the board as it was.
        self.look().await;
        claimed.ok_or(SendEnd::Wait(Some(MIN_SEND_WAIT)))
    }

    /// Send `row` and settle it in the outbox; the error when the account needs a login.
    async fn send_row(
        &self,
        row: CalendarOutboxRow,
        stop: &watch::Receiver<bool>,
        touched: &mut BTreeSet<String>,
    ) -> Option<SyncError> {
        let called = self.call(&row).await;
        let outcome = match &called.result {
            Ok(Went::Calendar) => "sent",
            Ok(Went::Mail) => "mailed",
            Err(Unsent::Unsendable(_)) => "unsendable",
            Err(Unsent::Conflicted(_)) => "conflicted",
            Err(Unsent::Refused(error) | Unsent::InDoubt(error)) => error.code(),
        };
        tracing::info!(account = %self.parts.name, row = row.id, outcome, "a queued calendar change was tried");
        let reread = matches!(called.result, Ok(Went::Calendar));
        let (write, refused) = self.settlement(&row, called);
        if self.settle(write, stop).await && reread {
            touched.insert(row.calendar_remote);
        }
        refused
    }

    /// Send `row`'s change, as its kind is sent.
    async fn call(&self, row: &CalendarOutboxRow) -> Called {
        let Some(change) = &row.change else {
            return unsendable(UNREADABLE);
        };
        match change {
            CalendarChange::Respond {
                answer,
                comment,
                notify,
                invitation,
            } => {
                let answer = (*answer, comment.as_deref(), *notify);
                self.send_answer(row, answer, invitation.as_ref()).await
            }
            CalendarChange::Create { draft, zone, .. } => self.send_create(row, draft, zone).await,
            CalendarChange::Update {
                base_etag,
                changes,
                zone,
            } => (self.send_update(row, base_etag.as_deref(), changes, zone)).await,
            CalendarChange::Delete => self.send_delete(row).await,
        }
    }

    /// Send `row`'s `(answer, comment, notify)`. A row that may have reached the provider
    /// before (it was claimed or tried already) asks the provider to check first. An answer to
    /// the invitation in mail `invitation` that names no event goes to the provider's answer
    /// for one; any other answer to its event.
    async fn send_answer(
        &self,
        row: &CalendarOutboxRow,
        (answer, comment, notify): (Answer, Option<&str>, bool),
        invitation: Option<&InvitationReply>,
    ) -> Called {
        let check_first = row.inflight_at.is_some() || row.attempts > 0;
        let Some(target) = event_target(row) else {
            let Some(reply) = invitation else {
                return unsendable(NO_EVENT);
            };
            return self
                .answer_invitation(row, reply, answer, comment, notify, check_first)
                .await;
        };
        let calendar = &self.parts.calendar;
        let sent = calendar.respond(&target, answer, comment, notify, check_first);
        Called {
            found: None,
            result: sent.await.map(|()| Went::Calendar).map_err(Unsent::Refused),
        }
    }

    /// The outbox write that settles `row` after `result`, and the error when the account needs
    /// a login.
    fn settlement(
        &self,
        row: &CalendarOutboxRow,
        called: Called,
    ) -> (CalendarOutboxWrite, Option<SyncError>) {
        let (id, found) = (row.id, called.found);
        // The failure, or the refused login that releases the row; whether the try left a new
        // event in doubt.
        let (failure, doubt) = match called.result {
            Ok(_) => return (CalendarOutboxWrite::Sent { id, found }, None),
            Err(Unsent::Unsendable(why)) => (Ok(Failure::Permanent(why.to_string())), false),
            Err(Unsent::Conflicted(words)) => (Ok(Failure::Permanent(words)), false),
            Err(Unsent::Refused(error)) => (self.failure(row, &error).ok_or(error), false),
            Err(Unsent::InDoubt(error)) => (self.failure(row, &error).ok_or(error), true),
        };
        match failure {
            Ok(failure) => {
                let fail = CalendarOutboxWrite::Fail {
                    id,
                    failure,
                    found,
                    doubt,
                };
                (fail, None)
            }
            Err(login) => {
                let release = CalendarOutboxWrite::Release { id, found, doubt };
                (release, Some(login.into()))
            }
        }
    }

    /// How `error` fails `row`; `None` for a refused login, which releases it uncounted.
    pub(super) fn failure(
        &self,
        row: &CalendarOutboxRow,
        error: &ProviderError,
    ) -> Option<Failure> {
        let failure = match error {
            ProviderError::NeedsAuth { .. } => return None,
            // A changed copy: the next try checks the provider first, since it was tried.
            ProviderError::Transient { .. } | ProviderError::Conflict => Failure::Transient {
                error: words(error),
                retry_at: self.retry_at(row),
            },
            // A create names no event: what the provider could not find is its calendar.
            ProviderError::NotFound => Failure::Permanent(match row.kind {
                CalendarOutboxKind::Create => format!(
                    "{} could not find the calendar for this event.",
                    service(self.parts.kind)
                ),
                _ => format!("{} no longer has this event", service(self.parts.kind)),
            }),
            ProviderError::Permanent { .. }
            | ProviderError::CursorExpired
            | ProviderError::PageTokenRejected => Failure::Permanent(words(error)),
        };
        Some(failure)
    }

    /// When `row`, refused now, is tried again: mail's wait for the attempt it would be.
    fn retry_at(&self, row: &CalendarOutboxRow) -> i64 {
        let wait = retry_delay(row.attempts.saturating_add(1));
        let wait = i64::try_from(wait.as_secs()).unwrap_or(i64::MAX);
        (self.parts.clock)().saturating_add(wait)
    }

    /// Write `write` until it lands, waiting from `MIN_IDLE` doubling to `MAX_IDLE` between
    /// tries; the change is never sent again. False when it did not land: the writer is gone,
    /// or stop came between tries.
    async fn settle(&self, write: CalendarOutboxWrite, stop: &watch::Receiver<bool>) -> bool {
        let mut stop = stop.clone();
        let mut wait = MIN_IDLE;
        loop {
            let Err(error) = self.outbox(write.clone()).await else {
                return true;
            };
            tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not record how a calendar change went; trying again");
            if self.parts.writer.is_closed() {
                return false;
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = stopped(&mut stop) => return false,
            }
            wait = wait.saturating_mul(2).min(MAX_IDLE);
        }
    }

    /// `write` through the writer, stamped by the task's clock; the outbox's answer.
    async fn outbox(&self, write: CalendarOutboxWrite) -> Result<CalendarOutboxOutcome, SyncError> {
        let write = CalendarWrite::Outbox(write);
        match self
            .parts
            .writer
            .calendar_at(write, (self.parts.clock)())
            .await?
        {
            CalendarOutcome::Outbox(outcome) => Ok(*outcome),
            _ => Err(unexpected()),
        }
    }

    /// Read again the calendars in `touched`, in the store's order; the error when the account
    /// needs a login, which ends the read.
    pub(super) async fn reread(&self, touched: &BTreeSet<String>) -> Option<SyncError> {
        let id = self.parts.account_id;
        let calendars = match self.read(move |store| store.calendars(id)).await {
            Ok(calendars) => calendars,
            Err(error) => {
                tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not read the account's calendars to read the written ones again");
                return None;
            }
        };
        let Some(window) = window_at((self.parts.clock)()) else {
            tracing::warn!(account = %self.parts.name, "the clock is out of range for a calendar window");
            return None;
        };
        for calendar in calendars.iter().filter(|c| touched.contains(&c.remote_id)) {
            match self.refresh(&calendar.remote_id, calendar.id, window).await {
                // Gone since it was written: the next pass drops it.
                Ok(()) | Err(SyncError::Provider(ProviderError::NotFound)) => {}
                Err(error) if error.needs_auth() => return Some(error),
                Err(error) => {
                    tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not read a written calendar again");
                }
            }
        }
        None
    }
}

/// The calendar service of an account of `kind`, as Rail names it.
pub(super) fn service(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Gmail => Dialect::GoogleCalendar.name(),
        AccountKind::M365 => Dialect::GraphCalendar.name(),
    }
}

/// The event `row` acts on, for its scope; `None` for a row that names no event.
pub(super) fn event_target(row: &CalendarOutboxRow) -> Option<EventTarget> {
    Some(EventTarget {
        calendar_remote: row.calendar_remote.clone(),
        event_remote: row.event_remote.clone()?,
        series_remote: row.series_remote.clone(),
        scope: row.scope,
    })
}

/// A send Rail did not make, for `why`.
pub(super) fn unsendable(why: &'static str) -> Called {
    Called {
        found: None,
        result: Err(Unsent::Unsendable(why)),
    }
}

/// The wait from `now` until `at`, both Unix seconds, never under `MIN_SEND_WAIT`.
fn until(at: i64, now: i64) -> Duration {
    let seconds = u64::try_from(at.saturating_sub(now)).unwrap_or(0);
    Duration::from_secs(seconds).max(MIN_SEND_WAIT)
}

fn unexpected() -> SyncError {
    OpError::internal("the store answered a calendar outbox write unexpectedly").into()
}
