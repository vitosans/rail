//! Real daemon, socket, config writer and file credentials; only external calls are controlled.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use rail_core::auth::jev_key::JevApiKey;
use rail_core::config::{self, Config};
use rail_core::daemon::{
    Connector, DaemonClient, DaemonContext, SaveGate, ServeConfig, Server, SplitCredentialVerifier,
};
use rail_core::ops::splits::{SplitListRequest, SplitListResponse};
use rail_core::ops::{OpError, op};
use rail_core::paths::Paths;
use rail_core::splits::jev::{JevError, JevErrorKind};
use rail_core::splits::service::{SplitEvaluator, SystemClock};
use rail_core::splits::{EvaluationRequest, ValidatedBatch};
use rail_core::store::Store;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinHandle;

use crate::tui::screens::jev_setup_ipc_transport::CutConnection;

pub(super) const SECRET: &str = "synthetic-setup-ipc-secret-marker";
pub(super) const CONFIG: &str = "# setup IPC fixture\n[general]\nsecrets='file'\n[[accounts]]\nname='reader'\nkind='gmail'\naddress='reader@example.test'\nclient_id='synthetic'\n";

#[derive(Default)]
struct EvaluationBoundary {
    calls: AtomicUsize,
    auth_failure: bool,
}

impl SplitEvaluator for EvaluationBoundary {
    fn evaluate<'a, 'b, 'c, 'f>(
        &'a self,
        _: &'b EvaluationRequest,
        _: &'c JevApiKey,
    ) -> BoxFuture<'f, Result<ValidatedBatch, JevError>>
    where
        'a: 'f,
        'b: 'f,
        'c: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.auth_failure {
                return Err(JevError::new(JevErrorKind::Transport));
            }
            if attempt == 0 {
                return Err(JevError::new(JevErrorKind::AuthFailed));
            }
            // Observe resumed admission without injecting another authentication failure.
            std::future::pending().await
        })
    }
}

pub(super) struct Verifier {
    pub calls: AtomicUsize,
    pub delayed: AtomicBool,
    pub outcome: AtomicU8,
    entered: Semaphore,
    pub release: Semaphore,
}

impl Default for Verifier {
    fn default() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            delayed: AtomicBool::new(false),
            outcome: AtomicU8::new(0),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}

impl SplitCredentialVerifier for Verifier {
    fn verify<'a, 'b, 'f>(&'a self, _: &'b JevApiKey) -> BoxFuture<'f, Result<(), JevError>>
    where
        'a: 'f,
        'b: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.add_permits(1);
            if self.delayed.load(Ordering::SeqCst) {
                self.release.acquire().await.unwrap().forget();
            }
            match self.outcome.load(Ordering::SeqCst) {
                0 => Ok(()),
                1 => Err(JevError::new(JevErrorKind::AuthFailed)),
                _ => Err(JevError::new(JevErrorKind::Unavailable)),
            }
        })
    }
}

struct Running {
    client: Option<DaemonClient>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<Result<(), OpError>>>,
    socket: PathBuf,
    gate: Arc<SaveGate>,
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
    pub verifier: Arc<Verifier>,
    evaluator: Arc<EvaluationBoundary>,
    running: Option<Running>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Stop the daemon before the temporary directory is removed on an assertion failure.
        self.running.take();
    }
}

impl Fixture {
    pub async fn new() -> Self {
        Self::new_configured(false).await
    }

    pub async fn with_auth_failure() -> Self {
        Self::new_configured(true).await
    }

    async fn new_configured(auth_failure: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        rail_core::paths::create_private_dir(&paths.config_dir).unwrap();
        std::fs::write(paths.config_file(), CONFIG).unwrap();
        if auth_failure {
            seed_conversation(&paths);
        }
        let mut fixture = Self {
            _dir: dir,
            paths,
            verifier: Arc::default(),
            evaluator: Arc::new(EvaluationBoundary {
                calls: AtomicUsize::new(0),
                auth_failure,
            }),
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
                Err(OpError::internal("offline setup fixture"))
            }))
            .with_split_dependencies(
                self.evaluator.clone(),
                Arc::new(SystemClock),
                self.verifier.clone(),
            );
        let gate = context.save_gate.clone();
        let server = Server::bind(context, ServeConfig::default()).await.unwrap();
        let socket = server.socket().to_owned();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(server.run_until(async {
            let _ = stopped.await;
        }));
        self.running = Some(Running {
            client: Some(self.connect().await),
            stop: Some(stop),
            task: Some(task),
            socket,
            gate,
        });
    }

    pub fn client(&self) -> &DaemonClient {
        self.running.as_ref().unwrap().client.as_ref().unwrap()
    }

    pub fn gate(&self) -> &Arc<SaveGate> {
        &self.running.as_ref().unwrap().gate
    }

    pub async fn connect(&self) -> DaemonClient {
        Connector::new(
            self.paths.clone(),
            Arc::new(|| Err(OpError::internal("unexpected setup daemon spawn"))),
        )
        .connect()
        .await
        .unwrap()
    }

    pub async fn list(&self) -> SplitListResponse {
        self.client()
            .call::<op::SplitList>(&SplitListRequest::default())
            .await
            .unwrap()
    }

    pub fn text(&self) -> String {
        std::fs::read_to_string(self.paths.config_file()).unwrap()
    }

    pub fn config(&self) -> Config {
        config::load(&self.paths.config_file()).unwrap()
    }

    pub fn key_count(&self) -> usize {
        match std::fs::read_dir(self.paths.data_dir.join("jev-keys")) {
            Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>().unwrap().len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => panic!("fixture key directory failed: {error}"),
        }
    }

    pub fn assert_no_evaluation(&self) {
        assert_eq!(self.evaluations(), 0);
    }

    pub fn evaluations(&self) -> usize {
        self.evaluator.calls.load(Ordering::SeqCst)
    }

    pub async fn verification_started(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.verifier.entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
    }

    pub async fn cuttable(&self) -> CutConnection {
        CutConnection::connect(&self.running.as_ref().unwrap().socket).await
    }

    pub async fn stop(&mut self) {
        self.stop_after_evaluations(0).await;
    }

    pub async fn stop_after_evaluations(&mut self, expected: usize) {
        let mut running = self.running.take().unwrap();
        running.stop.take().unwrap().send(()).unwrap();
        running.client.take();
        tokio::time::timeout(Duration::from_secs(5), running.task.take().unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(self.evaluations(), expected);
    }

    pub async fn restart(&mut self) {
        self.stop().await;
        self.start().await;
    }
}

fn seed_conversation(paths: &Paths) {
    rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
    let store = Store::open(&paths.db_file()).unwrap();
    store
        .conn()
        .execute_batch(
            r#"
        INSERT INTO accounts(id,name,kind,address)
          VALUES(1,'reader','gmail','reader@example.test');
        INSERT INTO folders(id,account_id,remote_id,name,kind)
          VALUES(1,1,'inbox','Inbox','inbox');
        INSERT INTO threads(id,account_id,remote_id) VALUES(1,1,'setup-repair-thread');
        INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
          subject,date,internal_date,snippet,body_text,body_fetched_at)
          VALUES(1,1,1,'setup-repair-message','[{"address":"sender@example.test"}]',
          '[{"address":"reader@example.test"}]','Synthetic repair fixture',
          1700000000,1700000000000,'Synthetic snippet','Synthetic body',1);
        INSERT INTO message_folders(message_id,folder_id) VALUES(1,1);
    "#,
        )
        .unwrap();
}
