use super::*;

async fn rotation(f: &Fixture) -> SplitSetupCommitRequest {
    let id = f.begin_approved(SplitSetupMode::Repair).await.session_id;
    assert!(f.verify(id, Some("synthetic-replacement")).await.key_ready);
    assert_eq!(f.keys().len(), 2);
    let mut request = f.commit_request(id);
    request.daily_request_limit = 37;
    request
}

async fn assert_rotation_rejected(f: &Fixture, request: &SplitSetupCommitRequest) {
    let before = f.text();
    let previous = f.config().split_inboxes.setup.unwrap().credential_ref;
    let error = f
        .client()
        .call::<op::SplitSetupCommit>(request)
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "storage_failed");
    assert!(f.text() == before, "a failed rotation changed config.toml");
    assert_eq!(f.keys().len(), 1);
    let key = FileJevKeyStore::new(&f.paths.data_dir)
        .get(&previous)
        .unwrap();
    assert!(key.is_some_and(|key| key.expose() == KEY));
}

#[tokio::test]
async fn split_setup_failed_grant_replacement_preserves_the_approved_key_and_settings() {
    let f = Fixture::new().await;
    f.configured().await;
    let request = rotation(&f).await;
    let grant = f.paths.data_dir.join("split-hosted-consent.json");
    let approved = std::fs::read(&grant).unwrap();
    // A private grant with multiple links cannot be replaced; the original stays in place.
    let alias = f.paths.data_dir.join("linked-grant");
    std::fs::hard_link(&grant, &alias).unwrap();
    assert_rotation_rejected(&f, &request).await;
    std::fs::remove_file(alias).unwrap();
    assert!(std::fs::read(grant).unwrap() == approved);
    assert!(hosted_consent::covers(&f.paths, &f.config().split_inboxes).unwrap());
}

#[tokio::test]
async fn split_setup_failed_enable_with_key_rotation_stays_disabled_across_restart() {
    let mut f = Fixture::new().await;
    f.configured().await;
    f.client()
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: false,
            expected_revision: f.revision(),
        })
        .await
        .unwrap();
    let request = rotation(&f).await;
    let grant = f.paths.data_dir.join("split-hosted-consent.json");
    std::fs::create_dir(&grant).unwrap();
    assert_rotation_rejected(&f, &request).await;
    std::fs::remove_dir(&grant).unwrap();

    let connector = Connector::new(f.paths.clone(), Arc::new(|| Ok(())));
    connector.stop(f.client.take().unwrap()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), &mut f.daemon)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (ctx, _) = daemon_context(&f.paths);
    f.daemon = start_daemon(ctx, ServeConfig::default()).await;
    let client = connector.connect().await.unwrap();
    let list = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    assert_eq!(list.feature_state, SplitFeatureState::Disabled);
    let status = client
        .call::<op::DaemonInfoOp>(&Default::default())
        .await
        .unwrap();
    assert!(status.hosted_accounts.is_empty());
    assert!(!grant.exists());
}

#[tokio::test]
async fn split_setup_old_payload_can_renew_its_existing_key_only_after_new_confirmation() {
    let f = Fixture::new().await;
    let previous = f.configured().await;
    let mut doc: toml_edit::DocumentMut = f.text().parse().unwrap();
    doc["split_inboxes"]["setup"]["consent_version"] =
        toml_edit::value(i64::from(hosted_consent::PAYLOAD_VERSION - 1));
    std::fs::write(f.paths.config_file(), doc.to_string()).unwrap();
    assert!(!hosted_consent::covers(&f.paths, &f.config().split_inboxes).unwrap());
    let id = f.begin(SplitSetupMode::Repair).await.session_id;
    let denied = f
        .client()
        .call::<op::SplitSetupVerify>(&verify_request(id, None))
        .await
        .unwrap_err();
    assert_eq!(denied.detail.unwrap().get(), "setup_required");
    hosted_consent::confirm(&f.paths, id, &["owner@example.test".into()]).unwrap();
    assert_eq!(
        f.verify(id, None).await.auth_status,
        SplitAuthStatus::Reused
    );
    f.client()
        .call::<op::SplitSetupCommit>(&f.commit_request(id))
        .await
        .unwrap();
    let split = f.config().split_inboxes;
    let record = split.setup.as_ref().unwrap();
    assert_eq!(record.credential_ref, previous.credential_ref);
    assert_eq!(record.consent_version, hosted_consent::PAYLOAD_VERSION);
    assert!(hosted_consent::covers(&f.paths, &split).unwrap());
    assert_eq!(f.keys().len(), 1);
}

#[tokio::test]
async fn split_setup_idempotent_disable_revokes_a_detached_save_before_its_write() {
    let f = Fixture::new().await;
    let disable = |expected_revision| SplitEnableRequest {
        enabled: false,
        expected_revision,
    };
    f.client()
        .call::<op::SplitEnable>(&disable(f.revision()))
        .await
        .unwrap();
    let revision = f.revision();
    let id = f.begin_approved(SplitSetupMode::Initial).await.session_id;
    f.verify(id, Some(KEY)).await;
    f.save_gate.armed.store(true, Ordering::SeqCst);
    let request = f.commit_request(id);
    let client = f.client().clone();
    let save = tokio::spawn(async move { client.call::<op::SplitSetupCommit>(&request).await });
    tokio::time::timeout(Duration::from_secs(5), f.save_gate.reached.notified())
        .await
        .unwrap();
    f.client()
        .call::<op::SplitEnable>(&disable(revision.clone()))
        .await
        .unwrap();
    assert_eq!(f.revision(), revision);
    f.save_gate.release.notify_one();
    let denied = save.await.unwrap().unwrap_err();
    assert_eq!(denied.detail.unwrap().get(), "setup_required");
    assert!(!f.config().split_inboxes.enabled);
    assert!(f.keys().is_empty());
    assert!(!hosted_consent::covers(&f.paths, &f.config().split_inboxes).unwrap());
}
