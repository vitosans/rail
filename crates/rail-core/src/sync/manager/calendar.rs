//! An account's calendar task beside its engine and outbox worker: started when the account's
//! provider has a calendar (the calendar is on), on the engine's stop signal.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{Notify, watch};

use super::SyncManager;
use super::parts::{CalendarHandle, PlannedAccount};
use crate::auth::unix_now;
use crate::ops::CalendarSyncStatus;
use crate::provider::Provider;
use crate::sync::calendar::{CalendarParts, CalendarTask};
use crate::sync::writer::WriterHandle;

impl SyncManager {
    /// Start the account's calendar task, with a calendar status on the board, when its
    /// provider has a calendar; `None` otherwise. Called after the engine's status is on the
    /// board.
    pub(super) fn spawn_calendar(
        &self,
        planned: &PlannedAccount,
        (account_id, provider): (i64, &Arc<dyn Provider>),
        writer: WriterHandle,
        db: PathBuf,
        stopped: watch::Receiver<bool>,
    ) -> Option<CalendarHandle> {
        let calendar = provider.calendar()?;
        let address = planned.account.address.to_ascii_lowercase();
        self.board.update(&address, |s| {
            s.calendar = Some(CalendarSyncStatus::default());
        });
        let wake = Arc::new(Notify::new());
        let task = CalendarTask::new(CalendarParts {
            address,
            name: planned.account.name.clone(),
            account_id,
            calendar,
            writer,
            db,
            board: self.board.clone(),
            wake: wake.clone(),
            poll_interval: planned.settings.poll_interval,
            clock: Arc::new(unix_now),
        });
        Some(CalendarHandle {
            wake,
            task: tokio::spawn(task.run(stopped)),
        })
    }
}
