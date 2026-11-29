use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use crate::config::SecretsBackend;
use crate::daemon::splits_tests::TestDaemon;
use crate::daemon::{DaemonClient, DaemonContext};
use crate::ops::op;
use crate::ops::splits::{
    SplitApplyState, SplitEnableRequest, SplitFeatureState, SplitListRequest, SplitPauseReason,
    SplitSetupBeginRequest, SplitSetupCommitRequest, SplitSetupMode, SplitSetupVerifyRequest,
    SplitStatusNotice,
};
use crate::paths::Paths;
use crate::splits::hosted_consent;
use crate::splits::service::SplitService;
use crate::splits::{ConfigRevision, CredentialRef};
use crate::store::Store;
use crate::test_support::daemon_context;

const LIMIT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn disabled_startup_clears_foundation_grants_without_installing_product_storage() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let store = Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute_batch(include_str!(
            "../store/migrations/split_schema_tests/fixtures/foundation_0001.sql"
        ))
        .unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO accounts(id,name,kind,address) VALUES(1,'a','gmail','a@example.test');
         INSERT INTO split_accounts(account_id,consent_version,payload_version,approved_at)
         VALUES(1,1,1,17);
         INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready)
         VALUES(1,'base','base',1,1)",
        )
        .unwrap();
    let (ctx, _) = daemon_context(&paths);
    ctx.splits.reconcile(&ctx).await.unwrap();
    let (grants, enabled): (i64, bool) = store
        .conn()
        .query_row(
            "SELECT (SELECT count(*) FROM split_accounts),enabled FROM split_runtime",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((grants, enabled), (0, false));
    assert!(
        !store
            .conn()
            .table_exists(None, "split_personal_examples")
            .unwrap()
    );
    assert!(ctx.splits.running.lock().await.is_none());
}

fn write_config(paths: &Paths) -> ConfigRevision {
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    let reference = CredentialRef::new();
    FileJevKeyStore::new(&paths.data_dir)
        .put(&reference, &JevApiKey::new("synthetic-key").unwrap())
        .unwrap();
    let config = format!(
        "[general]\nsecrets='file'\n[[accounts]]\nname='a'\nkind='gmail'\n\
         address='a@example.test'\nclient_id='synthetic'\n[split_inboxes]\n\
         enabled=true\naccounts=['a@example.test']\n[split_inboxes.setup]\n\
         setup_version=1\ncredential_backend='file'\ncredential_ref='{reference}'\n"
    );
    std::fs::write(paths.config_file(), &config).unwrap();
    let parsed = crate::config::load(&paths.config_file()).unwrap();
    hosted_consent::record_fixture_consent(paths, &parsed.split_inboxes).unwrap();
    ConfigRevision::from_bytes(config.as_bytes())
}

async fn ready_service(ctx: &DaemonContext) -> SplitService {
    let runtime = &ctx.splits;
    runtime.reconcile(ctx).await.unwrap();
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Some(active) = runtime.running.lock().await.as_ref()
                && active.ready
            {
                break active.service.clone();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

async fn fail_budget_admission(store: &Store, service: &SplitService) {
    store
        .conn()
        .execute_batch("ALTER TABLE split_budget RENAME TO hidden_budget")
        .unwrap();
    service.wake().await.unwrap_err();
    assert_eq!(
        service.subscribe_status().borrow().pause_reason,
        Some(SplitPauseReason::StorageFailed)
    );
    store
        .conn()
        .execute_batch("ALTER TABLE hidden_budget RENAME TO split_budget")
        .unwrap();
}

async fn assert_paused(
    client: &DaemonClient,
    service: &SplitService,
    saved: SplitApplyState,
) -> ConfigRevision {
    let mut notices = client.notifications();
    let paused = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    assert_eq!(paused.feature_state, SplitFeatureState::Paused);
    assert_eq!(
        paused.service_status.pause_reason,
        Some(SplitPauseReason::StorageFailed)
    );
    assert_eq!(saved, SplitApplyState::SavedPendingReconcile);
    service.wake().await.unwrap();
    tokio::time::timeout(LIMIT, async {
        loop {
            let notice = notices.recv().await.unwrap();
            if notice.method == op::names::SPLIT_STATUS {
                let update: SplitStatusNotice = serde_json::from_value(notice.params).unwrap();
                if update.state == SplitFeatureState::Paused {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    paused.revision
}

async fn restore_admission(client: &DaemonClient, paths: &Paths, revision: ConfigRevision) {
    let disabled = client
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: false,
            expected_revision: revision,
        })
        .await
        .unwrap();
    let session = client
        .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
            expected_revision: disabled.revision.clone(),
            mode: SplitSetupMode::Repair,
        })
        .await
        .unwrap();
    let accounts = vec!["a@example.test".to_owned()];
    hosted_consent::confirm(paths, session.session_id, &accounts).unwrap();
    assert_eq!(feature_state(client).await, SplitFeatureState::Disabled);
    let verified = client
        .call::<op::SplitSetupVerify>(&SplitSetupVerifyRequest {
            session_id: session.session_id,
            backend: SecretsBackend::File,
            api_key: None,
        })
        .await
        .unwrap();
    assert!(verified.key_ready);
    client
        .call::<op::SplitSetupCommit>(&SplitSetupCommitRequest {
            session_id: session.session_id,
            accounts,
            daily_request_limit: session.current_nonsecret_settings.daily_request_limit,
            enable: true,
            expected_revision: disabled.revision,
        })
        .await
        .unwrap();
}

async fn wait_ready(client: &DaemonClient) {
    tokio::time::timeout(LIMIT, async {
        loop {
            let listed = client
                .call::<op::SplitList>(&SplitListRequest::default())
                .await
                .unwrap();
            if listed.feature_state == SplitFeatureState::Ready {
                assert_eq!(listed.service_status.pause_reason, None);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn feature_state(client: &DaemonClient) -> SplitFeatureState {
    client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap()
        .feature_state
}

fn edit_config_off(paths: &Paths) -> (String, crate::config::splits::SplitInboxes) {
    let original = std::fs::read_to_string(paths.config_file()).unwrap();
    let settings = crate::config::load(&paths.config_file())
        .unwrap()
        .split_inboxes;
    assert!(hosted_consent::covers(paths, &settings).unwrap());
    let disabled = original.replacen("enabled=true", "enabled=false", 1);
    assert_ne!(disabled, original);
    crate::paths::replace_private_atomic(&paths.config_file(), disabled.as_bytes()).unwrap();
    (original, settings)
}

async fn assert_requires_new_grant(daemon: &TestDaemon, client: &DaemonClient) {
    assert_eq!(
        feature_state(client).await,
        SplitFeatureState::SetupRequired
    );
    assert!(daemon.runtime.running.lock().await.is_none());
    assert!(daemon.runtime.hosted_accounts().is_empty());
}

fn consent_rows(paths: &Paths) -> i64 {
    Store::open_reader(&paths.db_file())
        .unwrap()
        .conn()
        .query_row("SELECT count(*) FROM split_accounts", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test]
async fn observed_config_disable_revokes_grant_even_after_restart_with_restored_toml() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    write_config(&paths);
    let (ctx, _) = daemon_context(&paths);
    let daemon = TestDaemon::start(ctx).await;
    let client = daemon.connect().await;
    wait_ready(&client).await;
    let (original, settings) = edit_config_off(&paths);
    assert_eq!(feature_state(&client).await, SplitFeatureState::Disabled);
    assert!(!hosted_consent::covers(&paths, &settings).unwrap());
    assert!(daemon.runtime.running.lock().await.is_none());
    daemon.stop().await;

    crate::paths::replace_private_atomic(&paths.config_file(), original.as_bytes()).unwrap();
    let (mut ctx, _) = daemon_context(&paths);
    let constructions = Arc::new(AtomicUsize::new(0));
    let attempts = constructions.clone();
    ctx.splits = Arc::new(super::SplitRuntime::new(
        Arc::new(move || {
            attempts.fetch_add(1, Ordering::SeqCst);
            Err(crate::ops::OpError::internal("unexpected hosted evaluator"))
        }),
        Arc::new(crate::splits::service::SystemClock),
    ));
    let restarted = TestDaemon::start(ctx).await;
    let client = restarted.connect().await;
    assert_requires_new_grant(&restarted, &client).await;
    restarted.stop().await;
    assert_eq!(constructions.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cold_disabled_startup_revokes_existing_grant_before_any_split_request() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let revision = write_config(&paths);
    let receipt = paths.data_dir.join("split-hosted-consent.json");
    let saved_receipt = std::fs::read(&receipt).unwrap();
    assert_eq!(consent_rows(&paths), 1);
    let (original, settings) = edit_config_off(&paths);
    let (ctx, _) = daemon_context(&paths);
    let daemon = TestDaemon::start(ctx).await;
    tokio::time::timeout(LIMIT, async {
        while receipt.exists() || consent_rows(&paths) != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("daemon startup must observe the disabled file and revoke the prior grant");

    daemon.stop().await;
    crate::paths::replace_private_atomic(&receipt, &saved_receipt).unwrap();
    crate::paths::replace_private_atomic(&paths.config_file(), original.as_bytes()).unwrap();
    assert!(!hosted_consent::covers(&paths, &settings).unwrap());
    let (ctx, _) = daemon_context(&paths);
    let restarted = TestDaemon::start(ctx).await;
    let client = restarted.connect().await;
    assert_requires_new_grant(&restarted, &client).await;
    restore_admission(&client, &paths, revision).await;
    wait_ready(&client).await;
    restarted.stop().await;
}

#[tokio::test]
async fn failed_consent_removal_fences_dispatch_and_retries_the_database_write() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    write_config(&paths);
    let (ctx, _) = daemon_context(&paths);
    drop(ready_service(&ctx).await);
    assert_eq!(ctx.splits.hosted_accounts(), ["a@example.test"]);
    let (_, settings) = edit_config_off(&paths);
    let store = Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TRIGGER stop_consent_delete BEFORE DELETE ON split_accounts
             BEGIN SELECT RAISE(ABORT, 'forced consent write error'); END;",
        )
        .unwrap();
    ctx.splits.reconcile(&ctx).await.unwrap_err();
    assert_eq!(consent_rows(&paths), 1);
    assert!(!hosted_consent::covers(&paths, &settings).unwrap());
    assert!(ctx.splits.running.lock().await.is_none());
    assert!(ctx.splits.hosted_accounts().is_empty());
    store
        .conn()
        .execute_batch("DROP TRIGGER stop_consent_delete")
        .unwrap();
    ctx.splits.reconcile(&ctx).await.unwrap();
    assert_eq!(consent_rows(&paths), 0);
}

#[tokio::test]
async fn split_daemon_storage_failure_stays_public_until_admission_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let revision = write_config(&paths);
    let (ctx, _) = daemon_context(&paths);
    let service = ready_service(&ctx).await;
    let store = Store::open(&paths.db_file()).unwrap();
    fail_budget_admission(&store, &service).await;
    let saved = ctx.splits.repair_current(&ctx, &revision).await.unwrap();
    let daemon = TestDaemon::start(ctx).await;
    let client = daemon.connect().await;
    let paused_revision = assert_paused(&client, &service, saved).await;
    restore_admission(&client, &paths, paused_revision).await;
    wait_ready(&client).await;
    daemon.stop().await;
}
