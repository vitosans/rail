use super::*;

const UNICODE: &str = "alice@bücher.example";
const ASCII: &str = "alice@xn--bcher-kva.example";

#[tokio::test]
async fn split_setup_accepts_only_the_approved_internationalized_account() {
    let f = Fixture::with_config(&CONFIG.replace("owner@example.test", UNICODE)).await;
    let begun = f.begin(SplitSetupMode::Initial).await;
    let accounts = begun.current_nonsecret_settings.available_accounts;
    assert_eq!(accounts[0].address, ASCII);
    let id = begun.session_id;
    hosted_consent::confirm(&f.paths, id, &[UNICODE.into()]).unwrap();
    assert!(f.verify(id, Some(KEY)).await.key_ready);
    let mut commit = f.commit_request(id);
    commit.accounts = vec!["second@example.test".into()];
    assert!(
        f.client()
            .call::<op::SplitSetupCommit>(&commit)
            .await
            .is_err()
    );
    commit.accounts = vec![UNICODE.into()];
    f.client()
        .call::<op::SplitSetupCommit>(&commit)
        .await
        .unwrap();
    let settings = f.config().split_inboxes;
    assert_eq!(settings.accounts, [ASCII]);
    assert!(hosted_consent::covers(&f.paths, &settings).unwrap());
}

#[tokio::test]
async fn split_setup_rejects_colliding_internationalized_aliases_before_key_verification() {
    let config = CONFIG
        .replace("owner@example.test", UNICODE)
        .replace("second@example.test", ASCII);
    let f = Fixture::with_config(&config).await;
    let begun = f.begin(SplitSetupMode::Initial).await;
    assert!(
        begun
            .current_nonsecret_settings
            .available_accounts
            .is_empty()
    );
    let id = begun.session_id;
    hosted_consent::confirm(&f.paths, id, &[ASCII.into()]).unwrap();
    let denied = f
        .client()
        .call::<op::SplitSetupVerify>(&verify_request(id, Some(KEY)))
        .await
        .unwrap_err();
    assert_eq!(denied.detail.unwrap().get(), "setup_required");
    assert_eq!(f.verifier.calls.load(Ordering::SeqCst), 0);
    assert!(f.keys().is_empty());
}
