use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::Semaphore;

use super::*;
use crate::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use crate::config::{Config, SecretsBackend};
use crate::daemon::{Connector, DaemonClient, ServeConfig, SplitCredentialVerifier};
use crate::ops::splits::*;
use crate::ops::{OpError, op};
use crate::paths::Paths;
use crate::splits::hosted_consent;
use crate::splits::jev::{JevError, JevErrorKind};
use crate::splits::{ConfigRevision, SetupSessionId, SplitSetupRecord};
use crate::test_support::{daemon_context, start_daemon};

const KEY: &str = "synthetic-setup-key-must-not-appear";
const CONFIG: &str = "[general]\nsecrets='file'\n[[accounts]]\nname='one'\nkind='gmail'\naddress='owner@example.test'\nclient_id='test'\n[[accounts]]\nname='two'\nkind='gmail'\naddress='second@example.test'\nclient_id='test'\n";

struct Verifier {
    calls: AtomicUsize,
    delayed: AtomicBool,
    failed: AtomicBool,
    entered: Semaphore,
    release: Semaphore,
}

impl Default for Verifier {
    fn default() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            delayed: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}

#[async_trait]
impl SplitCredentialVerifier for Verifier {
    async fn verify(&self, _key: &JevApiKey) -> Result<(), JevError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.add_permits(1);
        if self.delayed.load(Ordering::SeqCst) {
            self.release.acquire().await.unwrap().forget();
        }
        if self.failed.load(Ordering::SeqCst) {
            Err(JevError::new(JevErrorKind::AuthFailed))
        } else {
            Ok(())
        }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    paths: Paths,
    client: Option<DaemonClient>,
    sessions: Arc<Sessions>,
    verifier: Arc<Verifier>,
    save_gate: Arc<crate::daemon::context::SaveGate>,
    daemon: tokio::task::JoinHandle<Result<(), OpError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.daemon.abort();
    }
}

impl Fixture {
    async fn new() -> Self {
        Self::with_config(CONFIG).await
    }

    async fn with_config(config: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        crate::paths::create_private_dir(&paths.config_dir).unwrap();
        std::fs::write(paths.config_file(), config).unwrap();
        let (mut ctx, _) = daemon_context(&paths);
        let verifier = Arc::new(Verifier::default());
        ctx.split_verifier = Some(verifier.clone());
        let sessions = ctx.split_sessions.clone();
        let save_gate = ctx.save_gate.clone();
        let daemon = start_daemon(ctx, ServeConfig::default()).await;
        let client = Some(connect(&paths).await);
        Self {
            _dir: dir,
            paths,
            client,
            sessions,
            verifier,
            save_gate,
            daemon,
        }
    }

    fn client(&self) -> &DaemonClient {
        self.client.as_ref().unwrap()
    }
    fn text(&self) -> String {
        std::fs::read_to_string(self.paths.config_file()).unwrap()
    }
    fn revision(&self) -> ConfigRevision {
        ConfigRevision::from_bytes(self.text().as_bytes())
    }
    fn config(&self) -> Config {
        crate::config::load(&self.paths.config_file()).unwrap()
    }
    fn keys(&self) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(self.paths.data_dir.join("jev-keys"))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    async fn begin(&self, mode: SplitSetupMode) -> SplitSetupBeginResponse {
        self.client()
            .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
                expected_revision: self.revision(),
                mode,
            })
            .await
            .unwrap()
    }

    async fn begin_approved(&self, mode: SplitSetupMode) -> SplitSetupBeginResponse {
        let begun = self.begin(mode).await;
        hosted_consent::confirm(
            &self.paths,
            begun.session_id,
            &["owner@example.test".into()],
        )
        .unwrap();
        begun
    }

    async fn verify(&self, id: SetupSessionId, key: Option<&str>) -> SplitSetupVerifyResponse {
        self.client()
            .call::<op::SplitSetupVerify>(&verify_request(id, key))
            .await
            .unwrap()
    }

    fn commit_request(&self, id: SetupSessionId) -> SplitSetupCommitRequest {
        SplitSetupCommitRequest {
            session_id: id,
            accounts: vec!["owner@example.test".into()],
            daily_request_limit: 100,
            enable: true,
            expected_revision: self.revision(),
        }
    }

    async fn configured(&self) -> SplitSetupRecord {
        let begun = self.begin_approved(SplitSetupMode::Initial).await;
        assert!(self.verify(begun.session_id, Some(KEY)).await.key_ready);
        self.client()
            .call::<op::SplitSetupCommit>(&self.commit_request(begun.session_id))
            .await
            .unwrap();
        self.config().split_inboxes.setup.unwrap()
    }

    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.verifier.entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
    }
}

async fn connect(paths: &Paths) -> DaemonClient {
    Connector::new(paths.clone(), Arc::new(|| Ok(())))
        .connect()
        .await
        .unwrap()
}

fn verify_request(id: SetupSessionId, key: Option<&str>) -> SplitSetupVerifyRequest {
    SplitSetupVerifyRequest {
        session_id: id,
        backend: SecretsBackend::File,
        api_key: key.map(crate::ops::Secret::new),
    }
}

async fn wait_until(mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn split_setup_begin_has_no_verification_or_file_write() {
    let f = Fixture::new().await;
    let before = f.text();
    let result = f.begin(SplitSetupMode::Initial).await;
    assert_eq!(
        result.current_nonsecret_settings.available_accounts.len(),
        2
    );
    assert!(result.current_nonsecret_settings.accounts.is_empty());
    assert_eq!(
        result.current_nonsecret_settings.credential_state,
        SplitCredentialState::Missing
    );
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.text(), before);
    assert!(f.keys().is_empty());
}

#[tokio::test]
async fn split_setup_sessions_are_connection_owned() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    let other = connect(&f.paths).await;
    assert!(
        other
            .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
            .await
            .is_err()
    );
    assert!(
        other
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
    assert!(
        other
            .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest { session_id: id })
            .await
            .is_err()
    );
    assert!(f.verify(id, Some(KEY)).await.key_ready);
    assert!(
        f.client()
            .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest { session_id: id })
            .await
            .unwrap()
            .cancelled
    );
    assert!(f.keys().is_empty());
}

#[tokio::test]
async fn split_setup_initial_requires_new_selection_after_incomplete_config() {
    let f = Fixture::new().await;
    std::fs::write(
        f.paths.config_file(),
        format!("{CONFIG}\n[split_inboxes]\naccounts=['owner@example.test']\n"),
    )
    .unwrap();
    let before = f.text();
    let begun = f.begin(SplitSetupMode::Initial).await;
    assert!(begun.current_nonsecret_settings.setup.is_none());
    assert!(begun.current_nonsecret_settings.accounts.is_empty());
    assert_eq!(f.text(), before);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn split_setup_capacity_and_expiry_are_bounded() {
    let f = Fixture::new().await;
    let mut ids = Vec::new();
    for _ in 0..MAX_SESSIONS {
        ids.push(f.begin(SplitSetupMode::Initial).await.session_id);
    }
    let error = f
        .client()
        .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
            expected_revision: f.revision(),
            mode: SplitSetupMode::Initial,
        })
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "storage_failed");
    hosted_consent::confirm(&f.paths, ids[0], &["owner@example.test".into()]).unwrap();
    assert!(f.verify(ids[0], Some(KEY)).await.key_ready);
    lock(&f.sessions.rows).get_mut(&ids[0]).unwrap().expires_at =
        Instant::now() - Duration::from_secs(1);
    let _replacement = f.begin(SplitSetupMode::Initial).await;
    assert!(
        f.client()
            .call::<op::SplitSetupVerify>(&verify_request(ids[0], Some(KEY)))
            .await
            .is_err()
    );
    assert!(f.keys().is_empty());
    assert_eq!(lock(&f.sessions.rows).len(), MAX_SESSIONS);
}

#[tokio::test]
async fn split_setup_commit_requires_verified_new_key_and_consent() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    assert!(
        f.client()
            .call::<op::SplitSetupVerify>(&verify_request(id, None))
            .await
            .is_err()
    );
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
    f.verifier.failed.store(true, Ordering::SeqCst);
    let response = f.verify(id, Some(KEY)).await;
    assert!(!response.key_ready);
    assert_eq!(response.auth_status, SplitAuthStatus::AuthFailed);
    assert!(f.keys().is_empty());
    f.verifier.failed.store(false, Ordering::SeqCst);
    assert!(f.verify(id, Some(KEY)).await.key_ready);
    let mut request = f.commit_request(id);
    request.accounts.push("second@example.test".into());
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&request)
            .await
            .is_err()
    );
    assert_eq!(f.text(), CONFIG);
    let saved = f
        .client()
        .call::<op::SplitSetupCommit>(&f.commit_request(id))
        .await
        .unwrap();
    assert_eq!(saved.revision, f.revision());
    assert!(f.config().split_inboxes.enabled);
    assert!(hosted_consent::covers(&f.paths, &f.config().split_inboxes).unwrap());
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn split_setup_cancel_during_probe_cannot_restore_readiness() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verifier.delayed.store(true, Ordering::SeqCst);
    let client = f.client().clone();
    let probe = tokio::spawn(async move {
        client
            .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
            .await
    });
    f.entered().await;
    assert_eq!(f.keys().len(), 1);
    f.client()
        .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest { session_id: id })
        .await
        .unwrap();
    assert!(f.keys().is_empty());
    f.verifier.release.add_permits(1);
    assert!(probe.await.unwrap().is_err());
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
    assert_eq!(f.text(), CONFIG);
}

#[tokio::test]
async fn split_setup_replaced_probe_cannot_overwrite_newer_key() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verifier.delayed.store(true, Ordering::SeqCst);
    let client = f.client().clone();
    let old = tokio::spawn(async move {
        client
            .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
            .await
    });
    f.entered().await;
    f.verifier.delayed.store(false, Ordering::SeqCst);
    assert!(f.verify(id, Some("new-synthetic-key")).await.key_ready);
    f.verifier.release.add_permits(1);
    assert!(old.await.unwrap().is_err());
    f.client()
        .call::<op::SplitSetupCommit>(&f.commit_request(id))
        .await
        .unwrap();
    let record = f.config().split_inboxes.setup.unwrap();
    let key = FileJevKeyStore::new(&f.paths.data_dir)
        .get(&record.credential_ref)
        .unwrap()
        .unwrap();
    assert_eq!(key.expose(), "new-synthetic-key");
    assert_eq!(f.keys().len(), 1);
}

#[tokio::test]
async fn split_setup_expired_probe_cannot_restore_readiness() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verifier.delayed.store(true, Ordering::SeqCst);
    let client = f.client().clone();
    let probe = tokio::spawn(async move {
        client
            .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
            .await
    });
    f.entered().await;
    lock(&f.sessions.rows).get_mut(&id).unwrap().expires_at =
        Instant::now() - Duration::from_secs(1);
    f.verifier.release.add_permits(1);
    assert!(probe.await.unwrap().is_err());
    assert!(f.keys().is_empty());
    assert_eq!(f.text(), CONFIG);
}

#[tokio::test]
async fn split_setup_reuse_is_explicit_and_keeps_configured_key() {
    let f = Fixture::new().await;
    let record = f.configured().await;
    let before = f.verifier.calls.load(Ordering::SeqCst);
    let begun = f.begin_approved(SplitSetupMode::Settings).await;
    assert_eq!(
        begun.current_nonsecret_settings.credential_state,
        SplitCredentialState::Ready
    );
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), before);
    let response = f.verify(begun.session_id, None).await;
    assert_eq!(response.auth_status, SplitAuthStatus::Reused);
    assert!(response.key_ready);
    f.client()
        .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest {
            session_id: begun.session_id,
        })
        .await
        .unwrap();
    assert!(
        FileJevKeyStore::new(&f.paths.data_dir)
            .get(&record.credential_ref)
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn split_setup_account_additions_require_current_consent() {
    let f = Fixture::new().await;
    f.configured().await;
    let id = f.begin_approved(SplitSetupMode::Settings).await.session_id;
    f.verify(id, None).await;
    let mut request = f.commit_request(id);
    request.accounts.push("second@example.test".into());
    let before = f.text();
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&request)
            .await
            .is_err()
    );
    assert_eq!(f.text(), before);
    let expanded = f.begin(SplitSetupMode::Settings).await.session_id;
    hosted_consent::confirm(&f.paths, expanded, &request.accounts).unwrap();
    f.verify(expanded, None).await;
    request.session_id = expanded;
    f.client()
        .call::<op::SplitSetupCommit>(&request)
        .await
        .unwrap();
    assert_eq!(f.config().split_inboxes.accounts.len(), 2);
    assert!(hosted_consent::covers(&f.paths, &f.config().split_inboxes).unwrap());
}

#[tokio::test]
async fn socket_requests_cannot_substitute_for_local_consent() {
    let f = Fixture::new().await;
    let id = f.begin(SplitSetupMode::Initial).await.session_id;
    // This approval belongs to another session, even on the same socket.
    let other = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    assert_ne!(id, other);
    assert!(
        f.client()
            .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
            .await
            .is_err()
    );
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
    assert!(f.keys().is_empty());
    assert_eq!(f.text(), CONFIG);
    assert!(!hosted_consent::covers(&f.paths, &f.config().split_inboxes).unwrap());
    assert!(f.verify(other, Some(KEY)).await.key_ready);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn split_setup_revision_conflict_cleans_only_staged_key() {
    let f = Fixture::new().await;
    let existing = f.configured().await;
    let id = f.begin_approved(SplitSetupMode::Repair).await.session_id;
    f.verify(id, Some("replacement-key")).await;
    let request = f.commit_request(id);
    let edited = format!("# concurrent edit\n{}", f.text());
    std::fs::write(f.paths.config_file(), &edited).unwrap();
    let error = f
        .client()
        .call::<op::SplitSetupCommit>(&request)
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "conflict");
    assert_eq!(f.text(), edited);
    assert_eq!(f.keys().len(), 1);
    assert!(
        FileJevKeyStore::new(&f.paths.data_dir)
            .get(&existing.credential_ref)
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn split_setup_cancel_reports_cleanup_failure_without_secret() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verify(id, Some(KEY)).await;
    let path = f.keys().remove(0);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let response = f
        .client()
        .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest { session_id: id })
        .await
        .unwrap();
    assert!(response.cancelled);
    assert!(response.cleanup_warning.is_some());
    assert!(!format!("{response:?}").contains(KEY));
    assert_eq!(f.text(), CONFIG);
}

#[tokio::test]
async fn split_setup_disconnect_cleans_staged_key() {
    let mut f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verify(id, Some(KEY)).await;
    assert_eq!(f.keys().len(), 1);
    f.client.take();
    wait_until(|| f.keys().is_empty()).await;
    assert_eq!(f.text(), CONFIG);
}

#[tokio::test]
async fn split_setup_disconnect_during_save_preserves_committed_key() {
    let mut f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verify(id, Some(KEY)).await;
    f.save_gate.armed.store(true, Ordering::SeqCst);
    let request = f.commit_request(id);
    let client = f.client().clone();
    let save = tokio::spawn(async move { client.call::<op::SplitSetupCommit>(&request).await });
    tokio::time::timeout(Duration::from_secs(5), f.save_gate.reached.notified())
        .await
        .unwrap();
    save.abort();
    let _ = save.await;
    f.client.take();
    f.save_gate.release.notify_one();
    wait_until(|| f.config().split_inboxes.setup.is_some()).await;
    let record = f.config().split_inboxes.setup.unwrap();
    assert!(f.config().split_inboxes.enabled);
    assert!(
        FileJevKeyStore::new(&f.paths.data_dir)
            .get(&record.credential_ref)
            .unwrap()
            .is_some()
    );
}

#[test]
fn split_setup_transport_and_errors_do_not_log_secret() {
    let (_, logs) = crate::test_support::logged(async {
        let f = Fixture::new().await;
        let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
        let error = f
            .client()
            .call::<op::SplitSetupVerify>(&verify_request(id, Some("bad\nkey")))
            .await
            .unwrap_err();
        assert!(!format!("{error:?} {error}").contains("bad\nkey"));
        f.verifier.failed.store(true, Ordering::SeqCst);
        assert!(!f.verify(id, Some(KEY)).await.key_ready);
    });
    assert!(!logs.contains(KEY));
    assert!(!logs.contains("bad\\nkey"));
}

#[tokio::test]
async fn split_setup_missing_reused_key_cannot_commit() {
    let f = Fixture::new().await;
    let record = f.configured().await;
    let id = f.begin_approved(SplitSetupMode::Settings).await.session_id;
    f.verify(id, None).await;
    FileJevKeyStore::new(&f.paths.data_dir)
        .delete(&record.credential_ref)
        .unwrap();
    let before = f.text();
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
    assert_eq!(f.text(), before);
    let id = f.begin_approved(SplitSetupMode::Repair).await.session_id;
    assert!(
        f.client()
            .call::<op::SplitSetupVerify>(&verify_request(id, None))
            .await
            .is_err()
    );
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn split_setup_lost_save_response_normalizes_initial_to_settings() {
    let f = Fixture::new().await;
    let record = f.configured().await;
    let before = f.text();
    let calls = f.verifier.calls.load(Ordering::SeqCst);
    let begun = f.begin_approved(SplitSetupMode::Initial).await;
    assert_eq!(begun.current_nonsecret_settings.setup, Some(record));
    assert_eq!(
        lock(&f.sessions.rows).get(&begun.session_id).unwrap().mode,
        SplitSetupMode::Settings
    );
    let reused = f.verify(begun.session_id, None).await;
    assert!(reused.key_ready);
    assert_eq!(reused.auth_status, SplitAuthStatus::Reused);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), calls);
    assert_eq!(f.text(), before);
}

#[tokio::test]
async fn split_setup_shutdown_waits_for_save_and_rejects_new_work() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verify(id, Some(KEY)).await;
    f.save_gate.armed.store(true, Ordering::SeqCst);
    let request = f.commit_request(id);
    let client = f.client().clone();
    let save = tokio::spawn(async move { client.call::<op::SplitSetupCommit>(&request).await });
    tokio::time::timeout(Duration::from_secs(5), f.save_gate.reached.notified())
        .await
        .unwrap();
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&f.commit_request(id))
            .await
            .is_err()
    );
    assert!(
        !f.client()
            .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest { session_id: id })
            .await
            .unwrap()
            .cancelled
    );
    assert_eq!(lock(&f.sessions.rows).len(), 1);
    f.sessions.stop_new();
    assert!(
        f.client()
            .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
                expected_revision: f.revision(),
                mode: SplitSetupMode::Initial,
            })
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(30), f.sessions.wait_saves())
            .await
            .is_err()
    );
    f.save_gate.release.notify_one();
    assert!(save.await.unwrap().is_ok());
    tokio::time::timeout(Duration::from_secs(5), f.sessions.wait_saves())
        .await
        .unwrap();
    assert!(f.config().split_inboxes.setup.is_some());
    assert_eq!(f.keys().len(), 1);
}

#[tokio::test]
async fn split_setup_cannot_replace_an_approved_account_set_with_an_empty_scope() {
    for mode in [SplitSetupMode::Settings, SplitSetupMode::Repair] {
        let f = Fixture::new().await;
        let record = f.configured().await;
        let id = f.begin_approved(mode).await.session_id;
        f.verify(id, None).await;
        let mut request = f.commit_request(id);
        request.accounts.clear();
        request.enable = false;
        assert!(
            f.client()
                .call::<op::SplitSetupCommit>(&request)
                .await
                .is_err()
        );
        let saved = f.config().split_inboxes;
        assert_eq!(saved.accounts, ["owner@example.test"]);
        assert!(saved.enabled);
        assert!(hosted_consent::covers(&f.paths, &saved).unwrap());
        assert_eq!(saved.setup, Some(record));
        assert_eq!(f.keys().len(), 1);
    }
}

#[tokio::test]
async fn split_setup_initial_requires_accounts_even_when_disabled() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verify(id, Some(KEY)).await;
    let mut request = f.commit_request(id);
    request.accounts.clear();
    request.enable = false;
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&request)
            .await
            .is_err()
    );
    assert_eq!(f.text(), CONFIG);
}

#[tokio::test]
async fn split_setup_shutdown_revokes_inflight_verification() {
    let f = Fixture::new().await;
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verifier.delayed.store(true, Ordering::SeqCst);
    let client = f.client().clone();
    let probe = tokio::spawn(async move {
        client
            .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
            .await
    });
    f.entered().await;
    f.sessions.stop_new();
    tokio::time::timeout(Duration::from_secs(5), f.sessions.wait_saves())
        .await
        .unwrap();
    assert!(probe.await.unwrap().is_err());
    assert!(f.keys().is_empty());
    assert_eq!(f.text(), CONFIG);
}

#[path = "splits_setup_offline_settings_tests.rs"]
mod offline_settings_tests;

#[path = "splits_setup_revocation_tests.rs"]
mod revocation_tests;

#[path = "splits_setup_account_tests.rs"]
mod account_tests;
