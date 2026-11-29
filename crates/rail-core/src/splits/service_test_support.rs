use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{Connection, params};
use tokio::sync::{Notify, mpsc, oneshot};

use super::jev::{JevError, JevErrorKind};
use super::service::{ServiceClock, SplitEvaluator, SplitService, SplitServiceTask, spawn_service};
use super::*;
use crate::auth::jev_key::JevApiKey;
use crate::config::SecretsBackend;
use crate::ops::splits::{SplitRouteRequest, SplitServiceStatus};
use crate::store::Store;
use crate::store::splits::{self as repository, SplitWrite};
use crate::sync::writer::{WriterHandle, WriterTask, spawn_writer};

pub(super) const NOW: i64 = 1_700_000_000;

pub(super) struct Clock {
    now: AtomicI64,
    changed: Notify,
}

impl Clock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            now: AtomicI64::new(NOW),
            changed: Notify::new(),
        })
    }
    pub fn set(&self, now: i64) {
        self.now.store(now, Ordering::SeqCst);
        self.changed.notify_waiters();
    }
}

#[async_trait]
impl ServiceClock for Clock {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
    fn jitter(&self, _: Duration) -> Duration {
        Duration::ZERO
    }
    async fn sleep_until(&self, deadline: i64) {
        loop {
            let changed = self.changed.notified();
            if self.now() >= deadline {
                return;
            }
            changed.await;
        }
    }
}

pub(super) struct Call {
    pub request: EvaluationRequest,
    reply: oneshot::Sender<Result<ValidatedBatch, JevError>>,
}

impl Call {
    pub fn complete(self) -> bool {
        self.reply.send(Ok(answers(&self.request))).is_ok()
    }
    pub fn fail(self, kind: JevErrorKind) -> bool {
        self.reply.send(Err(JevError::new(kind))).is_ok()
    }
    pub fn rate_limited(self, retry_after: Duration) -> bool {
        self.fail_after(JevErrorKind::RateLimited, retry_after)
    }
    pub fn fail_after(self, kind: JevErrorKind, delay: Duration) -> bool {
        self.reply
            .send(Err(JevError {
                kind,
                retry_after: Some(delay),
            }))
            .is_ok()
    }
}

pub(super) struct Evaluator {
    calls: mpsc::UnboundedSender<Call>,
    pub active: AtomicUsize,
    pub maximum: AtomicUsize,
    pub started: AtomicUsize,
    pub immediate: AtomicBool,
}

fn answers(request: &EvaluationRequest) -> ValidatedBatch {
    ValidatedBatch {
        mail_evidence: None,
        answers: request
            .questions
            .keys()
            .map(|id| (id.strip_prefix("split_").unwrap().parse().unwrap(), 0.9))
            .collect(),
        usage: None,
    }
}

struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl SplitEvaluator for Evaluator {
    async fn evaluate(
        &self,
        request: &EvaluationRequest,
        _: &JevApiKey,
    ) -> Result<ValidatedBatch, JevError> {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.maximum.fetch_max(active, Ordering::SeqCst);
        self.started.fetch_add(1, Ordering::SeqCst);
        let _active = Active(&self.active);
        if self.immediate.load(Ordering::SeqCst) {
            return Ok(answers(request));
        }
        let (reply, result) = oneshot::channel();
        self.calls
            .send(Call {
                request: request.clone(),
                reply,
            })
            .unwrap();
        result
            .await
            .unwrap_or(Err(JevError::new(JevErrorKind::Transport)))
    }
}

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub db: PathBuf,
    pub snapshot: SplitSnapshot,
    pub writer: WriterHandle,
    writer_task: Option<WriterTask>,
    pub service: SplitService,
    task: Option<SplitServiceTask>,
    pub clock: Arc<Clock>,
    pub evaluator: Arc<Evaluator>,
    calls: mpsc::UnboundedReceiver<Call>,
}

impl Fixture {
    pub fn new(threads: i64, limit: u32) -> Self {
        Self::with_seed(threads, limit, |_| {})
    }
    pub fn with_seed(threads: i64, limit: u32, customize: impl FnOnce(&Connection)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mail.db");
        let mut store = Store::open(&db).unwrap();
        store.install_split_schema_for_test().unwrap();
        for account in 1..=2 {
            seed_account(store.conn(), account);
        }
        for thread in 1..=threads {
            seed(store.conn(), (thread - 1) % 2 + 1, thread);
        }
        store.split_write(&consent(&[1, 2]), NOW).unwrap();
        customize(store.conn());
        crate::store::mark_split_fixture_bodies(store.conn()).unwrap();
        drop(store);
        let (writer, writer_task) = spawn_writer(&db).unwrap();
        let (calls, receive) = mpsc::unbounded_channel();
        let evaluator = Arc::new(Evaluator {
            calls,
            active: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
            started: AtomicUsize::new(0),
            immediate: AtomicBool::new(false),
        });
        let clock = Clock::new();
        let (service, task) =
            spawn_service(db.clone(), writer.clone(), evaluator.clone(), clock.clone());
        Self {
            _dir: dir,
            db,
            snapshot: snapshot(limit),
            writer,
            writer_task: Some(writer_task),
            service,
            task: Some(task),
            clock,
            evaluator,
            calls: receive,
        }
    }
    pub async fn enable(&self) {
        self.service
            .reconcile(self.snapshot.clone(), Some(key()))
            .await
            .unwrap();
    }
    pub async fn call(&mut self) -> Call {
        tokio::time::timeout(Duration::from_secs(3), self.calls.recv())
            .await
            .unwrap()
            .unwrap()
    }
    pub async fn no_call(&mut self) {
        let before = self.dispatch_counts();
        self.service.wake().await.unwrap();
        assert!(matches!(
            self.calls.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(self.dispatch_counts(), before);
    }
    pub fn dispatch_counts(&self) -> (usize, i64) {
        (
            self.evaluator.started.load(Ordering::SeqCst),
            self.scalar("SELECT COALESCE(SUM(requests_started),0) FROM split_budget"),
        )
    }
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        let reader = Store::open_reader(&self.db).unwrap();
        f(reader.conn())
    }
    pub fn scalar(&self, sql: &str) -> i64 {
        self.read(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
    }
    pub async fn until(&self, predicate: impl Fn(&Connection) -> bool) {
        let mut updates = self.service.subscribe_status();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                updates.borrow_and_update();
                if self.read(&predicate) {
                    return;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
    pub async fn status_until(&self, predicate: impl Fn(&SplitServiceStatus) -> bool) {
        let mut updates = self.service.subscribe_status();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if predicate(&updates.borrow_and_update()) {
                    return;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
    pub async fn reopen_service(&mut self) {
        self.reopen_with_clock(None).await;
    }
    pub async fn reopen_with_clock(&mut self, advance_while_stopped: Option<i64>) {
        self.task.take().unwrap().shutdown().await.unwrap();
        if let Some(time) = advance_while_stopped {
            self.clock.set(time);
        }
        let (service, task) = spawn_service(
            self.db.clone(),
            self.writer.clone(),
            self.evaluator.clone(),
            self.clock.clone(),
        );
        self.service = service;
        self.task = Some(task);
    }
    pub async fn restart_service(&mut self) {
        self.reopen_service().await;
        self.enable().await;
    }
    pub async fn shutdown(mut self) {
        self.task.take().unwrap().shutdown().await.unwrap();
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 0);
        drop(self.service);
        drop(self.writer);
        assert!(
            self.writer_task
                .take()
                .unwrap()
                .finish(Duration::from_secs(3))
                .await
        );
    }
    pub async fn dirty(&self, reason: repository::DirtyReason) {
        self.writer
            .split_at(
                SplitWrite::MarkDirty {
                    threads: vec![1],
                    reason,
                },
                self.clock.now(),
            )
            .await
            .unwrap();
        self.service.notify();
    }
    pub async fn route(&self) {
        let request = self.read(|conn| SplitRouteRequest {
            threads: vec![repository::thread_ref(conn, 1).unwrap().unwrap()],
            source_split_id: Some(self.snapshot.definitions[0].id),
            destination_split_id: Some(self.snapshot.definitions[1].id),
            scope: SplitScope::Conversation,
            expected_revision: self.snapshot.revision.clone(),
            expected_rules_revision: repository::runtime(conn).unwrap().rules_revision,
        });
        self.writer
            .split_at(SplitWrite::Route { request }, self.clock.now())
            .await
            .unwrap();
    }
    pub fn resolutions(&self) -> BTreeMap<SplitId, SplitResolution> {
        self.read(|conn| repository::view::resolve_thread(conn, 1, &[]).unwrap())
    }
}

pub(super) fn key() -> JevApiKey {
    JevApiKey::new("synthetic-service-key").unwrap()
}

pub(super) fn consent(accounts: &[i64]) -> SplitWrite {
    SplitWrite::RecordConsent {
        accounts: accounts
            .iter()
            .map(|account| format!("owner{account}@example.test"))
            .collect(),
        consent_version: hosted_consent::CONSENT_VERSION,
        payload_version: hosted_consent::PAYLOAD_VERSION,
        approved_at: NOW,
    }
}

fn snapshot(limit: u32) -> SplitSnapshot {
    let definitions = ["Billing", "Follow up"]
        .into_iter()
        .map(|name| SplitDefinition {
            id: SplitId::new(),
            name: name.into(),
            question: format!("Does this need {name}?"),
            filter: String::new(),
            enabled: true,
            hide_empty: false,
            remove_from_unsorted: true,
        })
        .collect();
    SplitSnapshot {
        revision: ConfigRevision::from_bytes(b"service-config"),
        enabled: true,
        active_accounts: (1..=2)
            .map(|account_id| SplitAccount {
                account_id,
                address: format!("owner{account_id}@example.test"),
            })
            .collect(),
        consented_accounts: vec![1, 2],
        daily_request_limit: limit,
        setup: Some(SplitSetupRecord {
            setup_version: 1,
            credential_backend: SecretsBackend::File,
            credential_ref: CredentialRef::new(),
        }),
        definitions,
    }
}

fn seed_account(conn: &Connection, account: i64) {
    conn.execute(
        "INSERT OR IGNORE INTO accounts(id,name,kind,address) VALUES (?1,?2,'gmail',?3)",
        params![
            account,
            format!("account{account}"),
            format!("owner{account}@example.test")
        ],
    )
    .unwrap();
    conn.execute("INSERT OR IGNORE INTO folders(id,account_id,remote_id,name,kind) VALUES (?1,?1,'inbox','Inbox','inbox')", [account]).unwrap();
}

pub(super) fn seed(conn: &Connection, account: i64, thread: i64) {
    seed_account(conn, account);
    conn.execute(
        "INSERT INTO threads(id,account_id,remote_id) VALUES (?1,?2,?3)",
        params![thread, account, format!("thread{thread}")],
    )
    .unwrap();
    conn.execute("INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,date,internal_date,snippet,body_text,body_fetched_at)
        VALUES (?1,?2,?1,CAST(?1 AS TEXT),?3,'[]',1700000000,1700000000000,'invoice','Please pay',1)",
        params![thread, account, r#"[{"address":"sender@example.test","name":"Sender"}]"#]).unwrap();
    conn.execute(
        "INSERT INTO message_folders(message_id,folder_id) VALUES (?1,?2)",
        params![thread, account],
    )
    .unwrap();
}
