use std::sync::Arc;
use std::time::Duration;

use super::TestDaemon;
use crate::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use crate::daemon::DaemonClient;
use crate::ops::{op, splits::*};
use crate::paths::Paths;
use crate::splits::{
    ConfigRevision, CredentialRef, EvaluationRequest, SplitId, ValidatedBatch,
    jev::JevError,
    service::{SplitEvaluator, SystemClock},
};
use crate::store::{Store, splits};
use crate::test_support::{daemon_context, mock_factory};

struct HeldEvaluator;

#[async_trait::async_trait]
impl SplitEvaluator for HeldEvaluator {
    async fn evaluate(
        &self,
        _: &EvaluationRequest,
        _: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError> {
        std::future::pending().await
    }
}

fn fixture(paths: &Paths) -> (SplitId, crate::provider::mock::MockProvider) {
    crate::paths::create_private_dir(&paths.config_dir).unwrap();
    let key = CredentialRef::new();
    FileJevKeyStore::new(&paths.data_dir)
        .put(&key, &JevApiKey::new("local-fixture-key").unwrap())
        .unwrap();
    let split = SplitId::new();
    let text = format!(
        "{}\n[split_inboxes]\nenabled=true\naccounts=['owner@example.test']\n\
        [split_inboxes.setup]\nsetup_version=1\nconsent_version=1\ncredential_backend='file'\ncredential_ref='{key}'\n\
        [[split_inboxes.splits]]\nid='{split}'\nname='Incidents'\nquestion='Active operational incidents'\n",
        super::CONFIG
    );
    std::fs::write(paths.config_file(), text).unwrap();
    let config = crate::config::load(&paths.config_file()).unwrap();
    crate::splits::hosted_consent::record_fixture_consent(paths, &config.split_inboxes).unwrap();
    let provider = crate::provider::mock::MockProvider::new();
    let mut store = Store::open(&paths.db_file()).unwrap();
    store.install_split_schema_for_test().unwrap();
    let account = store.sync_accounts_from_config(&config).unwrap()[0];
    let now = crate::auth::unix_now();
    let mut batch = crate::sync::batch::Batch::new(account);
    batch.folders = Some(provider.with(|mailbox| mailbox.folders.clone()));
    for id in ["example", "arrival"] {
        let mail = crate::provider::mock::envelope(id, id, (now - 30) * 1000);
        provider.seed(mail.clone());
        batch.upserts.push(mail);
    }
    store.apply(&batch, now).unwrap();
    store.conn().execute("UPDATE messages SET subject='Database service outage',body_text=
        'Production checkout is unavailable. Customers cannot place orders. Page the engineer now.',body_fetched_at=?1",
        [now]).unwrap();
    crate::store::mark_split_fixture_bodies(store.conn()).unwrap();
    (split, provider)
}

async fn start_held(paths: &Paths, provider: &crate::provider::mock::MockProvider) -> TestDaemon {
    let (ctx, _) = daemon_context(paths);
    let verifier = ctx.split_verifier().unwrap();
    let ctx = ctx
        .with_provider_factory(mock_factory(provider))
        .with_split_dependencies(Arc::new(HeldEvaluator), Arc::new(SystemClock), verifier);
    TestDaemon::start(ctx).await
}

fn selected(reader: &Store, revision: &ConfigRevision, name: &str) -> SplitTeachReadRequest {
    let id = reader
        .conn()
        .query_row("SELECT id FROM threads WHERE remote_id=?1", [name], |r| {
            r.get(0)
        })
        .unwrap();
    SplitTeachReadRequest {
        thread: splits::thread_ref(reader.conn(), id).unwrap().unwrap(),
        expected_revision: revision.clone(),
    }
}

async fn reject_practice_suggestion(
    client: &DaemonClient,
    split: SplitId,
    example: &SplitTeachReadRequest,
) {
    let read = client.call::<op::SplitTeachRead>(example).await.unwrap();
    let proposal = read.proposals[&split].clone();
    assert_eq!(proposal.source, SplitTeachProposalSource::Practice);
    let req = SplitTeachFeedbackRequest {
        thread: read.thread,
        split_id: split,
        expected_revision: example.expected_revision.clone(),
        expected_rules_revision: read.rules.rules_revision,
        expected_epoch: read.epoch,
        proposal,
        feedback: SplitTeachFeedback::Reject,
    };
    let saved = client.call::<op::SplitTeachFeedback>(&req).await.unwrap();
    assert!(saved.selected_outcomes[0].requested_effect_applied);
    assert!(client.call::<op::SplitTeachFeedback>(&req).await.is_err());
}

async fn assert_learned_suggestion(
    client: &DaemonClient,
    split: SplitId,
    next: &SplitTeachReadRequest,
) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let read = client.call::<op::SplitTeachRead>(next).await.unwrap();
            if read.proposals[&split].model_version > 0 {
                assert_eq!(
                    read.proposals[&split].source,
                    SplitTeachProposalSource::Learned
                );
                assert_eq!(read.proposals[&split].action, SplitTeachAction::Include);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a background reward snapshot publishes with the provider held");
}

async fn assert_training_device(client: &DaemonClient) {
    let job = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let info = client
                .call::<op::DaemonInfoOp>(&Default::default())
                .await
                .unwrap();
            if let Some(job) = info.last_split_training {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the daemon reports the device that produced the published model");
    assert_eq!(job.signed_examples, 1);
    assert_eq!(job.backend, "cpu");
    assert!(job.device_name.is_none());
    assert!(job.fallback_reason.is_none());
}

#[tokio::test]
async fn daemon_socket_feedback_trains_locally_while_jev_is_held_and_rejects_replay() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let (split, provider) = fixture(&paths);
    let daemon = start_held(&paths, &provider).await;
    let client = daemon.connect().await;
    let listed = super::teach::published(&client).await;
    let reader = Store::open_reader(&paths.db_file()).unwrap();
    let example = selected(&reader, &listed.revision, "example");
    reject_practice_suggestion(&client, split, &example).await;
    let arrival = selected(&reader, &listed.revision, "arrival");
    assert_learned_suggestion(&client, split, &arrival).await;
    assert_training_device(&client).await;
    daemon.stop().await;
}

#[path = "split_reward_bulk_tests.rs"]
mod bulk;
