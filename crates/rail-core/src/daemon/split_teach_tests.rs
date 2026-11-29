use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{CONFIG, TestDaemon, definition};
use crate::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use crate::daemon::DaemonClient;
use crate::ops::{op, splits::*};
use crate::paths::Paths;
use crate::provider::mock::MockProvider;
use crate::splits::{
    ConfigRevision, CredentialRef, ResolutionKind, RuleDecision, SplitId, ThreadRef,
};
use crate::store::{Store, splits};
use crate::test_support::{daemon_context, mock_factory};

pub(super) async fn published(client: &DaemonClient) -> SplitListResponse {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let listed = client
                .call::<op::SplitList>(&SplitListRequest::default())
                .await
                .unwrap();
            if listed.feature_state == SplitFeatureState::Ready {
                return listed;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the real store publishes its counts")
}

fn configure(paths: &Paths, first: SplitId, overlap: SplitId) {
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    let credential = CredentialRef::new();
    FileJevKeyStore::new(&paths.data_dir)
        .put(&credential, &JevApiKey::new("synthetic-local-key").unwrap())
        .unwrap();
    let text = format!(
        "{CONFIG}
[split_inboxes]
enabled=true
accounts=['owner@example.test']
[split_inboxes.setup]
setup_version=1
consent_version=1
credential_backend='file'
credential_ref='{credential}'
[[split_inboxes.splits]]
id='{first}'
name='Senders'
question=''
filter='from:<sender@example.com>'
[[split_inboxes.splits]]
id='{overlap}'
name='Unread'
question=''
filter='is:unread'
"
    );
    std::fs::write(paths.config_file(), text).unwrap();
    let config = crate::config::load(&paths.config_file()).unwrap();
    crate::splits::hosted_consent::record_fixture_consent(paths, &config.split_inboxes).unwrap();
}

fn seed_selected(paths: &Paths) -> (MockProvider, i64) {
    let config = crate::config::load(&paths.config_file()).unwrap();
    let provider = MockProvider::new();
    let now = crate::auth::unix_now();
    let message = crate::provider::mock::envelope("m1", "selected", (now - 60) * 1000);
    provider.seed(message.clone());
    let mut store = Store::open(&paths.db_file()).unwrap();
    let account = store.sync_accounts_from_config(&config).unwrap()[0];
    let mut batch = crate::sync::batch::Batch::new(account);
    batch.folders = Some(provider.with(|mailbox| mailbox.folders.clone()));
    batch.upserts.push(message);
    store.apply(&batch, now).unwrap();
    let thread_id = store
        .conn()
        .query_row(
            "SELECT id FROM threads WHERE remote_id='selected'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    (provider, thread_id)
}

struct TeachSession {
    daemon: TestDaemon,
    client: DaemonClient,
    observer: DaemonClient,
    store: Store,
    first: SplitId,
    overlap: SplitId,
}

impl TeachSession {
    async fn before_first_scan(paths: &Paths) -> (Self, SplitTeachReadRequest) {
        let first = SplitId::new();
        let overlap = SplitId::new();
        configure(paths, first, overlap);
        let (provider, thread_id) = seed_selected(paths);
        let (ctx, _urls) = daemon_context(paths);
        let ctx = ctx.with_provider_factory(mock_factory(&provider));
        let daemon = TestDaemon::start(ctx).await;
        let client = daemon.connect().await;
        let observer = daemon.connect().await;
        let initial = published(&client).await;
        let store = Store::open_reader(&paths.db_file()).unwrap();
        assert_eq!(initial.counts.splits[&first], Some(1));
        let thread = splits::thread_ref(store.conn(), thread_id)
            .unwrap()
            .expect("the published Inbox has a durable reference for its selected conversation");
        let session = Self {
            daemon,
            client,
            observer,
            store,
            first,
            overlap,
        };
        let read = session.hold_rebuild(thread, initial.revision).await;
        (session, read)
    }

    async fn hold_rebuild(
        &self,
        thread: ThreadRef,
        revision: ConfigRevision,
    ) -> SplitTeachReadRequest {
        let gate = &self.daemon.runtime.before_rebuild_scan;
        gate.armed.store(true, Ordering::SeqCst);
        let mut extra = definition();
        extra.name = "Receipts".into();
        extra.question.clear();
        extra.filter = "from:<store@example.test>".into();
        let saved = self
            .client
            .call::<op::SplitPut>(&SplitPutRequest {
                create: true,
                definition: extra,
                expected_revision: revision,
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), gate.reached.notified())
            .await
            .expect("rebuild began and is held before its first page");
        SplitTeachReadRequest {
            thread,
            expected_revision: saved.revision,
        }
    }

    async fn assert_rebuild_pending(&self) {
        let building = self
            .observer
            .call::<op::SplitList>(&SplitListRequest::default())
            .await
            .unwrap();
        assert_eq!(
            building.service_status.pause_reason,
            Some(SplitPauseReason::ReconcilePending)
        );
        assert_eq!(
            building.counts.splits.get(&self.first).copied().flatten(),
            None
        );
    }

    fn exclusion_request(
        &self,
        read: &SplitTeachReadRequest,
        current: &SplitTeachReadResponse,
    ) -> SplitTeachApplyRequest {
        SplitTeachApplyRequest {
            thread: read.thread.clone(),
            split_id: self.first,
            decision: RuleDecision::Exclude,
            learn_similar: false,
            forget_example: false,
            expected_revision: read.expected_revision.clone(),
            expected_rules_revision: current.rules.rules_revision,
            expected_epoch: current.epoch,
        }
    }

    async fn correct_and_undo(&self, read: &SplitTeachReadRequest) -> SplitTeachEpoch {
        self.assert_rebuild_pending().await;
        let before = self.client.call::<op::SplitTeachRead>(read).await.unwrap();
        assert_eq!(before.thread, read.thread);
        assert_eq!(
            before.rules.resolutions[&self.first].kind,
            ResolutionKind::Included
        );
        let change = self.exclusion_request(read, &before);
        let saved = self
            .client
            .call::<op::SplitTeachApply>(&change)
            .await
            .unwrap();
        let after = self
            .observer
            .call::<op::SplitTeachRead>(read)
            .await
            .unwrap();
        assert_eq!(
            after.rules.resolutions[&self.first].kind,
            ResolutionKind::Excluded
        );
        assert_eq!(
            after.rules.resolutions[&self.overlap].kind,
            ResolutionKind::Included
        );
        assert!(
            self.client
                .call::<op::SplitTeachApply>(&change)
                .await
                .is_err()
        );
        self.undo_correction(read, saved, after.epoch).await;
        let restored = self
            .observer
            .call::<op::SplitTeachRead>(read)
            .await
            .unwrap();
        assert_eq!(
            restored.rules.resolutions[&self.first].kind,
            ResolutionKind::Included
        );
        assert_eq!(restored.epoch, before.epoch);
        assert!(!splits::runtime(self.store.conn()).unwrap().ready);
        before.epoch
    }

    async fn undo_correction(
        &self,
        read: &SplitTeachReadRequest,
        saved: SplitRouteResponse,
        epoch: SplitTeachEpoch,
    ) {
        assert!(
            self.client
                .call::<op::SplitUndo>(&SplitUndoRequest {
                    undo_token: saved.undo_token
                })
                .await
                .is_err()
        );
        self.client
            .call::<op::SplitTeachUndo>(&SplitTeachUndoRequest {
                thread: read.thread.clone(),
                split_id: self.first,
                undo_token: saved.undo_token,
                expected_revision: read.expected_revision.clone(),
                expected_rules_revision: saved.rules_revision,
                expected_epoch: epoch,
            })
            .await
            .unwrap();
    }

    async fn read_after_publication(
        &self,
        read: &SplitTeachReadRequest,
        epoch: SplitTeachEpoch,
    ) -> SplitTeachReadResponse {
        let final_list = published(&self.observer).await;
        assert_eq!(final_list.counts.splits[&self.first], Some(1));
        assert_eq!(final_list.counts.splits[&self.overlap], Some(1));
        assert_eq!(final_list.service_status.requests_started_today, 0);
        let current = self.client.call::<op::SplitTeachRead>(read).await.unwrap();
        assert_eq!(current.epoch, epoch);
        current
    }

    async fn fence_disconnected_write(
        &self,
        read: &SplitTeachReadRequest,
        change: SplitTeachApplyRequest,
    ) {
        // A peer disconnects after admission. A credential repair fences the actor
        // while the same configuration is still published in SQLite.
        let runtime = &self.daemon.runtime;
        let gate = &runtime.before_teach_write;
        gate.armed.store(true, Ordering::SeqCst);
        let peer = self.daemon.connect().await;
        let in_flight =
            tokio::spawn(async move { peer.call::<op::SplitTeachApply>(&change).await });
        tokio::time::timeout(Duration::from_secs(3), gate.reached.notified())
            .await
            .expect("the selected correction was admitted");
        in_flight.abort();
        let _ = in_flight.await;
        let mut closing = Box::pin(runtime.fence(false));
        assert!(
            tokio::time::timeout(Duration::from_millis(75), &mut closing)
                .await
                .is_err(),
            "suspension waits for the admitted single-writer command"
        );
        gate.armed.store(false, Ordering::SeqCst);
        gate.release.notify_one();
        tokio::time::timeout(Duration::from_secs(3), closing)
            .await
            .unwrap()
            .unwrap();
        assert!(splits::runtime(self.store.conn()).unwrap().ready);
        assert!(
            self.observer
                .call::<op::SplitTeachRead>(read)
                .await
                .is_err()
        );
        assert_eq!(
            splits::rules_list(self.store.conn(), &read.thread)
                .unwrap()
                .resolutions[&self.first]
                .kind,
            ResolutionKind::Excluded
        );
    }
}

#[tokio::test]
async fn split_daemon_teaches_selected_conversation_before_any_scan_page() {
    let dir = tempfile::tempdir().unwrap();
    let (session, read) = TeachSession::before_first_scan(&Paths::all_in(dir.path())).await;
    let while_held =
        tokio::time::timeout(Duration::from_secs(5), session.correct_and_undo(&read)).await;
    let gate = &session.daemon.runtime.before_rebuild_scan;
    gate.armed.store(false, Ordering::SeqCst);
    gate.release.notify_one();
    let epoch =
        while_held.expect("read, correction, and Undo complete before the scan is released");
    let current = session.read_after_publication(&read, epoch).await;
    let change = session.exclusion_request(&read, &current);
    session.fence_disconnected_write(&read, change).await;
    session.daemon.stop().await;
}
