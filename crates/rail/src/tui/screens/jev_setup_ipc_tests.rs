//! Connected screen/helper/normal-handler tests. External verification is controlled;
//! these are not built-binary PTY or real models HTTP acceptance.

use std::sync::atomic::Ordering;
use std::time::Duration;

use crossterm::event::KeyCode;
use rail_core::auth::jev_key::{FileJevKeyStore, JevKeyStore};
use rail_core::ops::op;
use rail_core::ops::splits::*;
use rail_core::splits::setup::{SetupFailure, SetupRequest, SetupStep, SetupWizard};

use crate::tui::screens::jev_setup::{Focus, JevSetupScreen};

#[path = "jev_setup_ipc_driver.rs"]
mod driver;
#[path = "jev_setup_ipc_fixture.rs"]
mod fixture;
#[path = "jev_setup_ipc_repair_tests.rs"]
mod repair_tests;

use driver::*;
use fixture::{CONFIG, Fixture, SECRET};

#[tokio::test]
async fn split_setup_ipc_account_selection_requires_explicit_confirmation_before_probe() {
    let mut f = Fixture::new().await;
    let mut screen = open(f.client(), &f.paths, SplitSetupMode::Initial).await;
    assert!(activate(&mut screen, Focus::Account(0)).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Consent);
    let request = SplitSetupVerifyRequest {
        session_id: screen.model().session_id().unwrap(),
        backend: rail_core::config::SecretsBackend::File,
        api_key: Some(SECRET.into()),
    };
    let rejection = f
        .client()
        .call::<op::SplitSetupVerify>(&request)
        .await
        .unwrap_err();
    assert_eq!(
        rejection.detail.as_ref().map(|value| value.get().as_str()),
        Some("setup_required")
    );
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.key_count(), 0);
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    let effects = verify(&mut screen);
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.model().key_ready());
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 1);
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.key_count(), 0);
    assert_eq!(f.text(), CONFIG);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_u01_u02_verification_is_not_completion_and_commit_is_single() {
    let mut f = Fixture::new().await;
    assert_eq!(f.list().await.feature_state, SplitFeatureState::Disabled);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
    let mut screen = connect_step(f.client(), &f.paths).await;
    let effects = verify(&mut screen);
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 1);
    assert!(!screen.model().completed());
    assert_eq!(f.text(), CONFIG);
    assert_eq!(f.key_count(), 1);
    assert!(!format!("{screen:?}").contains(SECRET));
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    let effects = activate(&mut screen, Focus::Primary);
    assert_eq!(effects.len(), 1);
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert!(!screen.model().completed());
    assert_hosted_accounts(&f, &[]).await;
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.model().completed());
    assert!(f.config().split_inboxes.enabled);
    assert!(f.config().split_inboxes.setup.is_some());
    assert_hosted_accounts(&f, &["reader@example.test"]).await;
    assert_eq!(f.key_count(), 1);
    enabled(f.client(), false).await;
    assert_hosted_accounts(&f, &[]).await;
    f.stop().await;
}

async fn assert_hosted_accounts(f: &Fixture, expected: &[&str]) {
    let list = f.list().await;
    let info = f
        .client()
        .call::<op::DaemonInfoOp>(&Default::default())
        .await
        .unwrap();
    assert_eq!(list.hosted_accounts, expected);
    assert_eq!(info.hosted_accounts, expected);
}

#[tokio::test]
async fn split_setup_ipc_c03_cancel_at_every_precommit_step_changes_no_config() {
    for stage in 0..4 {
        let mut f = Fixture::new().await;
        let mut screen = open(f.client(), &f.paths, SplitSetupMode::Initial).await;
        if stage > 0 {
            assert!(activate(&mut screen, Focus::Account(0)).is_empty());
            assert!(activate(&mut screen, Focus::Primary).is_empty());
        }
        if stage > 1 {
            let effects = verify(&mut screen);
            drive(&mut screen, f.client(), effects).await;
        }
        if stage > 2 {
            assert!(activate(&mut screen, Focus::Primary).is_empty());
        }
        let effects = activate(&mut screen, Focus::Cancel);
        drive(&mut screen, f.client(), effects).await;
        assert_eq!(screen.model().step(), SetupStep::Closed);
        assert!(screen.key_input.value().is_empty());
        assert_eq!(f.text(), CONFIG);
        assert_eq!(f.key_count(), 0);
        f.stop().await;
    }
}

#[tokio::test]
async fn split_setup_ipc_c03_same_socket_cancel_retires_blocked_verification() {
    let mut f = Fixture::new().await;
    f.verifier.delayed.store(true, Ordering::SeqCst);
    let mut screen = connect_step(f.client(), &f.paths).await;
    let effect = verify(&mut screen).pop().unwrap();
    let client = f.client().clone();
    let pending = tokio::spawn(async move { execute(&client, effect).await });
    f.verification_started().await;
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().step(), SetupStep::Closed);
    f.verifier.release.add_permits(1);
    assert!(screen.apply(pending.await.unwrap()).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Closed);
    assert_eq!(f.key_count(), 0);
    assert_eq!(f.text(), CONFIG);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_u02_file_conflict_reloads_a_fresh_session_with_draft() {
    let mut f = Fixture::new().await;
    let mut screen = review(f.client(), &f.paths).await;
    let accounts = screen.model().draft().accounts.clone();
    let changed = format!("{}\n# external edit must survive\n", f.text());
    std::fs::write(f.paths.config_file(), &changed).unwrap();
    let effects = activate(&mut screen, Focus::Primary);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().error(), Some(SetupFailure::Conflict));
    assert_eq!(f.text(), changed);
    assert_eq!(f.key_count(), 0);
    let effects = activate(&mut screen, Focus::Retry);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert_eq!(screen.model().draft().accounts, accounts);
    assert!(screen.model().error().is_none());
    assert!(!screen.model().key_ready());
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.text(), changed);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_rejected_key_can_be_replaced_and_accepted_with_enter() {
    let mut f = Fixture::new().await;
    f.verifier.outcome.store(1, Ordering::SeqCst);
    let mut screen = connect_step(f.client(), &f.paths).await;
    screen.paste("rejected-synthetic-key");
    let effects = screen.handle_key(key(KeyCode::Enter));
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().error(), Some(SetupFailure::AuthFailed));
    assert_eq!(screen.focus, Focus::Key);
    assert_eq!(f.key_count(), 0);
    f.verifier.outcome.store(0, Ordering::SeqCst);
    screen.paste(SECRET);
    let effects = screen.handle_key(key(KeyCode::Enter));
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.key_input.value().is_empty());
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Review);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 2);
    let cancel = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), cancel).await;
    assert_eq!(f.text(), CONFIG);
    assert_eq!(f.key_count(), 0);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_u02_unavailable_probe_preserves_draft_and_can_retry() {
    let mut f = Fixture::new().await;
    f.verifier.outcome.store(2, Ordering::SeqCst);
    let mut screen = connect_step(f.client(), &f.paths).await;
    let effects = verify(&mut screen);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().error(), Some(SetupFailure::Unavailable));
    assert_eq!(screen.model().draft().accounts, ["reader@example.test"]);
    assert_eq!(f.key_count(), 0);
    assert_eq!(f.text(), CONFIG);
    f.verifier.outcome.store(0, Ordering::SeqCst);
    let effects = verify(&mut screen);
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.model().key_ready());
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 2);
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.key_count(), 0);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_c04_restart_requires_consent_to_reuse_saved_key() {
    let mut f = Fixture::new().await;
    complete(f.client(), &f.paths).await;
    let saved = f.config().split_inboxes.setup.unwrap();
    enabled(f.client(), false).await;
    f.restart().await;
    let before = f.verifier.calls.load(Ordering::SeqCst);
    let mut screen = open(f.client(), &f.paths, SplitSetupMode::Initial).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert!(screen.model().draft().accounts.is_empty());
    assert!(!f.config().split_inboxes.enabled);
    assert_eq!(f.config().split_inboxes.setup.as_ref(), Some(&saved));
    assert!(activate(&mut screen, Focus::Account(0)).is_empty());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Connect);
    let effects = activate(&mut screen, Focus::Reuse);
    assert!(matches!(&effects[0].request, SetupRequest::Verify(r) if r.api_key.is_none()));
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.model().key_ready());
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), before);
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    let effects = activate(&mut screen, Focus::Primary);
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.model().completed());
    assert!(f.config().split_inboxes.enabled);
    cancel_missing_key_repair(&f).await;
    f.stop().await;
}

async fn cancel_missing_key_repair(f: &Fixture) {
    let saved = f.config().split_inboxes.setup.unwrap();
    FileJevKeyStore::new(&f.paths.data_dir)
        .delete(&saved.credential_ref)
        .unwrap();
    let unchanged = f.text();
    let mut screen = open(f.client(), &f.paths, SplitSetupMode::Repair).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert!(screen.model().draft().accounts.is_empty());
    assert!(activate(&mut screen, Focus::Account(0)).is_empty());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Connect);
    assert!(!screen.model().can_reuse_key());
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.text(), unchanged);
    assert_eq!(f.config().split_inboxes.setup.as_ref(), Some(&saved));
}

#[tokio::test]
async fn split_setup_ipc_c04_disabled_settings_can_revoke_all_account_consent() {
    let mut f = Fixture::new().await;
    complete(f.client(), &f.paths).await;
    enabled(f.client(), false).await;
    let saved = f.config().split_inboxes.setup.unwrap();
    let before = f.verifier.calls.load(Ordering::SeqCst);
    let mut screen = open(f.client(), &f.paths, SplitSetupMode::Settings).await;
    assert_eq!(
        screen.model().draft().accounts,
        f.config().split_inboxes.accounts
    );
    assert!(activate(&mut screen, Focus::Account(0)).is_empty());
    assert!(screen.model().draft().accounts.is_empty());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Review);
    let effects = activate(&mut screen, Focus::Primary);
    drive(&mut screen, f.client(), effects).await;
    assert!(screen.model().completed());
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), before);
    let config = f.config().split_inboxes;
    assert!(!config.enabled);
    assert_eq!(screen.controls(), [Focus::Read]);
    let text = crate::tui::test_util::snapshot(80, 24, |frame| {
        screen.render(frame, &Default::default(), rail_core::config::Icons::Ascii)
    });
    assert!(text.contains("Settings saved. Split inboxes are disabled."));
    assert!(config.accounts.is_empty());
    assert_eq!(config.setup.as_ref(), Some(&saved));
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_c03_foreign_connection_cannot_verify_commit_or_cancel() {
    let mut f = Fixture::new().await;
    let mut screen = connect_step(f.client(), &f.paths).await;
    let effect = verify(&mut screen).pop().unwrap();
    let SetupRequest::Verify(request) = &effect.request else {
        panic!("verify effect");
    };
    let session_id = request.session_id;
    let other = f.connect().await;
    assert!(other.call::<op::SplitSetupVerify>(request).await.is_err());
    assert!(
        other
            .call::<op::SplitSetupCommit>(&SplitSetupCommitRequest {
                session_id,
                accounts: vec!["reader@example.test".into()],
                daily_request_limit: 100,
                consent_version: 1,
                enable: true,
                expected_revision: f.list().await.revision,
            })
            .await
            .is_err()
    );
    assert!(
        other
            .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest { session_id })
            .await
            .is_err()
    );
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.text(), CONFIG);
    assert_eq!(f.key_count(), 0);
    drive(&mut screen, f.client(), vec![effect]).await;
    assert!(screen.model().key_ready());
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.key_count(), 0);
    drop(other);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_c03_cancel_before_begin_delivery_cleans_late_session() {
    let mut f = Fixture::new().await;
    let response = enabled(f.client(), true).await;
    let mut screen = JevSetupScreen::new(
        SetupWizard::from_enable(&response).unwrap(),
        f.paths.clone(),
    );
    let begin = screen.start().pop().unwrap();
    let response = execute(f.client(), begin).await;
    assert!(activate(&mut screen, Focus::Cancel).is_empty());
    let effects = screen.apply(response);
    assert_eq!(effects.len(), 1);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().step(), SetupStep::Closed);
    assert_eq!(f.text(), CONFIG);
    assert_eq!(f.key_count(), 0);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_u02_escape_during_save_waits_for_authoritative_success() {
    let mut f = Fixture::new().await;
    let mut screen = review(f.client(), &f.paths).await;
    f.gate().armed.store(true, Ordering::SeqCst);
    let effect = activate(&mut screen, Focus::Primary).pop().unwrap();
    let client = f.client().clone();
    let pending = tokio::spawn(async move { execute(&client, effect).await });
    tokio::time::timeout(Duration::from_secs(5), f.gate().reached.notified())
        .await
        .unwrap();
    assert!(screen.handle_key(key(KeyCode::Esc)).is_empty());
    assert!(!pending.is_finished());
    assert!(!screen.model().completed());
    assert_eq!(f.text(), CONFIG);
    f.gate().release.notify_one();
    assert!(screen.apply(pending.await.unwrap()).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Closed);
    assert!(screen.model().completed());
    assert!(f.config().split_inboxes.enabled);
    f.stop().await;
}

async fn lose_saved_reply(f: &Fixture, escape: bool) -> JevSetupScreen {
    let mut bridge = f.cuttable().await;
    let mut screen = review(&bridge.client, &f.paths).await;
    let effect = activate(&mut screen, Focus::Primary).pop().unwrap();
    let client = bridge.client.clone();
    let pending = tokio::spawn(async move { execute(&client, effect).await });
    tokio::time::timeout(Duration::from_secs(5), bridge.committed.notified())
        .await
        .unwrap();
    assert!(
        !pending.is_finished(),
        "successful wire response has not reached client"
    );
    assert!(f.config().split_inboxes.enabled);
    let record = f.config().split_inboxes.setup.unwrap();
    assert!(
        FileJevKeyStore::new(&f.paths.data_dir)
            .get(&record.credential_ref)
            .unwrap()
            .is_some()
    );
    if escape {
        assert!(screen.handle_key(key(KeyCode::Esc)).is_empty());
    }
    bridge.cut().await;
    let event = pending.await.unwrap();
    assert!(screen.apply(event).is_empty());
    assert_eq!(screen.model().error(), Some(SetupFailure::CommitUnknown));
    assert!(!screen.model().completed());
    assert!(screen.key_input.value().is_empty());
    screen
}

#[tokio::test]
async fn split_setup_ipc_u02_lost_saved_reply_reloads_actual_record_before_retry() {
    let mut f = Fixture::new().await;
    let mut screen = lose_saved_reply(&f, false).await;
    let saved = f.config().split_inboxes.setup.unwrap();
    let effects = activate(&mut screen, Focus::Retry);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().mode(), SplitSetupMode::Settings);
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert!(screen.model().can_reuse_key());
    assert!(!screen.model().key_ready());
    assert_eq!(f.config().split_inboxes.setup.as_ref(), Some(&saved));
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(f.key_count(), 1);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_u02_escape_with_lost_saved_reply_keeps_unknown_status() {
    let mut f = Fixture::new().await;
    let screen = lose_saved_reply(&f, true).await;
    assert_eq!(screen.model().step(), SetupStep::Closed);
    assert_eq!(screen.model().error(), Some(SetupFailure::CommitUnknown));
    assert!(f.config().split_inboxes.setup.is_some());
    assert_eq!(f.key_count(), 1);
    f.stop().await;
}

#[tokio::test]
async fn split_setup_ipc_u02_definitive_session_rejection_is_not_commit_unknown() {
    let mut f = Fixture::new().await;
    let mut screen = review(f.client(), &f.paths).await;
    let effect = activate(&mut screen, Focus::Primary).pop().unwrap();
    let SetupRequest::Commit(request) = &effect.request else {
        panic!("commit effect");
    };
    let cancelled = f
        .client()
        .call::<op::SplitSetupCancel>(&SplitSetupCancelRequest {
            session_id: request.session_id,
        })
        .await
        .unwrap();
    assert!(cancelled.cancelled);
    drive(&mut screen, f.client(), vec![effect]).await;
    assert!(screen.model().error().is_some());
    assert_ne!(screen.model().error(), Some(SetupFailure::CommitUnknown));
    assert!(!screen.model().completed());
    assert!(!screen.model().key_ready());
    assert_eq!(f.text(), CONFIG);
    assert_eq!(f.key_count(), 0);
    let effects = activate(&mut screen, Focus::Retry);
    drive(&mut screen, f.client(), effects).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    let effects = activate(&mut screen, Focus::Cancel);
    drive(&mut screen, f.client(), effects).await;
    f.stop().await;
}
