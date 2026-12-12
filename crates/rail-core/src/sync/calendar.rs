//! One account's calendar sync, beside its mail engine and outbox worker. Each turn sends the
//! account's queued calendar changes that are due, then passes when the poll is due or a wake
//! came: a pass reads the account's calendars and the events of a fixed window and stores them
//! through the writer. Between passes the calendars just written are read again. The task then
//! sleeps until the poll or the next send is due, it is woken, its outbox changed, or it is
//! stopped. `NeedsAuth` pauses it until it is woken. It reports in the account's `calendar`
//! status and never touches mail's.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use super::engine::{Clock, SyncError, sleep, stopped};
use super::status::StatusBoard;
use super::writer::WriterHandle;
use crate::calendar::model::{CalendarWindow, RemoteCalendar};
use crate::config::{AccountKind, DAY_SECS};
use crate::ops::{CalendarSyncStatus, OpError};
use crate::provider::ProviderError;
use crate::provider::calendar::CalendarProvider;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::{Store, StoreError};

/// Whole UTC days before today's that a pass reads.
pub const CALENDAR_PAST_DAYS: i64 = 31;
/// Whole UTC days after today's that a pass reads.
pub const CALENDAR_FUTURE_DAYS: i64 = 183;
/// The shortest wait between timed passes, whatever mail's poll interval. A wake (`sync.now`, a
/// login) starts a pass at once, as it does mail's.
pub const CALENDAR_POLL_FLOOR: Duration = Duration::from_secs(5 * 60);

/// Why a pass that got an empty calendar list failed.
const EMPTY_LIST: &str = "the provider listed no calendars; the stored ones are kept";

/// The wait between passes for mail's `poll_interval`.
#[must_use]
pub fn calendar_poll(poll_interval: Duration) -> Duration {
    poll_interval.max(CALENDAR_POLL_FLOOR)
}

/// The window a pass at `now` (Unix seconds) reads: from the start of the UTC day
/// `CALENDAR_PAST_DAYS` before today's to the end of the day `CALENDAR_FUTURE_DAYS` after it.
/// `None` for a clock outside the range of a timestamp.
#[must_use]
pub fn window_at(now: i64) -> Option<CalendarWindow> {
    let today = now.div_euclid(DAY_SECS);
    let from = today
        .checked_sub(CALENDAR_PAST_DAYS)?
        .checked_mul(DAY_SECS)?;
    let to = today
        .checked_add(CALENDAR_FUTURE_DAYS + 1)?
        .checked_mul(DAY_SECS)?;
    Some(CalendarWindow {
        from: Timestamp::from_second(from).ok()?,
        to: Timestamp::from_second(to).ok()?,
    })
}

/// What a calendar task is made from; cloned to start the task again after it ended on its own.
#[derive(Clone)]
pub struct CalendarParts {
    /// The account's lowercase address: its key on the board.
    pub address: String,
    /// The account's name, for the log.
    pub name: String,
    pub account_id: i64,
    pub calendar: Arc<dyn CalendarProvider>,
    pub writer: WriterHandle,
    /// The store: each read opens a `Store::open_reader` connection of its own.
    pub db: PathBuf,
    pub board: StatusBoard,
    /// A login or `sync.now`: the task sends what is due, then passes.
    pub wake: Arc<Notify>,
    /// The calendar outbox changed: the task reads it again and plans its sends, and passes
    /// only when its poll is due.
    pub queue: Arc<Notify>,
    /// The account's provider, which a refusal names.
    pub kind: AccountKind,
    /// Mail's poll interval; the task waits `calendar_poll` of it.
    pub poll_interval: Duration,
    pub clock: Clock,
}

pub struct CalendarTask {
    pub(super) parts: CalendarParts,
}

/// What the task's loop carries from one turn to the next.
pub(super) struct Plan {
    /// Until a wake: the account needs a login.
    pub(super) paused: bool,
    /// A wake asked for a pass.
    wanted: bool,
    /// When the next timed pass is due, by tokio's clock.
    poll_at: Instant,
    /// The calendars a change was sent to since the last pass, by remote id.
    pub(super) touched: BTreeSet<String>,
}

impl Plan {
    fn new() -> Self {
        Self {
            paused: false,
            wanted: false,
            poll_at: Instant::now(),
            touched: BTreeSet::new(),
        }
    }

    fn pass_due(&self) -> bool {
        !self.paused && (self.wanted || Instant::now() >= self.poll_at)
    }

    /// A pass ended: it read every calendar, and the next is a poll away.
    fn passed(&mut self, paused: bool, poll: Duration) {
        self.paused = paused;
        self.wanted = false;
        self.touched.clear();
        self.poll_at = Instant::now() + poll;
    }

    /// A login or `sync.now`: send what is due, then pass.
    fn woken(&mut self) {
        self.paused = false;
        self.wanted = true;
    }

    /// The sleep until the next pass or `send_at`, whichever is first; none while paused.
    fn wait(&self, send_at: Option<Instant>) -> Option<Duration> {
        if self.paused {
            return None;
        }
        let until = send_at.map_or(self.poll_at, |at| at.min(self.poll_at));
        Some(until.saturating_duration_since(Instant::now()))
    }
}

/// Whether `stop` is set or its sender is gone, without waiting.
pub(super) fn is_stopped(stop: &watch::Receiver<bool>) -> bool {
    *stop.borrow() || stop.has_changed().is_err()
}

impl CalendarTask {
    #[must_use]
    pub fn new(parts: CalendarParts) -> Self {
        Self { parts }
    }

    /// Send what is due and pass, until `stop` turns true or its sender goes. Between passes the
    /// calendars just written are read again.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        self.restore().await;
        let poll = calendar_poll(self.parts.poll_interval);
        let mut plan = Plan::new();
        loop {
            let send_at = self.before_pass(&mut plan, &stop).await;
            if is_stopped(&stop) {
                break;
            }
            if plan.pass_due() {
                let outcome = tokio::select! {
                    outcome = self.pass() => outcome,
                    () = stopped(&mut stop) => break,
                };
                let paused = self.record(outcome).await;
                plan.passed(paused, poll);
            } else if !plan.paused && !plan.touched.is_empty() {
                let refused = tokio::select! {
                    refused = self.reread(&plan.touched) => refused,
                    () = stopped(&mut stop) => break,
                };
                match refused {
                    Some(error) => self.pause(&error, &mut plan),
                    None => plan.touched.clear(),
                }
            }
            tokio::select! {
                () = sleep(plan.wait(send_at)) => {}
                () = self.parts.wake.notified() => plan.woken(),
                () = self.parts.queue.notified() => {}
                () = stopped(&mut stop) => break,
            }
        }
        self.status(|c| c.pass_running = false);
    }

    /// Start from what the store remembers (the daemon restarted, or the account's sync did):
    /// the counts, and the newest `synced_at` of the account's calendars as the last success.
    async fn restore(&self) {
        let id = self.parts.account_id;
        let remembered = self
            .read(move |store| {
                let synced = store
                    .calendars(id)?
                    .iter()
                    .filter_map(|c| c.synced_at)
                    .max();
                Ok((store.calendar_counts(id)?, synced))
            })
            .await;
        match remembered {
            Ok(((calendars, events), synced)) => self.status(|c| {
                (c.calendars, c.events) = (calendars, events);
                c.last_success_at = synced;
            }),
            Err(error) => {
                tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not read the account's stored calendars; the status starts empty");
            }
        }
    }

    /// One pass: the calendar list, then each listed calendar's events, one request at a time.
    pub(crate) async fn pass(&self) -> Result<(), SyncError> {
        self.status(|c| {
            c.pass_running = true;
            c.next_attempt_at = None;
        });
        let window = window_at((self.parts.clock)())
            .ok_or_else(|| OpError::internal("the clock is out of range for a calendar window"))?;
        let listed = self.parts.calendar.calendars().await?;
        if listed.is_empty() {
            // Storing it would delete every calendar the account has.
            return Err(ProviderError::permanent(EMPTY_LIST).into());
        }
        let remotes: Vec<String> = listed.iter().map(|c| c.remote_id.clone()).collect();
        let ids = self.write_list(listed).await?;
        // A calendar whose read fails keeps its stored events; the others are still replaced.
        let mut first = None;
        for (remote, calendar_id) in remotes.iter().zip(ids) {
            match self.refresh(remote, calendar_id, window).await {
                // Gone since the list: the next list drops it.
                Ok(()) | Err(SyncError::Provider(ProviderError::NotFound)) => {}
                Err(
                    error @ (SyncError::Store(_)
                    | SyncError::Provider(ProviderError::NeedsAuth { .. })),
                ) => return Err(error),
                Err(SyncError::Provider(error)) => {
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), |error| Err(error.into()))
    }

    /// Read the events of `remote` in `window` and store them as the calendar `calendar_id`'s.
    pub(super) async fn refresh(
        &self,
        remote: &str,
        calendar_id: i64,
        window: CalendarWindow,
    ) -> Result<(), SyncError> {
        let events = self.parts.calendar.events(remote, window).await?;
        let write = CalendarWrite::Events {
            calendar_id,
            window,
            events,
        };
        self.parts.writer.calendar(write).await?;
        Ok(())
    }

    /// Store the account's calendar list; the stored ids, in the order of `calendars`.
    async fn write_list(&self, calendars: Vec<RemoteCalendar>) -> Result<Vec<i64>, SyncError> {
        let listed = calendars.len();
        let write = CalendarWrite::Calendars {
            account_id: self.parts.account_id,
            calendars,
        };
        match self.parts.writer.calendar(write).await? {
            CalendarOutcome::Calendars(ids) if ids.len() == listed => Ok(ids),
            _ => Err(OpError::internal("the calendar list write answered something else").into()),
        }
    }

    /// Record how a pass ended in the status. True when the task must pause until it is woken
    /// (the account needs a login).
    pub(crate) async fn record(&self, outcome: Result<(), SyncError>) -> bool {
        let now = (self.parts.clock)();
        let id = self.parts.account_id;
        let counts = match self.read(move |store| store.calendar_counts(id)).await {
            Ok(counts) => Some(counts),
            Err(error) => {
                tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "could not read the account's calendar counts; the status keeps the last ones");
                None
            }
        };
        if let Err(error) = &outcome {
            tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "a calendar pass failed");
        }
        let paused = outcome.as_ref().err().is_some_and(SyncError::needs_auth);
        let poll = calendar_poll(self.parts.poll_interval);
        let next = now.saturating_add(i64::try_from(poll.as_secs()).unwrap_or(i64::MAX));
        self.status(|c| {
            c.pass_running = false;
            c.passes_completed += 1;
            c.needs_auth = paused;
            c.next_attempt_at = (!paused).then_some(next);
            if let Some((calendars, events)) = counts {
                (c.calendars, c.events) = (calendars, events);
            }
            match &outcome {
                Ok(()) => {
                    c.last_success_at = Some(now);
                    c.last_error = None;
                }
                Err(error) => c.last_error = Some(error.info(now)),
            }
        });
        paused
    }

    /// Pause until a wake outside a pass, which a send or a read again refused for a login. The
    /// counts and the passes stay as they were, and mail's status is mail's.
    pub(super) fn pause(&self, error: &SyncError, plan: &mut Plan) {
        tracing::warn!(account = %self.parts.name, code = %error.code(), error = %error.message(), "the calendar task waits for a new login");
        plan.paused = true;
        let now = (self.parts.clock)();
        self.status(|c| {
            c.needs_auth = true;
            c.next_attempt_at = None;
            c.last_error = Some(error.info(now));
        });
    }

    /// Change the account's calendar status (and publish it); nothing once it has none.
    pub(super) fn status(&self, change: impl FnOnce(&mut CalendarSyncStatus)) {
        self.parts.board.update(&self.parts.address, |s| {
            if let Some(calendar) = s.calendar.as_mut() {
                change(calendar);
            }
        });
    }

    /// Run `read` on a reader connection of its own, on the blocking pool.
    pub(super) async fn read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, SyncError> {
        let db = self.parts.db.clone();
        let joined = tokio::task::spawn_blocking(move || read(&Store::open_reader(&db)?)).await;
        match joined {
            Ok(result) => Ok(result?),
            Err(_) => Err(OpError::internal("a store read failed to run").into()),
        }
    }
}
