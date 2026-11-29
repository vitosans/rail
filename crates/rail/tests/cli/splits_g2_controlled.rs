//! External evaluator and clock controls; the real scheduler and writer are unchanged.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::g2_daemon_fixture::Fixture;
use super::g2_fixture::NOW;
use futures_util::future::BoxFuture;
use rail_core::auth::jev_key::JevApiKey;
use rail_core::ops::splits::{
    SplitChangedNotice, SplitFeatureState, SplitListRequest, SplitStatusNotice,
};
use rail_core::ops::{ErrorCode, op};
use rail_core::splits::jev::{JevError, JevErrorKind};
use rail_core::splits::service::{ServiceClock, SplitEvaluator};
use rail_core::splits::{ConfigRevision, EvaluationRequest, SplitViewRevision, ValidatedBatch};
use rail_core::store::{Store, splits};
use tokio::sync::{mpsc, oneshot, watch};

pub(super) struct Clock(watch::Sender<i64>);

impl Clock {
    pub fn new(now: i64) -> Arc<Self> {
        Arc::new(Self(watch::channel(now).0))
    }

    pub fn set(&self, now: i64) {
        self.0.send_replace(now);
    }
}

// These explicit boxed signatures implement the public async-trait ABI without
// adding a dev dependency solely for its attribute macro.
impl ServiceClock for Clock {
    fn now(&self) -> i64 {
        *self.0.borrow()
    }

    fn jitter(&self, _: Duration) -> Duration {
        Duration::ZERO
    }

    fn sleep_until<'life0, 'async_trait>(&'life0 self, deadline: i64) -> BoxFuture<'async_trait, ()>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut changed = self.0.subscribe();
            loop {
                let now = *changed.borrow_and_update();
                if now >= deadline {
                    return;
                }
                changed
                    .changed()
                    .await
                    .expect("controlled clock remains alive");
            }
        })
    }
}

pub(super) struct Call {
    pub request: EvaluationRequest,
    reply: oneshot::Sender<Result<ValidatedBatch, JevError>>,
}

impl Call {
    pub fn fail(self, kind: JevErrorKind) -> bool {
        self.reply.send(Err(JevError::new(kind))).is_ok()
    }
}

pub(super) struct Evaluator {
    calls: mpsc::UnboundedSender<Call>,
    pub started: AtomicUsize,
    pub active: AtomicUsize,
    pub maximum: AtomicUsize,
}

impl Evaluator {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Call>) {
        let (calls, receiver) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                calls,
                started: AtomicUsize::new(0),
                active: AtomicUsize::new(0),
                maximum: AtomicUsize::new(0),
            }),
            receiver,
        )
    }
}

struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SplitEvaluator for Evaluator {
    fn evaluate<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        request: &'life1 EvaluationRequest,
        _: &'life2 JevApiKey,
    ) -> BoxFuture<'async_trait, Result<ValidatedBatch, JevError>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let count = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.maximum.fetch_max(count, Ordering::SeqCst);
            self.started.fetch_add(1, Ordering::SeqCst);
            let _active = Active(&self.active);
            let (reply, result) = oneshot::channel();
            self.calls
                .send(Call {
                    request: request.clone(),
                    reply,
                })
                .map_err(|_| JevError::new(JevErrorKind::Transport))?;
            result
                .await
                .unwrap_or_else(|_| Err(JevError::new(JevErrorKind::Transport)))
        })
    }
}

pub(super) fn assert_empty(calls: &mut mpsc::UnboundedReceiver<Call>) {
    assert!(
        matches!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
        "a disconnected evaluator channel cannot prove zero dispatch"
    );
}

pub(super) fn key() -> JevApiKey {
    JevApiKey::new("synthetic-independent-qa-key").unwrap()
}

fn c10_inputs(paths: &rail_core::paths::Paths, store: &mut rail_core::store::Store) {
    use rail_core::config::splits::{SetupSettings, SplitEdit, commit};
    use rail_core::provider::{Body, Envelope};
    use rail_core::splits::ConfigRevision;
    use rail_core::sync::Batch;

    let path = paths.config_file();
    let saved = std::fs::read(&path).unwrap();
    let splits = rail_core::config::load(&path).unwrap().split_inboxes;
    commit(
        &path,
        &ConfigRevision::from_bytes(&saved),
        &SplitEdit::Setup {
            record: splits.setup.unwrap(),
            settings: SetupSettings {
                accounts: vec!["reader@example.test".into()],
                daily_request_limit: splits.daily_request_limit,
                enable: true,
            },
        },
    )
    .unwrap();
    let mut batch = Batch::new(1);
    for subject in ["c10-allowed-a", "c10-allowed-b"] {
        batch.upserts.push(Envelope {
            remote_id: subject.into(),
            thread_id: subject.into(),
            folders: vec!["inbox".into()],
            subject: subject.into(),
            date: super::g2_fixture::NOW,
            internal_date: super::g2_fixture::NOW * 1000,
            ..Envelope::default()
        });
        batch.bodies.push((
            subject.into(),
            Body {
                text: "Synthetic C10 conversation".into(),
                ..Body::default()
            },
        ));
    }
    store.apply(&batch, super::g2_fixture::NOW).unwrap();
}

fn replace_c10_config(path: &std::path::Path, bytes: &[u8]) {
    use std::io::Write;

    let mut next = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
    next.write_all(bytes).unwrap();
    next.persist(path).unwrap();
}

async fn next_c10_call(fixture: &mut Fixture) -> Call {
    let call = tokio::time::timeout(Duration::from_secs(5), fixture.calls.recv())
        .await
        .expect("eligible work reached the controlled evaluator")
        .unwrap();
    let subject = call.request.state["messages"][0]["subject"]
        .as_str()
        .unwrap();
    assert!(
        ["subject-0", "c10-allowed-a", "c10-allowed-b"].contains(&subject),
        "opted-in conversation"
    );
    assert!(fixture.evaluator.active.load(Ordering::SeqCst) > 0);
    call
}

fn c10_jobs(store: &Store) -> (i64, i64) {
    store.conn().query_row(
        "SELECT count(*) FILTER (WHERE t.account_id=1 AND j.state='queued' AND j.request_reserved=0),
                count(*) FILTER (WHERE t.account_id=2)
         FROM split_jobs j JOIN threads t ON t.id=j.thread_id",
        [],
        |row| Ok((row.get(0)?,row.get(1)?)),
    ).unwrap()
}

#[tokio::test]
async fn split_c10_malformed_external_config_fences_queued_work_and_restores_only_consent() {
    let mut fixture = Fixture::with_prestart(c10_inputs).await;
    let path = fixture.paths.config_file();
    let saved = std::fs::read(&path).unwrap();
    let revision = ConfigRevision::from_bytes(&saved);
    let reader = fixture.reader();
    let before = fixture.published().await;
    fixture.assert_consented_accounts(&[1]);
    assert_eq!(before.revision, revision);
    let old = distinct_c10_calls(&mut fixture).await;
    let authority = splits::runtime(reader.conn()).unwrap();
    assert!(authority.ready && authority.enabled);
    assert_eq!(c10_jobs(&reader), (1, 0));
    assert_eq!(fixture.budget(), 2);
    let mut notices = fixture.client().notifications();
    let fenced = fence_malformed_config(
        &fixture,
        &reader,
        &path,
        &authority,
        before.view_revision,
        &mut notices,
    )
    .await;
    assert_no_new_calls(&mut fixture, &reader, old, &authority, &fenced).await;

    replace_c10_config(&path, &saved);
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    let restored = fixture.published().await;
    assert_eq!(restored.revision, revision);
    assert!(restored.service_status.pause_reason.is_none());
    let resumed = distinct_c10_calls(&mut fixture).await;
    assert_eq!(fixture.budget(), 4);
    assert_restored_scopes(&fixture, &reader, &revision).await;
    fixture.stop().await;
    assert!(!fixture.paths.socket_file().exists());
    drop(resumed);
}

async fn distinct_c10_calls(fixture: &mut Fixture) -> [Call; 2] {
    let calls = [next_c10_call(fixture).await, next_c10_call(fixture).await];
    assert_ne!(
        calls[0].request.state["messages"][0]["subject"],
        calls[1].request.state["messages"][0]["subject"]
    );
    calls
}

async fn fence_malformed_config(
    fixture: &Fixture,
    reader: &Store,
    path: &std::path::Path,
    authority: &splits::RuntimeState,
    old_view: SplitViewRevision,
    notices: &mut tokio::sync::broadcast::Receiver<rail_core::daemon::wire::Notification>,
) -> splits::RuntimeState {
    replace_c10_config(path, b"[split_inboxes\n");
    let invalid = fixture
        .client()
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::Config);
    assert_eq!(
        invalid.detail.as_ref().map(|v| v.get().as_str()),
        Some("invalid_definition")
    );
    let fenced = splits::runtime(reader.conn()).unwrap();
    assert!(!fenced.ready && fenced.generation.0 > authority.generation.0);
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut changed, mut paused) = (false, false);
        while !(changed && paused) {
            let notice = notices.recv().await.unwrap();
            if notice.method == "split.changed" {
                let value: SplitChangedNotice = serde_json::from_value(notice.params).unwrap();
                changed |= value.view_revision.0 > old_view.0;
            } else if notice.method == "split.status" {
                let value: SplitStatusNotice = serde_json::from_value(notice.params).unwrap();
                paused |= value.state == SplitFeatureState::Paused;
            }
        }
    })
    .await
    .expect("subscribed peer observed generation invalidation and a paused gate");
    fenced
}

async fn assert_no_new_calls(
    fixture: &mut Fixture,
    reader: &Store,
    old: [Call; 2],
    authority: &splits::RuntimeState,
    fenced: &splits::RuntimeState,
) {
    for call in old {
        assert!(
            !call.fail(JevErrorKind::AuthFailed),
            "obsolete first-poll cannot publish a failure"
        );
    }
    fixture.clock.set(NOW + 300);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), fixture.calls.recv())
            .await
            .is_err(),
        "no new first-poll after five minutes of controlled scheduler time"
    );
    fixture.quiet(2, 2);
    let (queued, excluded) = c10_jobs(reader);
    assert!(queued >= 1);
    assert_eq!(excluded, 0);
    eprintln!(
        "C10 invalid_definition observed; generation {} -> {}; old first-polls=2; new first-polls=0; reservations=2; opted-in queued jobs={queued}; excluded jobs={excluded}",
        authority.generation.0, fenced.generation.0
    );
}

async fn assert_restored_scopes(fixture: &Fixture, reader: &Store, revision: &ConfigRevision) {
    for (accounts, expected) in [
        (None, 4),
        (Some(vec![1, 1]), 3),
        (Some(vec![2]), 1),
        (Some(vec![]), 0),
    ] {
        let reply = fixture
            .client()
            .call::<op::SplitList>(&SplitListRequest { accounts })
            .await
            .unwrap();
        assert_eq!(&reply.revision, revision);
        assert_eq!(reply.counts.unsorted, Some(expected));
        assert_eq!(reply.definitions.len(), 2);
        assert_eq!(reply.counts.splits.len(), 2);
        assert!(reply.counts.splits.values().all(|count| *count == Some(0)));
    }
    let unknown = fixture
        .client()
        .call::<op::SplitList>(&SplitListRequest {
            accounts: Some(vec![999]),
        })
        .await
        .unwrap_err();
    assert_eq!(
        unknown.detail.as_ref().map(|v| v.get().as_str()),
        Some("not_found")
    );
    assert_eq!(c10_jobs(reader).1, 0);
    assert_eq!(fixture.verifier.started.load(Ordering::SeqCst), 0);
    eprintln!(
        "C10 exact accepted revision={}; restored account scopes 4/3/1/0; only consented work first-polled; external provider calls=0",
        revision.as_str()
    );
}
