//! Split effects on the existing connector; setup pins one live client per instance.

use std::fmt;

use rail_core::daemon::DaemonClient;
use rail_core::ops::OpError;
use rail_core::ops::splits::SplitListResponse;
use rail_core::splits::ThreadRef;
use rail_core::splits::setup::{SetupEffect, SetupEvent};
use rail_core::store::split_creation::SplitCreationContext;
use rail_core::store::{Store, StoreError, splits};

use super::daemon_link::Link;
use super::splits_link::{SplitCommand, SplitEffect, SplitReply};
use super::{DaemonLink, MailEvent, ReadError, StoreReader, job, send};
use crate::tui::app::Effect;
use crate::tui::screens::jev_setup_effects::execute_setup_effect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureRead {
    Current,
    PublicationChanged,
    Ineligible,
}

pub(crate) enum SplitEvent {
    CreationContext {
        instance: u64,
        result: Result<Option<SplitCreationContext>, ReadError>,
    },
    Captured {
        invocation: u64,
        result: Result<CaptureRead, ReadError>,
    },
    Command {
        seq: u64,
        result: Result<SplitReply, OpError>,
    },
    Connected {
        instance: u64,
        epoch: u64,
        result: Result<DaemonClient, OpError>,
    },
    Setup {
        instance: u64,
        epoch: u64,
        event: SetupEvent,
    },
}

impl fmt::Debug for SplitEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CreationContext { .. } => "SplitCreationContext(..)",
            Self::Captured { .. } => "SplitCaptured(..)",
            Self::Command { .. } => "SplitCommand(..)",
            Self::Connected { .. } => "SplitConnected(..)",
            Self::Setup { .. } => "SplitSetup(..)",
        })
    }
}

fn event(sink: &crate::tui::app::TaskSink, event: SplitEvent) {
    send(sink, MailEvent::Split(Box::new(event)));
}

impl StoreReader {
    pub(crate) fn split_creation_context(
        &self,
        instance: u64,
        thread_id: i64,
        message_id: Option<i64>,
    ) -> Effect {
        let reader = self.clone();
        job(move |sink| async move {
            let result = reader
                .read(move |store| store.split_creation_context(thread_id, message_id))
                .await;
            event(&sink, SplitEvent::CreationContext { instance, result });
        })
    }

    /// Validate identities captured by the UI; never replace them with a numeric-ID lookup.
    pub(crate) fn capture_split_targets(
        &self,
        invocation: u64,
        snapshot: SplitListResponse,
        targets: Vec<ThreadRef>,
        allow_newer_view: bool,
    ) -> Effect {
        let reader = self.clone();
        job(move |sink| async move {
            let result = reader
                .read(move |store| {
                    capture_targets(store, &snapshot, &targets, allow_newer_view, || {})
                })
                .await;
            event(&sink, SplitEvent::Captured { invocation, result });
        })
    }
}

/// The hook runs after the header read so a test can commit an independent WAL writer
/// before identity reads. Production passes an empty closure; all reads share one snapshot.
pub(super) fn capture_targets(
    store: &Store,
    expected: &SplitListResponse,
    targets: &[ThreadRef],
    allow_newer_view: bool,
    after_header: impl FnOnce(),
) -> Result<CaptureRead, StoreError> {
    if !valid_capture_selection(targets) {
        return Ok(CaptureRead::Ineligible);
    }
    let conn = store.conn();
    let transaction = conn
        .is_autocommit()
        .then(|| conn.unchecked_transaction())
        .transpose()?;
    let runtime = match splits::runtime(conn) {
        Ok(runtime) => runtime,
        Err(splits::SplitStoreError::NotReady) => return Ok(CaptureRead::PublicationChanged),
        Err(error) => return Err(error.into()),
    };
    if !runtime.enabled
        || !runtime.ready
        || runtime.revision != expected.revision
        || runtime.rules_revision != expected.rules_revision
        || (runtime.view_revision != expected.view_revision
            && !(allow_newer_view && runtime.view_revision.0 > expected.view_revision.0))
    {
        return Ok(CaptureRead::PublicationChanged);
    }
    after_header();
    for target in targets {
        if splits::thread_ref(conn, target.thread_id)?.as_ref() != Some(target)
            || !splits::view::eligible_thread(conn, target.thread_id)?
        {
            return Ok(CaptureRead::Ineligible);
        }
    }
    if let Some(transaction) = transaction {
        transaction.commit()?;
    }
    Ok(CaptureRead::Current)
}

fn valid_capture_selection(targets: &[ThreadRef]) -> bool {
    let mut ids = std::collections::BTreeSet::new();
    (1..=100).contains(&targets.len()) && targets.iter().all(|thread| ids.insert(thread.thread_id))
}

impl DaemonLink {
    pub(crate) fn split_command(&self, seq: u64, command: SplitCommand) -> Option<Effect> {
        match self.link.clone() {
            Link::Daemon(connector) => Some(job(move |sink| async move {
                let (_, result) = SplitEffect {
                    ticket: seq,
                    command,
                }
                .execute(&connector)
                .await;
                event(&sink, SplitEvent::Command { seq, result });
            })),
            // Existing scripted mail tests have no split service. Connected split tests
            // use the real local connector and registry instead of fabricated replies.
            #[cfg(test)]
            Link::Fake(_) => None,
        }
    }

    pub(crate) fn split_connect(&self, instance: u64, epoch: u64) -> Option<Effect> {
        match self.link.clone() {
            Link::Daemon(connector) => Some(job(move |sink| async move {
                let result = connector.client().await;
                event(
                    &sink,
                    SplitEvent::Connected {
                        instance,
                        epoch,
                        result,
                    },
                );
            })),
            #[cfg(test)]
            Link::Fake(_) => None,
        }
    }
}

pub(crate) fn setup_request(
    client: DaemonClient,
    instance: u64,
    epoch: u64,
    request: SetupEffect,
) -> Effect {
    job(move |sink| async move {
        let answer = execute_setup_effect(&client, request).await;
        event(
            &sink,
            SplitEvent::Setup {
                instance,
                epoch,
                event: answer,
            },
        );
    })
}
