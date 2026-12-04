//! An account's calendar task beside its engine and outbox worker: started when the account's
//! provider has a calendar (the calendar is on), on the engine's stop signal. One that ends on
//! its own (a panic) is started again alone, after its own backoff; mail's engine runs on.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use super::SyncManager;
use super::parts::{
    CalendarHandle, Engines, PlannedAccount, calendar_stopped, restarts_after, retry_delay,
};
use crate::auth::unix_now;
use crate::daemon::DaemonContext;
use crate::ops::{CalendarQueueDepth, CalendarSyncStatus};
use crate::provider::Provider;
use crate::store::Store;
use crate::sync::calendar::CalendarParts;
use crate::sync::calendar_send::publish_depth;
use crate::sync::writer::WriterHandle;

impl SyncManager {
    /// Start the account's calendar task, with a calendar status on the board, when its
    /// provider has a calendar; `None` otherwise. Called after the engine's status is on the
    /// board. The status starts with `depth`, the outbox as stored, so the first push after
    /// a start or a restart counts the changes refused before it rather than none.
    pub(super) fn spawn_calendar(
        &self,
        planned: &PlannedAccount,
        (account_id, provider, depth): (i64, &Arc<dyn Provider>, CalendarQueueDepth),
        writer: WriterHandle,
        db: PathBuf,
        stopped: watch::Receiver<bool>,
    ) -> Option<CalendarHandle> {
        let calendar = provider.calendar()?;
        let address = planned.account.address.to_ascii_lowercase();
        self.board.update(&address, |s| {
            s.calendar = Some(CalendarSyncStatus {
                writes: depth,
                ..CalendarSyncStatus::default()
            });
        });
        let parts = CalendarParts {
            address,
            name: planned.account.name.clone(),
            account_id,
            calendar,
            writer,
            db,
            board: self.board.clone(),
            wake: Arc::new(Notify::new()),
            queue: Arc::new(Notify::new()),
            kind: planned.account.kind,
            poll_interval: planned.settings.poll_interval,
            clock: Arc::new(unix_now),
        };
        Some(CalendarHandle::start(parts, stopped))
    }

    /// After a calendar outbox write: put each calendar task's depth on the board when it
    /// differs, then tell every task its outbox changed.
    pub async fn calendar_changed(&self, ctx: &DaemonContext) {
        let running: Vec<(String, i64, Arc<Notify>)> = {
            let engines = self.engines.lock().await;
            engines
                .running
                .iter()
                .filter_map(|(a, r)| Some((a.clone(), r.account_id, r.calendar_queue()?)))
                .collect()
        };
        if running.is_empty() {
            return;
        }
        let (db, board) = (ctx.paths.db_file(), self.board.clone());
        let accounts: Vec<(String, i64)> =
            running.iter().map(|(a, id, _)| (a.clone(), *id)).collect();
        let published = ctx
            .blocking(move || {
                let store = Store::open_reader(&db)?;
                for (address, id) in &accounts {
                    publish_depth(&board, address, store.calendar_queue_depth(*id)?);
                }
                Ok(())
            })
            .await;
        if let Err(error) = published {
            tracing::warn!(error = %error.message, "could not publish the calendar outbox depth");
        }
        // Each task publishes the depth it reads too, in no order with this: a stale depth from
        // either may land last. Every task is told, even when nothing differed, so it reads
        // again after this write and puts the store's depth back.
        for (_, _, queue) in running {
            queue.notify_one();
        }
    }

    /// Notice calendar tasks that ended on their own (a panic) and start each again alone once
    /// `retry_delay` of its restarts has passed. Only the calendar's status says so; mail's
    /// engine and status are not touched. A task of an engine told to stop is left alone.
    pub(super) fn check_calendars(&self, engines: &mut Engines) {
        let now = Instant::now();
        for (address, running) in &mut engines.running {
            let Some(calendar) = running.calendar.as_mut() else {
                continue;
            };
            if !calendar.task.is_finished() || calendar.stopping() {
                continue;
            }
            match calendar.retry_at {
                Some(at) if at <= now => calendar.restart(),
                Some(_) => {}
                None => {
                    let ran_for = Some(calendar.ran_for());
                    calendar.restarts =
                        restarts_after(calendar.restarts, ran_for).saturating_add(1);
                    let wait = retry_delay(calendar.restarts);
                    calendar.retry_at = Some(now + wait);
                    tracing::error!(account = %running.name, wait_secs = wait.as_secs(), "the calendar task ended on its own; it starts again after its backoff");
                    let next = unix_now().saturating_add(whole_seconds(wait));
                    self.board.update(address, |s| calendar_stopped(s, next));
                }
            }
        }
    }
}

/// `wait` in whole seconds, as the status's unix times count.
fn whole_seconds(wait: Duration) -> i64 {
    i64::try_from(wait.as_secs()).unwrap_or(i64::MAX)
}
