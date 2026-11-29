use super::*;
use crate::config::splits::{SetupSettings, SplitEdit};
use crate::splits::CredentialRef;

fn saved_disabled(f: &Fixture) -> SplitSetupRecord {
    let record = SplitSetupRecord {
        setup_version: 1,
        consent_version: hosted_consent::PAYLOAD_VERSION,
        credential_backend: SecretsBackend::File,
        credential_ref: CredentialRef::new(),
    };
    let edit = SplitEdit::Setup {
        record: record.clone(),
        settings: SetupSettings {
            accounts: vec!["owner@example.test".into()],
            daily_request_limit: 100,
            enable: false,
        },
    };
    crate::config::splits::commit(&f.paths.config_file(), &f.revision(), &edit).unwrap();
    record
}

fn offline_request(f: &Fixture, id: SetupSessionId, accounts: &[&str]) -> SplitSetupCommitRequest {
    SplitSetupCommitRequest {
        enable: false,
        accounts: accounts
            .iter()
            .map(|account| (*account).to_owned())
            .collect(),
        daily_request_limit: 19,
        ..f.commit_request(id)
    }
}

#[tokio::test]
async fn disabled_settings_save_without_a_key_or_verification_and_revoke_old_grant() {
    let f = Fixture::new().await;
    let record = saved_disabled(&f);
    let mut original = f.config().split_inboxes;
    original.enabled = true;
    hosted_consent::record_fixture_consent(&f.paths, &original).unwrap();
    assert!(hosted_consent::covers(&f.paths, &original).unwrap());
    for accounts in [vec!["second@example.test"], vec![]] {
        let begun = f.begin(SplitSetupMode::Settings).await;
        assert_eq!(
            begun.current_nonsecret_settings.credential_state,
            SplitCredentialState::Unavailable
        );
        let request = offline_request(&f, begun.session_id, &accounts);
        let saved = f
            .client()
            .call::<op::SplitSetupCommit>(&request)
            .await
            .unwrap();
        let split = f.config().split_inboxes;
        assert_eq!(saved.revision, f.revision());
        assert!(!split.enabled);
        assert_eq!(split.accounts, accounts);
        assert_eq!(split.daily_request_limit, 19);
        assert_eq!(split.setup.as_ref(), Some(&record));
        assert!(!hosted_consent::covers(&f.paths, &original).unwrap());
    }
    assert!(f.keys().is_empty());
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabled_preferences_can_preserve_an_older_disclosure_without_renewing_it() {
    let f = Fixture::new().await;
    let mut previous = saved_disabled(&f);
    previous.consent_version = hosted_consent::PAYLOAD_VERSION - 1;
    let mut doc: toml_edit::DocumentMut = f.text().parse().unwrap();
    doc["split_inboxes"]["setup"]["consent_version"] =
        toml_edit::value(i64::from(previous.consent_version));
    std::fs::write(f.paths.config_file(), doc.to_string()).unwrap();
    let id = f.begin(SplitSetupMode::Settings).await.session_id;
    f.client()
        .call::<op::SplitSetupCommit>(&offline_request(&f, id, &["second@example.test"]))
        .await
        .unwrap();
    let mut split = f.config().split_inboxes;
    assert_eq!(split.setup.as_ref(), Some(&previous));
    assert!(!split.enabled);
    split.enabled = true;
    assert!(!hosted_consent::covers(&f.paths, &split).unwrap());
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabled_settings_reject_foreign_callers_and_stale_revisions() {
    let f = Fixture::new().await;
    saved_disabled(&f);
    let id = f.begin(SplitSetupMode::Settings).await.session_id;
    let request = offline_request(&f, id, &[]);
    let before = f.text();
    let other = connect(&f.paths).await;
    let foreign = other
        .call::<op::SplitSetupCommit>(&request)
        .await
        .unwrap_err();
    assert_eq!(foreign.detail.unwrap().get(), "not_found");
    assert_eq!(f.text(), before);
    let edited = format!("# concurrent settings edit\n{before}");
    std::fs::write(f.paths.config_file(), &edited).unwrap();
    let stale = f
        .client()
        .call::<op::SplitSetupCommit>(&request)
        .await
        .unwrap_err();
    assert_eq!(stale.detail.unwrap().get(), "conflict");
    assert_eq!(f.text(), edited);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_disabled_settings_session_or_repair_cannot_enable_without_new_approval() {
    let f = Fixture::new().await;
    saved_disabled(&f);
    let before = f.text();
    for mode in [
        SplitSetupMode::Settings,
        SplitSetupMode::Initial,
        SplitSetupMode::Repair,
    ] {
        let id = f.begin(mode).await.session_id;
        assert!(
            f.client()
                .call::<op::SplitSetupCommit>(&f.commit_request(id))
                .await
                .is_err()
        );
        if mode != SplitSetupMode::Settings {
            assert_eq!(
                lock(&f.sessions.rows).get(&id).unwrap().mode,
                SplitSetupMode::Repair
            );
            assert!(
                f.client()
                    .call::<op::SplitSetupCommit>(&offline_request(&f, id, &[]))
                    .await
                    .is_err()
            );
        }
    }
    assert_eq!(f.text(), before);
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unchanged_offline_save_invalidates_another_sessions_previous_approval() {
    let f = Fixture::new().await;
    f.configured().await;
    crate::config::splits::commit(
        &f.paths.config_file(),
        &f.revision(),
        &SplitEdit::SetEnabled(false),
    )
    .unwrap();
    let repair = f.begin_approved(SplitSetupMode::Repair).await.session_id;
    assert!(f.verify(repair, None).await.key_ready);
    let reenable = f.commit_request(repair);
    let settings = f.begin(SplitSetupMode::Settings).await.session_id;
    let save = SplitSetupCommitRequest {
        enable: false,
        ..f.commit_request(settings)
    };
    let saved = f
        .client()
        .call::<op::SplitSetupCommit>(&save)
        .await
        .unwrap();
    assert_eq!(saved.revision, reenable.expected_revision);
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&reenable)
            .await
            .is_err()
    );
    assert!(!f.config().split_inboxes.enabled);
    assert_eq!(f.keys().len(), 1);
}

#[tokio::test]
async fn failed_disabled_settings_save_discards_a_replacement_and_keeps_the_original_key() {
    let f = Fixture::new().await;
    let existing = f.configured().await;
    crate::config::splits::commit(
        &f.paths.config_file(),
        &f.revision(),
        &SplitEdit::SetEnabled(false),
    )
    .unwrap();
    let id = f.begin_approved(SplitSetupMode::Settings).await.session_id;
    assert!(
        f.verify(id, Some("synthetic-pending-replacement"))
            .await
            .key_ready
    );
    assert_eq!(f.keys().len(), 2);
    let request = offline_request(&f, id, &[]);
    f.save_gate.armed.store(true, Ordering::SeqCst);
    let client = f.client().clone();
    let save = tokio::spawn(async move { client.call::<op::SplitSetupCommit>(&request).await });
    tokio::time::timeout(Duration::from_secs(5), f.save_gate.reached.notified())
        .await
        .unwrap();
    let edited = format!("# concurrent budget update\n{}", f.text());
    std::fs::write(f.paths.config_file(), &edited).unwrap();
    f.save_gate.release.notify_one();
    assert_eq!(
        save.await.unwrap().unwrap_err().detail.unwrap().get(),
        "conflict"
    );
    assert_eq!(f.text(), edited);
    assert_eq!(f.keys().len(), 1);
    let saved_key = FileJevKeyStore::new(&f.paths.data_dir)
        .get(&existing.credential_ref)
        .unwrap()
        .unwrap();
    assert_eq!(saved_key.expose(), KEY);
}
