use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;
use crate::daemon::splits_runtime::{activation::stop_running, read_config, snapshot};
use crate::provider::{Body, mock};
use crate::splits::jev::JevErrorKind;
use crate::splits::service::SystemClock;
use crate::splits::{CredentialRef, SplitId};
use crate::store::Store;
use crate::sync::batch::Batch;
use crate::test_support::daemon_context;

struct CountCalls(AtomicUsize);

#[async_trait]
impl SplitEvaluator for CountCalls {
    async fn evaluate(
        &self,
        _: &EvaluationRequest,
        _: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(JevError::new(JevErrorKind::Rejected))
    }
}

fn configure_mail(paths: &Paths) -> String {
    let credential = CredentialRef::new();
    let split = SplitId::new();
    let text = format!(
        "[[accounts]]\nname='a'\nkind='gmail'\naddress='alice@bücher.example'\nclient_id='synthetic'\n\
         [split_inboxes]\nenabled=true\naccounts=['alice@xn--bcher-kva.example']\n[split_inboxes.setup]\n\
         setup_version=1\ncredential_backend='file'\ncredential_ref='{credential}'\n\
         [[split_inboxes.splits]]\nid='{split}'\nname='Bills'\nquestion='Does this need payment?'\n"
    );
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    crate::paths::replace_private_atomic(&paths.config_file(), text.as_bytes()).unwrap();
    let config = config::load(&paths.config_file()).unwrap();
    hosted_consent::record_fixture_consent(paths, &config.split_inboxes).unwrap();
    let mut store = Store::open(&paths.db_file()).unwrap();
    let id = store.sync_accounts_from_config(&config).unwrap()[0];
    let now = crate::auth::unix_now();
    let mail = mock::envelope("invoice", "invoice", now * 1000);
    let mut batch = Batch::new(id);
    batch.folders = Some(mock::MockProvider::new().with(|mailbox| mailbox.folders.clone()));
    batch.bodies.push((
        mail.remote_id.clone(),
        Body {
            text: "Please pay".into(),
            ..Body::default()
        },
    ));
    batch.upserts.push(mail);
    store.apply(&batch, now).unwrap();
    text
}

async fn calls_after_reservation(disable: bool) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let text = configure_mail(&paths);
    let calls = Arc::new(CountCalls(AtomicUsize::new(0)));
    let (ctx, _) = daemon_context(&paths);
    let verifier = ctx.split_verifier().unwrap();
    let ctx = ctx.with_split_dependencies(calls.clone(), Arc::new(SystemClock), verifier);
    let active = ctx.splits.start(&ctx).await.unwrap();
    let (config, revision) = read_config(&ctx).await.unwrap();
    let scope = snapshot(&active.writer, &config, revision).await.unwrap();
    let (reserved, release) = active.service.pause_before_admission(0);
    let service = active.service.clone();
    let reconcile = tokio::spawn(async move {
        service
            .reconcile(scope, Some(JevApiKey::new("synthetic-key").unwrap()))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), reserved)
        .await
        .unwrap()
        .unwrap();
    if disable {
        let disabled = text.replace("enabled=true", "enabled=false");
        crate::paths::replace_private_atomic(&paths.config_file(), disabled.as_bytes()).unwrap();
    }
    release.send(()).unwrap();
    reconcile.await.unwrap().unwrap();
    active.service.wake().await.unwrap();
    stop_running(active).await.unwrap();
    calls.0.load(Ordering::SeqCst)
}

#[tokio::test]
async fn disabling_after_reservation_blocks_the_first_provider_poll_before_any_config_tick() {
    assert_eq!(calls_after_reservation(false).await, 1);
    assert_eq!(calls_after_reservation(true).await, 0);
}

#[test]
fn outbound_consent_compares_canonical_addresses_within_the_selected_account() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let revision = ConfigRevision::from_bytes(configure_mail(&paths).as_bytes());
    let evaluator = HostedEvaluator {
        paths,
        inner: Arc::new(CountCalls(AtomicUsize::new(0))),
    };
    assert!(
        evaluator
            .allows_dispatch(&revision, "alice@bücher.example")
            .unwrap()
    );
    assert!(
        !evaluator
            .allows_dispatch(&revision, "other@bücher.example")
            .unwrap()
    );
}
