//! Real local IPC, registry, config reconciliation, scheduler and writer in a private tree.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rail_core::config::splits::{self as config_splits, SplitEdit};
use rail_core::config::{FieldKeys, SecretsBackend};
use rail_core::daemon::{Connector, DaemonContext, ServeConfig, Server};
use rail_core::ops::splits::*;
use rail_core::ops::{OpError, Secret, op};
use rail_core::paths::Paths;
use rail_core::splits::{
    ConfigRevision, ResolutionKind, ResolutionSource, ThreadRef, hosted_consent,
};
use rail_core::store::{Store, splits};
use tokio::sync::{mpsc, oneshot};

use super::super::definition;
use super::controls::{Clock, Evaluation, Evaluator, Verifier};
use crate::tui::data::splits_link::{SplitCommand, SplitEffect, SplitReply, split_error_code};
use crate::tui::screens::mail::splits::{SplitUi, UiOutcome};

const CONFIG: &str = "# synthetic management IPC fixture\n[general]\nsecrets='file'\n[[accounts]]\nname='reader'\nkind='gmail'\naddress='reader@example.test'\nclient_id='synthetic'\n[[accounts]]\nname='other'\nkind='gmail'\naddress='other@example.test'\nclient_id='synthetic'\n";

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub paths: Paths,
    connector: Option<Connector>,
    evaluator: Arc<Evaluator>,
    calls: mpsc::UnboundedReceiver<Evaluation>,
    pending: VecDeque<Evaluation>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<Result<(), OpError>>>,
}

impl Fixture {
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        rail_core::paths::create_private_dir(&paths.config_dir).unwrap();
        rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
        seed(&Store::open(&paths.db_file()).unwrap());
        let revision = configure(&paths);
        let (evaluator, calls) = Evaluator::new();
        let mut fixture = Self {
            _dir: dir,
            paths,
            connector: None,
            evaluator,
            calls,
            pending: VecDeque::new(),
            stop: None,
            task: None,
        };
        fixture.start(true).await;
        fixture.onboard(revision).await;
        let completed = fixture.prepare_third_thread().await;
        let published = fixture.ready().await;
        assert_eq!(published.counts.unsorted, Some(3));
        assert!(
            published
                .counts
                .splits
                .values()
                .all(|count| *count == Some(0))
        );
        fixture.assert_completed_bootstrap(completed).await;
        fixture
    }

    async fn start(&mut self, allow_key_check: bool) {
        let context = DaemonContext::new(self.paths.clone(), Arc::new(|_, _| Ok(())))
            .unwrap()
            .with_token_url(Some("http://127.0.0.1:9/token".into()))
            .with_gmail_url(Some("http://127.0.0.1:9/gmail/".into()))
            .with_graph_url(Some("http://127.0.0.1:9/graph/".into()))
            .with_provider_factory(Arc::new(|_| {
                Err(OpError::internal("offline UI fixture provider"))
            }))
            .with_split_dependencies(
                self.evaluator.clone(),
                Arc::new(Clock),
                Arc::new(Verifier::new(allow_key_check)),
            );
        let server = Server::bind(context, ServeConfig::default()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        self.stop = Some(stop);
        self.task = Some(tokio::spawn(server.run_until(async {
            let _ = stopped.await;
        })));
        self.connector = Some(Connector::new(
            self.paths.clone(),
            Arc::new(|| Err(OpError::internal("unexpected fixture daemon spawn"))),
        ));
        self.connector().client().await.unwrap();
    }

    pub fn connector(&self) -> &Connector {
        self.connector.as_ref().unwrap()
    }

    async fn onboard(&self, revision: ConfigRevision) {
        let client = self.connector().client().await.unwrap();
        let session = client
            .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
                expected_revision: revision.clone(),
                mode: SplitSetupMode::Initial,
            })
            .await
            .unwrap()
            .session_id;
        let accounts = vec!["reader@example.test".into(), "other@example.test".into()];
        hosted_consent::confirm(&self.paths, session, &accounts).unwrap();
        let verified = client
            .call::<op::SplitSetupVerify>(&SplitSetupVerifyRequest {
                session_id: session,
                backend: SecretsBackend::File,
                api_key: Some(Secret::new("synthetic-ui-ipc-key")),
            })
            .await
            .unwrap();
        assert!(verified.key_ready);
        client
            .call::<op::SplitSetupCommit>(&SplitSetupCommitRequest {
                session_id: session,
                expected_revision: revision,
                accounts,
                daily_request_limit: 100,
                enable: true,
            })
            .await
            .unwrap();
        let granted: i64 = self
            .reader()
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM split_accounts WHERE account_id IN (1,2)
             AND consent_version=?1 AND payload_version=?2 AND approved_at>0",
                (
                    hosted_consent::CONSENT_VERSION,
                    hosted_consent::PAYLOAD_VERSION,
                ),
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(granted, 2);
    }

    async fn prepare_third_thread(&mut self) -> i64 {
        let first = self.receive_evaluation().await;
        let second = self.receive_evaluation().await;
        let admitted = [first.thread_id(), second.thread_id()];
        assert_eq!(self.prepared_count(), 2);
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 2);
        first.succeed(0.5);
        self.pending.push_back(second);
        let third = self.receive_evaluation().await;
        assert!(!admitted.contains(&third.thread_id()));
        assert_eq!(self.prepared_count(), 3);
        self.pending.push_back(third);
        admitted[0]
    }

    async fn assert_completed_bootstrap(&self, completed: i64) {
        let persisted: i64 = self
            .reader()
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM split_predictions p
             JOIN split_thread_state t USING(thread_id)
             JOIN split_definitions d ON d.id=p.split_id
             WHERE p.thread_id=?1 AND p.probability=0.5 AND p.input_hash=t.input_hash
             AND p.question_hash=d.question_hash",
                [completed],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(persisted, 2);
        let rules = self.rules(completed).await;
        assert_eq!(rules.resolutions.len(), 2);
        for resolution in rules.resolutions.values() {
            assert_eq!(resolution.kind, ResolutionKind::Uncertain);
            assert_eq!(resolution.source, ResolutionSource::Model);
            assert_eq!(resolution.probability, Some(0.5));
            assert!(!resolution.removal_safe);
        }
        assert_eq!(self.pending.len(), 2);
        assert!(
            self.pending
                .iter()
                .all(|call| call.thread_id() != completed)
        );
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 2);
    }

    fn prepared_count(&self) -> i64 {
        self.reader()
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM split_thread_state WHERE input_hash IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub fn reader(&self) -> Store {
        Store::open_reader(&self.paths.db_file()).unwrap()
    }

    pub fn thread(&self, id: i64) -> ThreadRef {
        splits::thread_ref(self.reader().conn(), id)
            .unwrap()
            .unwrap()
    }

    pub async fn call(&self, command: SplitCommand) -> SplitReply {
        SplitEffect { ticket: 0, command }
            .execute(self.connector())
            .await
            .1
            .unwrap()
    }

    pub async fn list(&self) -> SplitListResponse {
        let SplitReply::List(list) = self
            .call(SplitCommand::List(SplitListRequest::default()))
            .await
        else {
            panic!("typed split list response")
        };
        list
    }

    pub async fn ready(&self) -> SplitListResponse {
        let mut observed = (0, false, 0);
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let list = self.list().await;
                let prepared = self.prepared_count();
                let counts_ready = list.counts.splits.values().all(Option::is_some);
                observed = (
                    prepared,
                    counts_ready,
                    self.evaluator.active.load(Ordering::SeqCst),
                );
                if list.feature_state == SplitFeatureState::Ready && counts_ready {
                    return list;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        result.unwrap_or_else(|error| {
            panic!("bounded preparation: {error:?}; (prepared, counts_ready, active)={observed:?}")
        })
    }

    pub async fn ui(&self) -> SplitUi {
        SplitUi::new(self.list().await, FieldKeys::Readline)
    }

    pub async fn rules(&self, thread_id: i64) -> SplitRulesListResponse {
        let SplitReply::Rules(rules) = self
            .call(SplitCommand::Rules(SplitRulesListRequest {
                thread: self.thread(thread_id),
                include_question_versions: true,
            }))
            .await
        else {
            panic!("typed routing rules response")
        };
        rules
    }

    pub async fn finish(&self, ui: &mut SplitUi, effect: SplitEffect) -> UiOutcome {
        let (ticket, result) = effect.execute(self.connector()).await;
        ui.finish(
            ticket,
            result.map_err(|error| split_error_code(&error).expect("semantic split error")),
        )
    }

    pub async fn evaluation(&mut self) -> Evaluation {
        if let Some(evaluation) = self.pending.pop_front() {
            return evaluation;
        }
        self.receive_evaluation().await
    }

    async fn receive_evaluation(&mut self) -> Evaluation {
        tokio::time::timeout(Duration::from_secs(5), self.calls.recv())
            .await
            .unwrap()
            .expect("production scheduler reached external evaluator")
    }

    pub async fn predictions(&self, thread_id: i64) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let count: i64 = self.reader().conn().query_row(
                    "SELECT COUNT(*) FROM split_predictions WHERE thread_id=?1 AND probability=0.9",
                    [thread_id], |row| row.get(0),
                ).unwrap();
                if count == 2 {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual writer persisted both evaluator answers")
    }

    pub fn manual_state(&self) -> (i64, i64, i64) {
        self.reader().conn().query_row(
            "SELECT (SELECT COUNT(*) FROM split_rules), (SELECT COUNT(*) FROM split_undo), next_rule_revision FROM split_runtime",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap()
    }

    pub async fn stop(&mut self) {
        self.connector.take();
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.task.take().unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 0);
        self.pending.clear();
        while self.calls.try_recv().is_ok() {}
    }

    pub async fn restart(&mut self) {
        self.stop().await;
        self.start(false).await;
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn configure(paths: &Paths) -> ConfigRevision {
    std::fs::write(paths.config_file(), CONFIG).unwrap();
    let mut revision = ConfigRevision::from_bytes(CONFIG.as_bytes());
    for definition in [definition(1, "Billing"), definition(2, "Needs reply")] {
        revision = config_splits::commit(
            &paths.config_file(),
            &revision,
            &SplitEdit::Put {
                create: true,
                definition,
            },
        )
        .unwrap();
    }
    revision
}

fn seed(store: &Store) {
    store
        .conn()
        .execute_batch(
            r#"
        INSERT INTO accounts(id,name,kind,address) VALUES
          (1,'reader','gmail','reader@example.test'),(2,'other','gmail','other@example.test');
        INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES
          (1,1,'inbox','Inbox','inbox'),(2,2,'inbox','Inbox','inbox');
        INSERT INTO threads(id,account_id,remote_id) VALUES
          (1,1,'shared-remote'),(2,1,'second-remote'),(3,2,'shared-remote');
        INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
          subject,date,internal_date,snippet,body_text,body_fetched_at)
        SELECT id,account_id,id,'ui-message-'||id,
          '[{"address":"sender@example.test","name":"Sender"}]',
          '[{"address":"reader@example.test"}]','ui-ipc-'||id,
          1700000000+id,(1700000000+id)*1000,'synthetic snippet',
          CASE WHEN id=2 THEN NULL ELSE 'synthetic body' END,
          CASE WHEN id=2 THEN NULL ELSE 1 END FROM threads;
        INSERT INTO message_folders(message_id,folder_id) VALUES (1,1),(2,1),(3,2);
    "#,
        )
        .unwrap();
}
