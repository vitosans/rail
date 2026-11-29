//! Production count projection qualification via real writer and query-only mail reader.
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::g2_fixture::{Fixture, NOW};
use rail_core::daemon::{Connector, DaemonClient, DaemonContext, ServeConfig, Server};
use rail_core::ops::OpError;
use rail_core::paths::Paths;
use rail_core::provider::{Body, Envelope, Relabel};
use rail_core::splits::{ConfigRevision, SplitId};
use rail_core::store::splits::{SplitWrite, SplitWriteOutcome};
use rail_core::store::view::{AccountFilter, ListQuery, PageAt, Scope};
use rail_core::store::{Store, filter, splits};
use rail_core::sync::Batch;
use rail_core::sync::providers::gmail_for;
use serde_json::json;
use tokio::sync::{Notify, oneshot};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

type PublicCounts = (Option<u64>, Option<u64>);

const INSTALLED: &str = "SELECT count(*) FROM sqlite_schema WHERE name GLOB 'rail_count_v1_*'";

fn seed_offline_account(paths: &rail_core::paths::Paths) {
    use rail_core::provider::{FolderKind, RemoteFolder};

    let mut store = Store::open(&paths.db_file()).unwrap();
    let config = rail_core::config::load(&paths.config_file()).unwrap();
    rail_core::splits::hosted_consent::record_fixture_consent(paths, &config.split_inboxes)
        .unwrap();
    let accounts = store.sync_accounts_from_config(&config).unwrap();
    assert_eq!(&accounts, &[1, 2]);
    let mut batch = Batch::new(2);
    batch.folders = Some(vec![RemoteFolder {
        remote_id: "INBOX".into(),
        name: "Inbox".into(),
        kind: FolderKind::Inbox,
        parent: None,
    }]);
    for n in 0..2 {
        batch.upserts.push(Envelope {
            remote_id: format!("other-message-{n}"),
            thread_id: format!("other-thread-{n}"),
            folders: vec!["INBOX".into()],
            subject: format!("Other fictional account {n}"),
            date: NOW,
            internal_date: NOW * 1000,
            ..Envelope::default()
        });
    }
    assert_eq!(store.apply(&batch, NOW).unwrap().upserted, 2);
}

async fn sync_count(client: &DaemonClient, scope: Option<&[i64]>, split: SplitId) -> PublicCounts {
    use rail_core::ops::{op, splits::SplitListRequest};

    let response = client
        .call::<op::SplitList>(&SplitListRequest {
            accounts: scope.map(<[i64]>::to_vec),
        })
        .await
        .unwrap();
    assert_eq!(response.definitions.len(), 1);
    assert_eq!(response.definitions[0].id, split);
    assert_eq!(response.counts.splits.len(), 1);
    assert_eq!(response.service_status.requests_started_today, 0);
    (response.counts.unsorted, response.counts.splits[&split])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn split_counts_during_a_gated_fake_gmail_sync_are_account_scoped() {
    let split = SplitId::new();
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    configure_sync_fixture(&dir, &paths, split);
    let gmail = GatedGmail::start().await;
    let server = sync_server(&paths, &gmail.server).await;
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(server.run_until(async {
        let _ = stopped.await;
    }));
    let (left, right) = count_readers(&paths).await;
    tokio::time::timeout(Duration::from_secs(8), gmail.entered.notified())
        .await
        .expect("real sync engine reached fake Gmail");
    let (old, old_all) = counts_before_release(&left, &right, split).await;
    gmail.release();
    let samples = scoped_publication(&left, &right, split).await;
    let (final_all, empty) = tokio::join!(
        sync_count(&left, None, split),
        sync_count(&right, Some(&[]), split)
    );
    assert_eq!((final_all, empty), ((Some(3), Some(1)), (Some(0), Some(0))));
    let reader = Store::open_reader(&paths.db_file()).unwrap();
    let stored = assert_synced_message(&reader).await;
    let requests = gmail.assert_requests().await;
    println!(
        "gated fake sync; before {old:?}/{old_all:?}, post-release A samples {samples:?}, final all {final_all:?}, B (2,0), empty {empty:?}, committed m1 rows {stored}, fake HTTP requests {requests}"
    );
    drop((left, right));
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!paths.socket_file().exists());
}

fn configure_sync_fixture(dir: &tempfile::TempDir, paths: &Paths, split: SplitId) {
    let config = format!(
        "{}
[[accounts]]
name='other'
kind='gmail'
address='other@example.test'
client_id='synthetic'
[split_inboxes]
enabled=true
accounts=['me@example.com']
[split_inboxes.setup]
setup_version=1
consent_version=1
credential_backend='file'
credential_ref='00000000-0000-4000-8000-000000000001'
[[split_inboxes.splits]]
id='{split}'
name='Fictional sender'
question=''
filter='from:dana@example.com'
remove_from_unsorted=false
",
        crate::WORK_FILE_BACKEND
    );
    crate::write_config(dir, &config);
    rail_core::paths::create_private_dir(&paths.data_dir).unwrap();
    seed_offline_account(paths);
    crate::sync::store_tokens(dir);
}

struct GatedGmail {
    server: MockServer,
    entered: Arc<Notify>,
    gate: Arc<(Mutex<bool>, Condvar)>,
}

impl GatedGmail {
    async fn start() -> Self {
        let fake = crate::sync::gmail().await;
        assert!(fake.address().ip().is_loopback());
        let api = crate::sync::API;
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let signal = entered.clone();
        let delay = gate.clone();
        let now = rail_core::auth::unix_now();
        Mock::given(path(format!("{api}/messages/m1")))
            .respond_with(move |_: &wiremock::Request| {
                signal.notify_one();
                let released = delay.0.lock().unwrap();
                let (released, _) = delay
                    .1
                    .wait_timeout_while(released, Duration::from_secs(12), |v| !*v)
                    .unwrap();
                assert!(
                    *released,
                    "the reader must observe the count before the synthetic reply may complete"
                );
                ResponseTemplate::new(200).set_body_json(json!({
                    "id":"m1", "threadId":"t-m1", "labelIds":["INBOX","UNREAD"], "historyId":"10",
                    "internalDate":(now*1000).to_string(), "payload":{"mimeType":"text/plain",
                        "headers":[{"name":"Subject","value":"Fictional incoming message"},
                                   {"name":"From","value":"Dana <dana@example.com>"}],
                        "body":{"size":5,"data":"aGVsbG8"}}
                }))
            })
            .with_priority(1)
            .mount(&fake)
            .await;
        Self {
            server: fake,
            entered,
            gate,
        }
    }

    fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }

    async fn assert_requests(&self) -> usize {
        let api = crate::sync::API;
        let requests = self.server.received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .all(|r| r.url.host_str() == Some("127.0.0.1")
                    || r.url.host_str() == Some("[::1]")
                    || r.url.host_str() == Some("localhost"))
        );
        assert!(
            requests
                .iter()
                .any(|r| r.url.path() == format!("{api}/messages/m1"))
        );
        requests.len()
    }
}

async fn sync_server(paths: &Paths, fake: &MockServer) -> Server {
    let api = crate::sync::API;
    let address = format!("{}{api}/", fake.uri());
    let token_url = format!("{}/token", fake.uri());
    let ctx = DaemonContext::new(paths.clone(), Arc::new(|_, _| Ok(())))
        .unwrap()
        .with_provider_factory(Arc::new(move |mut request| {
            if request.account.address != "me@example.com" {
                return Err(OpError::internal("this fictional account is offline"));
            }
            request.gmail_url = Some(address.clone());
            request.token_url = Some(token_url.clone());
            gmail_for(request)
        }));
    Server::bind(ctx, ServeConfig::default()).await.unwrap()
}

async fn count_readers(paths: &Paths) -> (DaemonClient, DaemonClient) {
    let connector = Connector::new(
        paths.clone(),
        Arc::new(|| Err(OpError::internal("unexpected daemon spawn"))),
    );
    let (left, right) = tokio::join!(connector.connect(), connector.connect());
    (left.unwrap(), right.unwrap())
}

async fn counts_before_release(
    left: &DaemonClient,
    right: &DaemonClient,
    split: SplitId,
) -> (PublicCounts, PublicCounts) {
    let (old, old_all) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let pair = tokio::join!(
                sync_count(left, Some(&[1]), split),
                sync_count(right, None, split)
            );
            if pair.0.1.is_some() && pair.1.1.is_some() {
                return pair;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!((old, old_all), ((Some(0), Some(0)), (Some(2), Some(0))));
    (old, old_all)
}

async fn scoped_publication(
    left: &DaemonClient,
    right: &DaemonClient,
    split: SplitId,
) -> Vec<PublicCounts> {
    let mut samples = Vec::new();
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let (a, b) = tokio::join!(
                sync_count(left, Some(&[1, 1]), split),
                sync_count(right, Some(&[2]), split)
            );
            assert_eq!(
                b,
                (Some(2), Some(0)),
                "the other account must be unchanged across all replies"
            );
            assert!(
                matches!(a, (Some(0), Some(0)) | (Some(1), Some(0 | 1))),
                "unexpected public count {a:?}"
            );
            samples.push(a);
            if a == (Some(1), Some(1)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sync page commits and the split resolver publishes its membership");
    samples
}

async fn assert_synced_message(reader: &Store) -> i64 {
    let stored: i64 = reader.conn().query_row(
        "SELECT count(*) FROM messages WHERE account_id=1 AND remote_id='m1' AND subject='Fictional incoming message'",
        [], |row| row.get(0)
    ).unwrap();
    assert_eq!(stored, 1);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ready: i64 = reader
                .conn()
                .query_row(READY, [], |row| row.get(0))
                .unwrap();
            if ready == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the optional count projection progressed to a sealed exact generation under sync");
    stored
}

const READY: &str = "SELECT EXISTS(SELECT 1 FROM rail_count_v1_state h JOIN rail_count_v1_seal s
    ON s.id=h.id AND s.token=h.token AND s.published=h.published WHERE h.id=1 AND h.phase='ready'
    AND h.seq=h.published AND h.global_dirty=0 AND h.ledger_ok=1 AND h.totals_ok=1
    AND h.cookie=(SELECT schema_version FROM pragma_schema_version))
    AND NOT EXISTS(SELECT 1 FROM rail_count_v1_dirty)";

fn list(store: &Store, accounts: &[i64], id: Option<SplitId>) -> BTreeSet<i64> {
    let query = ListQuery {
        scope: id.map_or_else(
            || Scope::Unsorted {
                accounts: accounts.to_vec(),
            },
            |split_id| Scope::Split {
                accounts: accounts.to_vec(),
                split_id,
            },
        ),
        filter: filter::parse(""),
        saved: None,
        account: AccountFilter::Any,
        utc_offset: 0,
    };
    let mut at = PageAt::First;
    let mut ids = BTreeSet::new();
    loop {
        let page = store.thread_page(&query, at).unwrap();
        for row in &page.rows {
            assert!(
                ids.insert(row.key.thread_id),
                "duplicate key in real paginated list"
            );
        }
        if !page.older {
            return ids;
        }
        at = PageAt::Older(page.rows.last().expect("older page must advance").key);
    }
}

fn parity(store: &Store, accounts: &[i64]) {
    let tx = store.conn().unchecked_transaction().unwrap();
    let counts = splits::view::counts(&tx, accounts).unwrap();
    assert_eq!(
        counts.unsorted,
        Some(list(store, accounts, None).len() as u64)
    );
    for (id, count) in counts.splits {
        let rows = list(store, accounts, Some(id));
        if let Some(n) = count {
            assert_eq!(rows.len() as u64, n);
        } else {
            assert!(rows.is_empty());
        }
    }
    tx.commit().unwrap();
}

async fn feature(f: &mut Fixture, on: bool, revision: &[u8]) {
    f.snapshot.enabled = on;
    f.snapshot.revision = ConfigRevision::from_bytes(revision);
    let snapshot = Box::new(f.snapshot.clone());
    reconcile(f, SplitWrite::BeginReconcile { snapshot }).await;
}

async fn reconcile(f: &Fixture, command: SplitWrite) {
    let SplitWriteOutcome::Reconcile(mut p) = f.writer.split_at(command, NOW).await.unwrap() else {
        panic!("begin")
    };
    while !p.ready_to_finish {
        let SplitWriteOutcome::Reconcile(next) = f
            .writer
            .split_at(SplitWrite::ReconcilePage { token: p.token }, NOW)
            .await
            .unwrap()
        else {
            panic!("page")
        };
        assert!(next.processed <= 100);
        p = next;
    }
    let outcome = f
        .writer
        .split_at(SplitWrite::FinishReconcile { token: p.token }, NOW)
        .await
        .unwrap();
    assert!(
        matches!(outcome, SplitWriteOutcome::Finished(Some(ref state)) if state.ready && state.enabled == f.snapshot.enabled)
    );
}

async fn wait_projection(f: &Fixture) {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if f.scalar(INSTALLED) > 0 && f.scalar(READY) == 1 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "writer did not publish the optional count projection"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn bulk(f: &Fixture, additional: usize) {
    let store = Store::open(&f.db).unwrap();
    let tx = store.conn().unchecked_transaction().unwrap();
    tx.execute(
        "WITH RECURSIVE n(id) AS (VALUES(10) UNION ALL SELECT id+1 FROM n WHERE id<?1+9)
        INSERT INTO threads(id,account_id,remote_id,subject,last_date,message_count,unread_count)
        SELECT id,1,'qa-bulk-t-'||id,'QA count page '||id,1700000000+id,1,1 FROM n",
        [additional as i64],
    )
    .unwrap();
    tx.execute_batch("INSERT INTO messages(id,account_id,thread_id,remote_id,subject,date,internal_date,from_json,to_json,body_text,body_fetched_at)
        SELECT id,1,id,'qa-bulk-m-'||id,subject,last_date,last_date*1000,'[]','[]','synthetic',1 FROM threads WHERE id>=10;
        INSERT INTO message_folders SELECT id,1 FROM messages WHERE id>=10;").unwrap();
    tx.commit().unwrap();
}

fn page(index: usize) -> Batch {
    let first = 10 + index * 32;
    let mut batch = Batch::new(1);
    batch.at = Some(NOW + index as i64 + 1);
    batch.upserts = (0..64)
        .map(|i| Envelope {
            remote_id: format!("qa-arrived-{index}-{i}"),
            thread_id: format!("qa-arrived-t-{index}-{i}"),
            folders: vec!["inbox".into()],
            subject: format!("Synthetic page {index} row {i}"),
            date: NOW + index as i64,
            internal_date: (NOW + index as i64) * 1000,
            ..Envelope::default()
        })
        .collect();
    batch.relabels = (first..first + 16)
        .map(|i| Relabel {
            remote_id: format!("qa-bulk-m-{i}"),
            remove_folders: vec!["inbox".into()],
            ..Relabel::default()
        })
        .collect();
    batch.bodies = (first + 16..first + 24)
        .map(|i| {
            (
                format!("qa-bulk-m-{i}"),
                Body {
                    text: "Synthetic downloaded body".into(),
                    ..Body::default()
                },
            )
        })
        .collect();
    batch.deletes = (first + 24..first + 32)
        .map(|i| format!("qa-bulk-m-{i}"))
        .collect();
    batch.state.cursor = Some(Some(format!("qa-provider-cursor-{index}")));
    batch
}

async fn write_page(f: &Fixture, index: usize) -> u128 {
    let batch = page(index);
    let start = Instant::now();
    let result = f.writer.write(batch).await.unwrap();
    let elapsed = start.elapsed().as_nanos();
    assert_eq!((result.upserted, result.deleted), (64, 8));
    elapsed
}

#[tokio::test]
async fn lazy_counts_writer_off_on_raw_wal_restart_off_on() {
    let mut f = Fixture::seeded();
    bulk(&f, 230);
    assert_eq!(
        f.scalar("PRAGMA user_version"),
        rail_core::store::migrations::LATEST_VERSION
    );
    assert_eq!(f.scalar("PRAGMA query_only"), 1);
    write_page(&f, 0).await;
    parity(&f.reader, &[1, 2]);
    assert_eq!(
        f.scalar(INSTALLED),
        0,
        "never-enabled profile installed optional SQL objects"
    );
    feature(&mut f, true, b"first enable").await;
    wait_projection(&f).await;
    f.route(f.route_request(1), NOW + 1).await;
    wait_projection(&f).await;
    for accounts in [vec![], vec![1], vec![2], vec![1, 2], vec![2, 1, 2]] {
        parity(&f.reader, &accounts);
    }
    check_pinned_counts(&f);
    let mut f = f.restart().await;
    assert_projection_dormant(&f);
    let snapshot = Box::new(f.snapshot.clone());
    reconcile(&f, SplitWrite::StartReconcile { snapshot }).await;
    wait_projection(&f).await;
    parity(&f.reader, &[1, 2]);
    feature(&mut f, false, b"disable again").await;
    assert_projection_dormant(&f);
    write_page(&f, 1).await;
    parity(&f.reader, &[1, 2]);
    feature(&mut f, true, b"enabled after further mail").await;
    wait_projection(&f).await;
    parity(&f.reader, &[1, 2]);
    assert_eq!(
        f.scalar("PRAGMA user_version"),
        rail_core::store::migrations::LATEST_VERSION
    );
    assert_eq!(f.scalar("SELECT count(*) FROM pragma_foreign_key_check"), 0);
    f.finish().await;
}

fn assert_projection_dormant(f: &Fixture) {
    assert_eq!(
        f.scalar(
            "SELECT count(*) FROM sqlite_schema WHERE type='trigger'
        AND name GLOB 'rail_count_v1_*' AND tbl_name NOT GLOB 'rail_count_v1_*'"
        ),
        0
    );
    assert_eq!(f.scalar("SELECT count(*) FROM rail_count_v1_seal"), 0);
}

fn check_pinned_counts(f: &Fixture) {
    let pinned = Store::open_reader(&f.db).unwrap();
    let tx = pinned.conn().unchecked_transaction().unwrap();
    let old = splits::view::counts(&tx, &[1, 2]).unwrap();
    let raw = Store::open(&f.db).unwrap();
    raw.conn()
        .execute("DELETE FROM message_folders WHERE message_id=2", [])
        .unwrap();
    assert_eq!(
        splits::view::counts(&tx, &[1, 2]).unwrap(),
        old,
        "WAL reader lost its snapshot"
    );
    let new = splits::view::counts(f.reader.conn(), &[1, 2]).unwrap();
    assert_eq!(new.unsorted, old.unsorted.map(|n| n - 1));
    parity(&f.reader, &[1, 2]);
    tx.commit().unwrap();
    drop(pinned);
    drop(raw);
}

// Both the unmodified historical product and the candidate compile this identical harness.
// Run one mode per invocation; keep every raw page time and report the cost of queued maintenance separately.
#[tokio::test]
#[ignore = "10k-thread, 20-definition serialized writer qualification"]
async fn lazy_counts_real_sync_page_cost() {
    let variant = std::env::var("RAIL_COUNT_QA_VARIANT").expect("baseline or candidate");
    assert!(matches!(variant.as_str(), "baseline" | "candidate"));
    let enabled = std::env::var("RAIL_COUNT_QA_ENABLED")
        .unwrap()
        .parse::<bool>()
        .unwrap();
    let formerly = std::env::var("RAIL_COUNT_QA_FORMERLY_ENABLED")
        .unwrap_or_else(|_| "false".to_string())
        .parse::<bool>()
        .unwrap();
    assert!(!(enabled && formerly));
    let f = cost_fixture(&variant, enabled, formerly).await;
    for i in 0..12 {
        measure_page_cost(&f, i, &variant, enabled, formerly).await;
    }
    parity(&f.reader, &[1, 2]);
    f.finish().await;
}

async fn cost_fixture(variant: &str, enabled: bool, formerly: bool) -> Fixture {
    let mut f = Fixture::seeded();
    let template = f.snapshot.definitions[0].clone();
    f.snapshot.definitions = (1..=20)
        .map(|n| {
            let mut d = template.clone();
            d.id = format!("10000000-0000-4000-8000-{n:012}").parse().unwrap();
            d.name = format!("Group {n:02}");
            d.question = format!("Does this belong in group {n:02}?");
            d.remove_from_unsorted = false;
            d
        })
        .collect();
    if enabled || formerly {
        feature(&mut f, true, b"cost fixture").await;
    }
    bulk(&f, 9997);
    assert_eq!(f.scalar("SELECT count(*) FROM threads"), 10_000);
    if enabled || formerly {
        let source = Store::open(&f.db).unwrap();
        let tx = source.conn().unchecked_transaction().unwrap();
        tx.execute_batch("INSERT INTO split_thread_state(thread_id,incarnation,dirty_revision,prepared_revision,input_hash,completeness)
            SELECT id,printf('20000000-0000-4000-8000-%012d',id),1,1,'fixture-input','complete' FROM threads WHERE id>=10;
            INSERT INTO split_rules(id,account_id,split_id,scope,subject,thread_id,decision,revision,updated_at)
            SELECT printf('30000000-0000-4000-8000-%012d',t.id),t.account_id,d.id,'conversation',t.remote_id,t.id,'include',1,1700000000
            FROM threads t JOIN split_definitions d ON d.position=(t.id-10)%20 WHERE t.id>=10;
            INSERT INTO split_memberships(thread_id,split_id,definition_hash,input_hash,kind,source,removal_safe)
            SELECT r.thread_id,r.split_id,d.definition_hash,'fixture-input','included','conversation',0
            FROM split_rules r JOIN split_definitions d ON r.split_id=d.id WHERE r.thread_id>=10;").unwrap();
        tx.commit().unwrap();
    }
    if (enabled || formerly) && variant == "candidate" {
        wait_projection(&f).await;
    } else {
        assert_eq!(f.scalar(INSTALLED), 0);
    }
    if formerly {
        feature(&mut f, false, b"cost after disabling a used projection").await;
    }
    f
}

fn publication_observer(
    path: std::path::PathBuf,
    observe_publication: bool,
) -> (
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<Instant>,
) {
    let (sent, begin_observation) = std::sync::mpsc::channel();
    let observer = std::thread::spawn(move || {
        let store = Store::open_reader(&path).unwrap();
        begin_observation.recv().unwrap();
        let limit = Instant::now() + Duration::from_secs(120);
        while observe_publication
            && !store
                .conn()
                .query_row(READY, [], |r| r.get::<_, bool>(0))
                .unwrap()
        {
            assert!(Instant::now() < limit, "post-write publication timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
        Instant::now()
    });
    (sent, observer)
}

async fn measure_page_cost(f: &Fixture, i: usize, variant: &str, enabled: bool, formerly: bool) {
    let observe_publication = enabled && variant == "candidate";
    let (sent, observer) = publication_observer(f.db.clone(), observe_publication);
    let ack_ns = write_page(f, i).await;
    let ack_at = Instant::now();
    sent.send(()).unwrap();
    let immediate_start = Instant::now();
    let tx = f.reader.conn().unchecked_transaction().unwrap();
    let immediate = splits::view::counts(&tx, &[1, 2]).unwrap();
    let immediate_ns = immediate_start.elapsed().as_nanos();
    let immediate_ready =
        observe_publication.then(|| tx.query_row(READY, [], |r| r.get::<_, bool>(0)).unwrap());
    tx.commit().unwrap();
    let settled_ns = observer.join().unwrap().duration_since(ack_at).as_nanos();
    let count_start = Instant::now();
    let counts = splits::view::counts(f.reader.conn(), &[1, 2]).unwrap();
    let count_ns = count_start.elapsed().as_nanos();
    assert_eq!(
        immediate, counts,
        "post-acknowledgment and settled counts must agree"
    );
    assert_eq!(counts.unsorted, Some(10_000 + (i as u64 + 1) * 40));
    let db_bytes = std::fs::metadata(&f.db).unwrap().len();
    let wal_bytes = std::fs::metadata(f.db.with_extension("db-wal")).map_or(0, |m| m.len());
    println!(
        "lazy_writer_page {}",
        json!({"variant":variant,"enabled":enabled,"page":i,"warmup":i<2,
        "formerly_enabled":formerly,"ack_ns":ack_ns,"settled_ns":settled_ns,"count_ns":count_ns,
        "immediate_ns":immediate_ns,"immediate_ready":immediate_ready,
        "counts":counts,"db_bytes":db_bytes,"wal_bytes":wal_bytes})
    );
}
