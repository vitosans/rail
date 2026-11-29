//! Actual local daemon and writer; only external providers, evaluator and verifier are replaced.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rail_core::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use rail_core::config::splits::{self as config_splits, SetupSettings, SplitEdit};
use rail_core::config::{self, SecretsBackend};
use rail_core::daemon::{
    Connector, DaemonClient, DaemonContext, ServeConfig, Server, SplitCredentialVerifier,
};
use rail_core::ops::splits::*;
use rail_core::ops::{OpError, op};
use rail_core::paths::Paths;
use rail_core::splits::jev::{JevError, JevErrorKind};
use rail_core::splits::{ConfigRevision, SplitSnapshot};
use rail_core::store::Store;
use tokio::sync::{mpsc, oneshot};

use super::g2_controlled::{Call, Clock, Evaluator, assert_empty, key};
use super::g2_fixture::NOW;

const CONFIG: &str = "# independent synthetic daemon fixture\n[general]\nsecrets='file'\n[[accounts]]\nname='reader'\nkind='gmail'\naddress='reader@example.test'\nclient_id='synthetic'\n[[accounts]]\nname='other'\nkind='gmail'\naddress='other@example.test'\nclient_id='synthetic'\n";

pub(super) struct Verification(oneshot::Sender<Result<(), JevError>>);

impl Verification {
    pub fn succeed(self) -> bool {
        self.0.send(Ok(())).is_ok()
    }

    pub fn fail(self, kind: JevErrorKind) -> bool {
        self.0.send(Err(JevError::new(kind))).is_ok()
    }
}

pub(super) struct Verifier {
    requests: mpsc::UnboundedSender<Verification>,
    pub started: AtomicUsize,
}

impl SplitCredentialVerifier for Verifier {
    fn verify<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _: &'life1 JevApiKey,
    ) -> Pin<Box<dyn Future<Output = Result<(), JevError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.started.fetch_add(1, Ordering::SeqCst);
            let (reply, result) = oneshot::channel();
            self.requests
                .send(Verification(reply))
                .map_err(|_| JevError::new(JevErrorKind::Transport))?;
            result
                .await
                .unwrap_or_else(|_| Err(JevError::new(JevErrorKind::Transport)))
        })
    }
}

struct Running {
    client: DaemonClient,
    stop: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<Result<(), OpError>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub paths: Paths,
    pub clock: Arc<Clock>,
    pub evaluator: Arc<Evaluator>,
    pub calls: mpsc::UnboundedReceiver<Call>,
    pub verifier: Arc<Verifier>,
    pub verifications: mpsc::UnboundedReceiver<Verification>,
    running: Option<Running>,
}

fn configure(paths: &Paths, snapshot: SplitSnapshot) {
    std::fs::write(paths.config_file(), CONFIG).unwrap();
    let mut revision = ConfigRevision::from_bytes(CONFIG.as_bytes());
    for definition in snapshot.definitions {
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
    let record = snapshot.setup.unwrap();
    FileJevKeyStore::new(&paths.data_dir)
        .put(&record.credential_ref, &key())
        .unwrap();
    config_splits::commit(
        &paths.config_file(),
        &revision,
        &SplitEdit::Setup {
            record,
            settings: SetupSettings {
                accounts: vec!["reader@example.test".into(), "other@example.test".into()],
                daily_request_limit: 100,
                enable: true,
            },
        },
    )
    .unwrap();
}

impl Fixture {
    pub fn assert_consented_accounts(&self, expected: &[i64]) {
        use rail_core::splits::hosted_consent::{CONSENT_VERSION, PAYLOAD_VERSION};

        let reader = self.reader();
        let mut grants = reader
            .conn()
            .prepare(
                "SELECT account_id,consent_version,payload_version,approved_at
                 FROM split_accounts ORDER BY account_id",
            )
            .unwrap();
        let mut rows = grants.query([]).unwrap();
        for expected_id in expected {
            let row = rows.next().unwrap().expect("account has durable consent");
            assert_eq!(row.get::<_, i64>(0).unwrap(), *expected_id);
            assert_eq!(row.get::<_, u32>(1).unwrap(), CONSENT_VERSION);
            assert_eq!(row.get::<_, u32>(2).unwrap(), PAYLOAD_VERSION);
            assert!(row.get::<_, i64>(3).unwrap() > 0);
        }
        assert!(rows.next().unwrap().is_none());
    }

    pub async fn new() -> Self {
        Self::with_prestart(|_, _| {}).await
    }

    pub async fn with_prestart(prepare: impl FnOnce(&Paths, &mut Store)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        rail_core::paths::create_private_dir(&paths.config_dir).unwrap();
        rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
        let mut store = Store::open(&paths.db_file()).unwrap();
        let snapshot = super::g1_fixture::seed(&store);
        store
            .conn()
            .execute("DELETE FROM threads WHERE id=3", [])
            .unwrap();
        configure(&paths, snapshot);
        prepare(&paths, &mut store);
        let configured = config::load(&paths.config_file()).unwrap();
        rail_core::splits::hosted_consent::record_fixture_consent(
            &paths,
            &configured.split_inboxes,
        )
        .unwrap();
        drop(store);
        let (evaluator, calls) = Evaluator::new();
        let (requests, verifications) = mpsc::unbounded_channel();
        let verifier = Arc::new(Verifier {
            requests,
            started: AtomicUsize::new(0),
        });
        let mut fixture = Self {
            _dir: dir,
            paths,
            clock: Clock::new(NOW),
            evaluator,
            calls,
            verifier,
            verifications,
            running: None,
        };
        fixture.start().await;
        fixture
    }

    async fn start(&mut self) {
        let context = DaemonContext::new(self.paths.clone(), Arc::new(|_, _| Ok(())))
            .unwrap()
            .with_token_url(Some("http://127.0.0.1:9/token".into()))
            .with_gmail_url(Some("http://127.0.0.1:9/gmail/".into()))
            .with_graph_url(Some("http://127.0.0.1:9/graph/".into()))
            .with_provider_factory(Arc::new(|_| {
                Err(OpError::internal("offline QA provider boundary"))
            }))
            .with_split_dependencies(
                self.evaluator.clone(),
                self.clock.clone(),
                self.verifier.clone(),
            );
        let server = Server::bind(context, ServeConfig::default()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(server.run_until(async {
            let _ = stopped.await;
        }));
        let client = self.connect().await;
        self.running = Some(Running {
            client,
            stop: Some(stop),
            task: Some(task),
        });
    }

    pub fn client(&self) -> &DaemonClient {
        &self.running.as_ref().unwrap().client
    }

    pub async fn connect(&self) -> DaemonClient {
        Connector::new(
            self.paths.clone(),
            Arc::new(|| Err(OpError::internal("unexpected daemon spawn"))),
        )
        .connect()
        .await
        .unwrap()
    }

    pub fn reader(&self) -> Store {
        Store::open_reader(&self.paths.db_file()).unwrap()
    }

    pub fn budget(&self) -> i64 {
        self.reader()
            .conn()
            .query_row(
                "SELECT COALESCE(SUM(requests_started),0) FROM split_budget",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub async fn list(&self) -> SplitListResponse {
        self.client()
            .call::<op::SplitList>(&SplitListRequest::default())
            .await
            .unwrap()
    }

    pub async fn published(&self) -> SplitListResponse {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let response = self.list().await;
                if response.definitions.len() == 2
                    && response.counts.splits.values().all(Option::is_some)
                {
                    return response;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("daemon publishes a bounded rebuild")
    }

    pub async fn set_enabled(&self, enabled: bool) -> SplitApplyState {
        let current = self.list().await;
        self.client()
            .call::<op::SplitEnable>(&SplitEnableRequest {
                enabled,
                expected_revision: current.revision,
            })
            .await
            .unwrap()
            .state
    }

    pub fn quiet(&mut self, starts: usize, budget: i64) {
        assert_empty(&mut self.calls);
        assert_eq!(self.evaluator.started.load(Ordering::SeqCst), starts);
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 0);
        assert_eq!(self.budget(), budget);
    }

    pub async fn repair_request(&self) -> SplitSetupCommitRequest {
        let current = self.list().await;
        let session = self
            .client()
            .call::<op::SplitSetupBegin>(&SplitSetupBeginRequest {
                mode: SplitSetupMode::Repair,
                expected_revision: current.revision.clone(),
            })
            .await
            .unwrap();
        let accounts = vec!["reader@example.test".into(), "other@example.test".into()];
        rail_core::splits::hosted_consent::confirm(&self.paths, session.session_id, &accounts)
            .unwrap();
        let verified = self
            .client()
            .call::<op::SplitSetupVerify>(&SplitSetupVerifyRequest {
                session_id: session.session_id,
                backend: SecretsBackend::File,
                api_key: None,
            })
            .await
            .unwrap();
        assert!(verified.key_ready);
        assert_eq!(verified.auth_status, SplitAuthStatus::Reused);
        SplitSetupCommitRequest {
            session_id: session.session_id,
            accounts,
            daily_request_limit: 100,
            enable: true,
            expected_revision: current.revision,
        }
    }

    pub async fn stop(&mut self) {
        let mut running = self.running.take().unwrap();
        running.stop.take().unwrap().send(()).unwrap();
        let task = running.task.take().unwrap();
        drop(running);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 0);
    }

    pub async fn restart(&mut self) {
        self.stop().await;
        self.start().await;
    }
}
