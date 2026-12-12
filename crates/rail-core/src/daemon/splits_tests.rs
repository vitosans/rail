//! Split operations through the actual daemon socket and configuration boundary.

use std::sync::Arc;
use std::time::Duration;

use super::splits_runtime::SplitRuntime;
use super::{Connector, DaemonClient, DaemonContext, ServeConfig, Server};
use crate::config;
use crate::ops::op;
use crate::ops::splits::*;
use crate::paths::Paths;
use crate::splits::{SplitDefinition, SplitId};
use crate::test_support::{daemon_context, start_daemon};

#[path = "split_reward_tests.rs"]
mod reward;
#[path = "split_teach_tests.rs"]
mod teach;

const CONFIG: &str = "# preserved\n[general]\nsecrets = 'file'\n\n[[accounts]]\nname = 'work'\nkind = 'gmail'\naddress = 'owner@example.test'\nclient_id = 'synthetic-client'\n";

/// A real daemon with separate client sockets and bounded shutdown.
pub(super) struct TestDaemon {
    connector: Connector,
    pub(super) runtime: Arc<SplitRuntime>,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Result<(), crate::ops::OpError>>,
}

impl TestDaemon {
    pub(super) async fn start(ctx: DaemonContext) -> Self {
        let connector = Connector::new(ctx.paths.clone(), Arc::new(|| Ok(())));
        let runtime = ctx.splits.clone();
        let server = Server::bind(ctx, ServeConfig::default()).await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(server.run_until(async {
            let _ = stopped.await;
        }));
        Self {
            connector,
            runtime,
            stop,
            task,
        }
    }

    pub(super) async fn connect(&self) -> DaemonClient {
        self.connector.connect().await.unwrap()
    }

    pub(super) async fn stop(self) {
        self.stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

async fn fixture(dir: &tempfile::TempDir) -> (Paths, DaemonClient) {
    fixture_text(dir, CONFIG).await
}

async fn fixture_text(dir: &tempfile::TempDir, text: &str) -> (Paths, DaemonClient) {
    let paths = Paths::all_in(dir.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), text).unwrap();
    let (context, _) = daemon_context(&paths);
    start_daemon(context, ServeConfig::default()).await;
    let client = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    (paths, client)
}

fn definition() -> SplitDefinition {
    SplitDefinition {
        id: SplitId::new(),
        name: "Bills".into(),
        question: "Does this need payment?".into(),
        filter: String::new(),
        enabled: true,
        hide_empty: false,
        remove_from_unsorted: true,
    }
}

#[test]
fn split_daemon_registers_all_local_operations_and_only_retries_reads() {
    let registry = super::handlers::registry().names();
    for name in [
        "split.list",
        "split.enable",
        "split.cleanup",
        "split.put",
        "split.delete",
        "split.reorder",
        "split.route",
        "split.route.preview",
        "split.rules.list",
        "split.rules.reset",
        "split.teach.read",
        "split.teach.apply",
        "split.teach.feedback",
        "split.teach.undo",
        "split.teach.bulk.read",
        "split.teach.bulk.apply",
        "split.teach.bulk.undo",
        "split.undo",
        "split.retry",
        "split.setup.begin",
        "split.setup.verify",
        "split.setup.commit",
        "split.setup.cancel",
    ] {
        assert!(registry.contains(&name), "missing local operation {name}");
        assert_eq!(
            super::connect::retry_safe(name),
            matches!(
                name,
                "split.list"
                    | "split.route.preview"
                    | "split.rules.list"
                    | "split.teach.read"
                    | "split.teach.bulk.read"
            )
        );
    }
}

#[tokio::test]
async fn split_daemon_disabled_list_and_scoped_requests_leave_an_empty_profile_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let (context, _) = daemon_context(&paths);
    let server = TestDaemon::start(context).await;
    let client = server.connect().await;
    for accounts in [None, Some(vec![]), None] {
        let response = client
            .call::<op::SplitList>(&SplitListRequest { accounts })
            .await
            .unwrap();
        assert_eq!(response.feature_state, SplitFeatureState::Disabled);
        assert!(response.definitions.is_empty());
        assert_eq!(response.counts.unsorted, Some(0));
    }
    let error = client
        .call::<op::SplitList>(&SplitListRequest {
            accounts: Some(vec![7]),
        })
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "not_found");
    let error = client
        .call::<op::SplitRetry>(&SplitRetryRequest { thread: None })
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "setup_required");
    assert!(!paths.db_file().exists());
    assert!(!paths.config_file().exists());
    server.stop().await;
}

#[tokio::test]
async fn split_daemon_configured_host_without_consent_stays_inactive() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{CONFIG}\n[split_inboxes]\nenabled=true\naccounts=['owner@example.test']\n\
         [split_inboxes.setup]\nsetup_version=1\n\
         credential_backend='file'\ncredential_ref='00000000-0000-4000-8000-000000000001'\n"
    );
    let (paths, client) = fixture_text(&dir, &text).await;
    let list = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    assert_eq!(list.feature_state, SplitFeatureState::SetupRequired);
    assert_eq!(
        list.service_status.pause_reason,
        Some(SplitPauseReason::SetupRequired)
    );
    assert!(list.hosted_accounts.is_empty());
    assert_eq!(list.counts.unsorted, None);
    let retry = client
        .call::<op::SplitRetry>(&SplitRetryRequest { thread: None })
        .await
        .unwrap_err();
    assert_eq!(retry.detail.unwrap().get(), "setup_required");
    if paths.db_file().try_exists().unwrap() {
        let store = crate::store::Store::open_reader(&paths.db_file()).unwrap();
        assert!(!crate::store::migrations::splits_installed(store.conn()).unwrap());
    }
}

#[tokio::test]
async fn split_daemon_config_cas_preserves_comments_and_rejects_stale_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, client) = fixture(&dir).await;
    let initial = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    assert_eq!(initial.feature_state, SplitFeatureState::Disabled);
    let definition = definition();
    let saved = client
        .call::<op::SplitPut>(&SplitPutRequest {
            create: true,
            definition: definition.clone(),
            expected_revision: initial.revision.clone(),
        })
        .await
        .unwrap();
    assert_ne!(saved.revision, initial.revision);
    assert_eq!(saved.state, SplitApplyState::Applied);
    let error = client
        .call::<op::SplitDelete>(&SplitDeleteRequest {
            split_id: definition.id,
            expected_revision: initial.revision,
        })
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "conflict");
    let current = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    assert_eq!(current.definitions, vec![definition]);
    assert_eq!(current.revision, saved.revision);
    assert!(
        std::fs::read_to_string(paths.config_file())
            .unwrap()
            .contains("# preserved")
    );
}

#[tokio::test]
async fn split_daemon_enable_requires_interactive_setup_without_writing_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, client) = fixture(&dir).await;
    let initial = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let result = client
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: true,
            expected_revision: initial.revision,
        })
        .await
        .unwrap();
    assert_eq!(result.state, SplitApplyState::SetupRequired);
    assert!(
        !config::load(&paths.config_file())
            .unwrap()
            .split_inboxes
            .enabled
    );
}

async fn consented_daemon(
    dir: &tempfile::TempDir,
) -> (
    Paths,
    TestDaemon,
    DaemonClient,
    crate::splits::ConfigRevision,
) {
    use crate::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
    use crate::splits::{CredentialRef, hosted_consent};

    let paths = Paths::all_in(dir.path());
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    let credential = CredentialRef::new();
    FileJevKeyStore::new(&paths.data_dir)
        .put(&credential, &JevApiKey::new("synthetic-local-key").unwrap())
        .unwrap();
    let text = format!(
        "{CONFIG}\n[split_inboxes]\nenabled=true\naccounts=['owner@example.test']\n\
         [split_inboxes.setup]\nsetup_version=1\n\
         credential_backend='file'\ncredential_ref='{credential}'\n"
    );
    std::fs::write(paths.config_file(), text).unwrap();
    let config = config::load(&paths.config_file()).unwrap();
    hosted_consent::record_fixture_consent(&paths, &config.split_inboxes).unwrap();
    let (context, _) = daemon_context(&paths);
    let daemon = TestDaemon::start(context).await;
    let client = daemon.connect().await;
    let revision = teach::published(&client).await.revision;
    (paths, daemon, client, revision)
}

#[tokio::test]
async fn split_daemon_saved_config_reports_pending_when_reconcile_cannot_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, daemon, client, revision) = consented_daemon(&dir).await;
    let store = crate::store::Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TRIGGER reject_split_reconcile BEFORE UPDATE OF config_revision ON split_runtime
         WHEN NEW.config_revision <> OLD.config_revision
         BEGIN SELECT RAISE(ABORT,'synthetic split reconciliation failure'); END;",
        )
        .unwrap();
    let definition = definition();
    let saved = client
        .call::<op::SplitPut>(&SplitPutRequest {
            create: true,
            definition: definition.clone(),
            expected_revision: revision,
        })
        .await
        .unwrap();
    assert_eq!(saved.state, SplitApplyState::SavedPendingReconcile);
    assert_eq!(
        config::load(&paths.config_file())
            .unwrap()
            .split_inboxes
            .splits,
        vec![definition]
    );
    assert_eq!(
        saved.revision,
        crate::splits::ConfigRevision::from_bytes(
            std::fs::read(paths.config_file()).unwrap().as_slice()
        )
    );
    store
        .conn()
        .execute_batch("DROP TRIGGER reject_split_reconcile")
        .unwrap();
    assert_eq!(teach::published(&client).await.revision, saved.revision);
    daemon.stop().await;
}

#[tokio::test]
async fn split_daemon_enable_existing_setup_requires_consent_even_with_a_saved_key() {
    use crate::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
    use crate::splits::hosted_consent;

    for (setup_version, has_grant) in [(99, false), (1, false), (1, true)] {
        let text = format!(
            "{CONFIG}\n[split_inboxes]\nenabled = false\naccounts = ['owner@example.test']\n\n\
             [split_inboxes.setup]\nsetup_version = {setup_version}\n\
             credential_backend = 'file'\n\
             credential_ref = '00000000-0000-4000-8000-000000000001'\n"
        );
        let dir = tempfile::tempdir().unwrap();
        let (paths, client) = fixture_text(&dir, &text).await;
        let configured = config::load(&paths.config_file()).unwrap().split_inboxes;
        let reference = configured.setup.as_ref().unwrap().credential_ref;
        let store = FileJevKeyStore::new(&paths.data_dir);
        store
            .put(&reference, &JevApiKey::new("fixture-key").unwrap())
            .unwrap();
        if has_grant {
            let session = crate::splits::SetupSessionId::new();
            let accounts = &configured.accounts;
            hosted_consent::confirm(&paths, session, accounts).unwrap();
            let approval = hosted_consent::take(&paths, session).unwrap().unwrap();
            hosted_consent::record(&paths, &approval, reference).unwrap();
        }
        let revision = crate::splits::ConfigRevision::from_bytes(text.as_bytes());
        let result = client
            .call::<op::SplitEnable>(&SplitEnableRequest {
                enabled: true,
                expected_revision: revision.clone(),
            })
            .await
            .unwrap();
        assert_eq!(result.state, SplitApplyState::SetupRequired);
        assert_eq!(result.revision, revision);
        assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), text);
        assert!(store.get(&reference).unwrap().is_some());
    }
}

#[tokio::test]
async fn split_daemon_disable_revokes_only_the_current_grant() {
    use crate::splits::hosted_consent;

    let dir = tempfile::tempdir().unwrap();
    let (paths, daemon, client, revision) = consented_daemon(&dir).await;
    let configured = config::load(&paths.config_file()).unwrap().split_inboxes;
    assert!(hosted_consent::covers(&paths, &configured).unwrap());
    let stale = client
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: false,
            expected_revision: crate::splits::ConfigRevision::from_bytes(b"stale"),
        })
        .await
        .unwrap_err();
    assert_eq!(stale.detail.unwrap().get(), "conflict");
    assert!(hosted_consent::covers(&paths, &configured).unwrap());
    let disabled = client
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: false,
            expected_revision: revision,
        })
        .await
        .unwrap();
    assert_eq!(disabled.state, SplitApplyState::Applied);
    assert!(!hosted_consent::covers(&paths, &configured).unwrap());
    daemon.stop().await;
}

#[tokio::test]
async fn split_daemon_disabled_save_preserves_auth_pause_without_repair() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, daemon, client, revision) = consented_daemon(&dir).await;
    let store = crate::store::Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute(
            "UPDATE split_runtime SET dispatch_pause='auth_failed',pause_epoch=pause_epoch+1",
            [],
        )
        .unwrap();
    let disabled = client
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: false,
            expected_revision: revision,
        })
        .await
        .unwrap();
    assert_eq!(disabled.state, SplitApplyState::Applied);
    daemon.stop().await;
    let (context, _) = daemon_context(&paths);
    let state = context
        .splits
        .repair_current(&context, &disabled.revision)
        .await
        .unwrap();
    assert_eq!(state, SplitApplyState::Applied);
    let durable = crate::store::splits::dispatch_status(store.conn(), 1).unwrap();
    assert_eq!(
        durable.pause,
        Some(crate::store::splits::DispatchPause::AuthFailed)
    );
    assert!(!durable.runtime.enabled);
    context.splits.shutdown().await;
    context
        .sync
        .shutdown(std::time::Duration::from_secs(1))
        .await;
}

#[tokio::test]
async fn split_daemon_empty_account_scope_is_empty_and_unknown_accounts_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, client) = fixture(&dir).await;
    let store = crate::store::Store::open(&paths.db_file()).unwrap();
    let accounts = store
        .sync_accounts_from_config(&config::load(&paths.config_file()).unwrap())
        .unwrap();
    let known = client
        .call::<op::SplitList>(&SplitListRequest {
            accounts: Some(accounts),
        })
        .await
        .unwrap();
    assert_eq!(known.feature_state, SplitFeatureState::Disabled);
    assert!(known.hosted_accounts.is_empty());
    assert!(!crate::store::migrations::splits_installed(store.conn()).unwrap());
    let empty = client
        .call::<op::SplitList>(&SplitListRequest {
            accounts: Some(vec![]),
        })
        .await
        .unwrap();
    assert_eq!(empty.counts.unsorted, Some(0));
    assert!(
        client
            .call::<op::SplitList>(&SplitListRequest {
                accounts: Some(vec![999])
            })
            .await
            .is_err()
    );
}

#[tokio::test]
async fn split_daemon_setup_session_is_connection_owned_and_requires_verification() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, client) = fixture(&dir).await;
    let initial = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let session = client
        .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
            expected_revision: initial.revision.clone(),
            mode: SplitSetupMode::Initial,
        })
        .await
        .unwrap();
    assert_eq!(
        session.current_nonsecret_settings.available_accounts.len(),
        1
    );
    let other = Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap();
    assert!(
        other
            .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest {
                session_id: session.session_id,
            })
            .await
            .is_err()
    );
    reject_unverified_commit(&client, session.session_id, initial.revision).await;
    assert!(
        !config::load(&paths.config_file())
            .unwrap()
            .split_inboxes
            .enabled
    );
    let cancelled = client
        .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest {
            session_id: session.session_id,
        })
        .await
        .unwrap();
    assert!(cancelled.cancelled);
}

async fn reject_unverified_commit(
    client: &DaemonClient,
    session_id: crate::splits::SetupSessionId,
    expected_revision: crate::splits::ConfigRevision,
) {
    assert!(
        client
            .call::<op::SplitSetupCommit>(&SplitSetupCommitRequest {
                session_id,
                accounts: vec!["owner@example.test".into()],
                daily_request_limit: 20,
                enable: true,
                expected_revision,
            })
            .await
            .is_err()
    );
}

fn dispatch_state(
    next_wake_at: Option<i64>,
    computed_at: i64,
) -> crate::store::splits::DispatchStatus {
    crate::store::splits::DispatchStatus {
        runtime: crate::store::splits::RuntimeState {
            revision: crate::splits::ConfigRevision::from_bytes(b"retry-time"),
            generation: Default::default(),
            view_revision: Default::default(),
            rules_revision: Default::default(),
            enabled: true,
            ready: true,
            daily_request_limit: 100,
        },
        pause: None,
        provider_retry_after: None,
        recovery: None,
        pending: 4,
        errors: 0,
        inflight: 2,
        next_wake_at,
        computed_at,
        utc_day: "2023-11-14".into(),
        requests_started: 2,
        budget_reset_at: 1_700_006_400,
    }
}

#[test]
fn split_public_status_reports_only_a_retry_time_still_ahead() {
    use super::splits_runtime::public_status;
    let now = 1_700_000_000;
    let due = public_status(&dispatch_state(Some(now), now), None);
    assert_eq!(due.next_retry_at, None, "work due now has no retry time");
    let next_tick = public_status(&dispatch_state(Some(now + 1), now + 1), None);
    assert_eq!(next_tick, due, "due work reads the same on every tick");
    let ahead = public_status(&dispatch_state(Some(now + 5), now), None);
    assert_eq!(ahead.next_retry_at, Some(now + 5));
    let limited = public_status(
        &crate::store::splits::DispatchStatus {
            provider_retry_after: Some(now + 9),
            ..dispatch_state(Some(now + 9), now)
        },
        None,
    );
    assert_eq!(limited.pause_reason, Some(SplitPauseReason::RateLimited));
    assert_eq!(limited.next_retry_at, Some(now + 9));
}
