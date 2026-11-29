//! The existing watched connection forwards typed notices and repairs lagged state.

use std::time::Duration;

use rail_core::daemon::wire::Notification;
use rail_core::daemon::{Connector, DaemonClient};
use rail_core::ops::op::{SyncNow, SyncStatus};
use rail_core::ops::splits::{SplitChangedNotice, SplitStatusNotice, SplitTrainingNotice};
use rail_core::ops::{
    AccountSyncStatus, ActionFailed, OpError, SyncNowRequest, SyncStatusRequest, names,
};
use tokio::sync::broadcast::{self, error::RecvError};

use super::{closed, snooze};
use crate::tui::app::TaskSink;
use crate::tui::data::{DaemonEvent, MailEvent, send};

const CLOSED_POLL: Duration = Duration::from_secs(1);

/// Take the receiver before waking sync. Connected also asks the parent for a fresh split list.
pub(super) async fn subscribe(
    connector: &Connector,
    sink: &TaskSink,
) -> Result<(DaemonClient, broadcast::Receiver<Notification>), OpError> {
    let client = connector.client().await?;
    let notes = client.notifications();
    client
        .call::<SyncNow>(&SyncNowRequest {
            account: None,
            watch: true,
        })
        .await?;
    let statuses = client
        .call::<SyncStatus>(&SyncStatusRequest::default())
        .await?
        .accounts;
    send(sink, MailEvent::Daemon(DaemonEvent::Connected(statuses)));
    Ok((client, notes))
}

pub(super) async fn follow(
    client: &DaemonClient,
    notes: &mut broadcast::Receiver<Notification>,
    sink: &TaskSink,
) -> OpError {
    let mut poll = tokio::time::interval(CLOSED_POLL);
    loop {
        tokio::select! {
            note = notes.recv() => match note {
                Ok(note) => notification(note, sink),
                Err(RecvError::Lagged(_)) => {
                    // Connected repairs ordinary status and the authoritative split snapshot.
                    match client.call::<SyncStatus>(&SyncStatusRequest::default()).await {
                        Ok(all) => send(sink, MailEvent::Daemon(DaemonEvent::Connected(all.accounts))),
                        Err(error) => return error,
                    }
                }
                Err(RecvError::Closed) => return closed(),
            },
            _ = poll.tick() => {
                if client.is_closed() {
                    return closed();
                }
            }
        }
    }
}

fn notification(note: Notification, sink: &TaskSink) {
    match note.method.as_str() {
        names::SYNC_PROGRESS => progress(note, sink),
        names::ACTION_FAILED => action_failed(note, sink),
        names::SNOOZE_WOKE => snooze::woke(note, sink),
        names::SPLIT_CHANGED => split_changed(note, sink),
        names::SPLIT_STATUS => split_status(note, sink),
        names::SPLIT_TRAINING => match serde_json::from_value::<SplitTrainingNotice>(note.params) {
            Ok(notice) => send(
                sink,
                MailEvent::Daemon(DaemonEvent::SplitTraining(notice.active)),
            ),
            Err(_) => tracing::warn!("a split.training notification did not parse"),
        },
        _ => {}
    }
}

fn progress(note: Notification, sink: &TaskSink) {
    match serde_json::from_value::<AccountSyncStatus>(note.params) {
        Ok(status) => send(
            sink,
            MailEvent::Daemon(DaemonEvent::Progress(Box::new(status))),
        ),
        Err(_) => tracing::warn!("a sync.progress notification did not parse"),
    }
}

fn action_failed(note: Notification, sink: &TaskSink) {
    match serde_json::from_value::<ActionFailed>(note.params) {
        Ok(failure) => send(sink, MailEvent::ActionFailed(Box::new(failure))),
        Err(_) => tracing::warn!("an action.failed notification did not parse"),
    }
}

fn split_changed(note: Notification, sink: &TaskSink) {
    match serde_json::from_value::<SplitChangedNotice>(note.params) {
        Ok(notice) => send(sink, MailEvent::Daemon(DaemonEvent::SplitChanged(notice))),
        Err(_) => tracing::warn!("a split.changed notification did not parse"),
    }
}

fn split_status(note: Notification, sink: &TaskSink) {
    match serde_json::from_value::<SplitStatusNotice>(note.params) {
        Ok(notice) => send(sink, MailEvent::Daemon(DaemonEvent::SplitStatus(notice))),
        Err(_) => tracing::warn!("a split.status notification did not parse"),
    }
}
