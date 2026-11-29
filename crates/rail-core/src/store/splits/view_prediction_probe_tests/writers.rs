use super::*;
use crate::provider::{FolderKind, RemoteFolder};
use crate::store::StoreError;
use crate::store::splits::{ReconcileProgress, SplitWriteOutcome};
use crate::sync::batch::{Batch, BatchOutcome};
use fixture::{Pair, signature};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Schema = Vec<(String, String, Option<String>)>;

#[derive(Clone, Copy)]
struct ExpectedState {
    eligible: u8,
    included: u8,
    removed: u8,
    ready: bool,
}

const CURRENT_STATE: ExpectedState = ExpectedState {
    eligible: 7,
    included: 7,
    removed: 7,
    ready: true,
};
const ARCHIVED_STATE: ExpectedState = ExpectedState {
    eligible: 2,
    included: 2,
    removed: 2,
    ready: true,
};
const DIRTY_STATE: ExpectedState = ExpectedState {
    eligible: 7,
    included: 0,
    removed: 0,
    ready: true,
};
const UNPUBLISHED_STATE: ExpectedState = ExpectedState {
    ready: false,
    ..DIRTY_STATE
};

pub(super) fn run() -> usize {
    let mut n = direct_writers();
    n += queued_writers();
    n += rebuild();
    println!(
        "prediction_probe_writer_scope cohort=small raw_samples_only=true p95_unrun=true lock_occupancy_measured=false s08_complete=false missing=body_fetch,deletion,local_send,snooze_unsnooze_wake,large_writer_storage_distributions"
    );
    n
}

fn schema(conn: &Connection) -> Schema {
    conn.prepare("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn expected_counts(
    config: &SplitSnapshot,
    accounts: &[i64],
    state: ExpectedState,
) -> Result<SplitCounts> {
    let scope = [1, 2, 1]
        .iter()
        .enumerate()
        .fold(0_u8, |mask, (i, account)| {
            if accounts.contains(account) {
                mask | (1 << i)
            } else {
                mask
            }
        });
    let eligible = scope & state.eligible;
    let included = u64::from((eligible & state.included).count_ones());
    Ok(SplitCounts {
        unsorted: Some(u64::from((eligible & !state.removed).count_ones())),
        splits: config
            .definitions
            .iter()
            .map(|definition| (definition.id, state.ready.then_some(included)))
            .collect(),
    })
}

fn post_commit(
    pair: &Pair,
    arm: usize,
    label: &str,
    state: ExpectedState,
    original_schema: &Schema,
) -> usize {
    assert!(pair.stores[arm].conn.is_autocommit());
    let reader = Store::open_reader(&pair.paths[arm]).unwrap();
    assert!(reader.conn.is_autocommit());
    assert_eq!(schema(&reader.conn), *original_schema);
    let before = signature(&reader.conn);
    signature(&pair.stores[arm].conn).assert_same_contents(&before);
    for (scope, accounts) in fixture::SCOPES.into_iter().enumerate() {
        let wanted = expected_counts(&pair.config, accounts, state);
        let listed = fixture::list_oracle(&reader.conn, accounts);
        assert!(
            listed == wanted,
            "{label} arm {arm} scope {scope}: list oracle mismatch"
        );
        let actual = if arm == 0 {
            counts(&reader.conn, accounts)
        } else {
            candidate_counts(&reader.conn, accounts)
        };
        assert!(
            actual == wanted,
            "{label} arm {arm} scope {scope}: count oracle mismatch"
        );
    }
    assert_eq!(
        signature(&reader.conn),
        before,
        "{label}: reader changed state"
    );
    assert!(reader.conn.is_autocommit());
    drop(reader);
    fixture::SCOPES.len()
}

fn split_call(
    store: &mut Store,
    write: &SplitWrite,
    at: i64,
) -> (Result<SplitWriteOutcome>, Duration, Instant) {
    assert!(store.conn.is_autocommit());
    let start = Instant::now();
    let result = store.split_write(write, at);
    let ended = Instant::now();
    let elapsed = ended.duration_since(start);
    assert!(store.conn.is_autocommit());
    (result, elapsed, ended)
}

fn apply_call(
    store: &mut Store,
    batch: &Batch,
    at: i64,
) -> (std::result::Result<BatchOutcome, StoreError>, Duration) {
    assert!(store.conn.is_autocommit());
    let start = Instant::now();
    let result = store.apply(batch, at);
    let elapsed = start.elapsed();
    assert!(store.conn.is_autocommit());
    (result, elapsed)
}

fn sample(path: &str, operation: &str, arm: usize, elapsed: Duration, ok: bool) {
    println!(
        "prediction_probe_writer_sample cohort=small path={path} operation={operation} arm={arm} ok={ok} result_wall_us={} result_wall_ns={} lock_occupancy=false p95_claim=false",
        elapsed.as_micros(),
        elapsed.as_nanos()
    );
}

fn direct_writers() -> usize {
    let mut pair = Pair::for_mail_writes();
    let original_schema = schema(&pair.stores[0].conn);
    let mut n = 0;
    for reason in [
        DirtyReason::LocalFilter,
        DirtyReason::LocalFilter,
        DirtyReason::Semantic,
    ] {
        for arm in 0..pair.stores.len() {
            let write = SplitWrite::MarkDirty {
                threads: vec![1, 2, 3],
                reason,
            };
            let (result, elapsed, _) = split_call(&mut pair.stores[arm], &write, 10);
            result.unwrap();
            sample("direct_store", "MarkDirty", arm, elapsed, true);
            let state = if reason == DirtyReason::Semantic {
                DIRTY_STATE
            } else {
                CURRENT_STATE
            };
            n += post_commit(&pair, arm, "direct-store-commit", state, &original_schema);
        }
        n += pair.lists("direct-store-dirty");
    }
    n + mail_writers()
}

fn folder_batch(kind: FolderKind) -> Batch {
    let mut batch = Batch::new(1);
    batch.folders = Some(vec![RemoteFolder {
        remote_id: "inbox".into(),
        name: "Inbox".into(),
        kind,
        parent: None,
    }]);
    batch
}

fn mail_writers() -> usize {
    let mut pair = Pair::for_mail_writes();
    let original_schema = schema(&pair.stores[0].conn);
    let mut n = 0;
    for kind in [FolderKind::Archive, FolderKind::Inbox] {
        for arm in 0..pair.stores.len() {
            let mut batch = folder_batch(kind);
            let store = &mut pair.stores[arm];
            let before = signature(&store.conn);
            batch.poison = true;
            let (failed, elapsed) = apply_call(store, &batch, 42);
            assert!(failed.is_err());
            sample("direct_store_apply", "folder_poison", arm, elapsed, false);
            before.assert_same_contents(&signature(&store.conn));
            batch.poison = false;
            let (committed, elapsed) = apply_call(store, &batch, 43);
            committed.unwrap();
            sample("direct_store_apply", "folder_commit", arm, elapsed, true);
            let state = if kind == FolderKind::Archive {
                ARCHIVED_STATE
            } else {
                CURRENT_STATE
            };
            n += post_commit(&pair, arm, "mail-batch-commit", state, &original_schema);
        }
        n += pair.lists("real-mail-batch-rollback-and-commit");
    }
    n
}

fn queued_writers() -> usize {
    let pair = Pair::for_mail_writes();
    let original_schema = schema(&pair.stores[0].conn);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut n = 0;
    for (arm, path) in pair.paths.iter().enumerate() {
        let (writer, task) = crate::sync::spawn_writer(path).unwrap();
        runtime.block_on(pair.resume_writer(&writer));
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(queued_calls(&writer, &pair, arm, &original_schema))
        }));
        drop(writer);
        assert!(runtime.block_on(task.finish(Duration::from_secs(5))));
        n += checked.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }
    n + pair.lists("actual-writer-channel-committed")
}

async fn queued_calls(
    writer: &crate::sync::WriterHandle,
    pair: &Pair,
    arm: usize,
    original_schema: &Schema,
) -> usize {
    let write = SplitWrite::MarkDirty {
        threads: vec![1],
        reason: DirtyReason::LocalFilter,
    };
    let start = Instant::now();
    let result = writer.split_at(write, 20).await;
    let elapsed = start.elapsed();
    result.unwrap();
    sample("queue_wait_writer_reply", "split_at", arm, elapsed, true);
    let n = post_commit(
        pair,
        arm,
        "queued-split-commit",
        CURRENT_STATE,
        original_schema,
    );
    let mut batch = folder_batch(FolderKind::Archive);
    batch.at = Some(43);
    let start = Instant::now();
    let result = writer.write(batch).await;
    let elapsed = start.elapsed();
    result.unwrap();
    sample(
        "queue_wait_writer_reply",
        "write_folder",
        arm,
        elapsed,
        true,
    );
    n + post_commit(
        pair,
        arm,
        "queued-batch-commit",
        ARCHIVED_STATE,
        original_schema,
    )
}

fn progress(outcome: SplitWriteOutcome) -> ReconcileProgress {
    let SplitWriteOutcome::Reconcile(progress) = outcome else {
        panic!("reconcile outcome expected")
    };
    assert!(progress.processed <= 100);
    progress
}

fn begin_rebuild(
    pair: &mut Pair,
    totals: &mut [Duration; 2],
    original_schema: &Schema,
) -> (Vec<ReconcileProgress>, usize) {
    let mut states = Vec::new();
    let mut n = 0;
    for (arm, total) in totals.iter_mut().enumerate() {
        let write = SplitWrite::BeginReconcile {
            snapshot: Box::new(pair.config.clone()),
        };
        let (result, elapsed, _) = split_call(&mut pair.stores[arm], &write, 30);
        states.push(progress(result.unwrap()));
        *total += elapsed;
        sample("direct_store_rebuild", "Begin", arm, elapsed, true);
        n += post_commit(
            pair,
            arm,
            "begin-commit",
            UNPUBLISHED_STATE,
            original_schema,
        );
        storage(pair, arm, "post-begin-commit", original_schema);
    }
    (states, n)
}

fn rebuild() -> usize {
    let mut pair = Pair::new(false);
    let original_schema = schema(&pair.stores[0].conn);
    for arm in 0..pair.stores.len() {
        storage(&pair, arm, "seed-checkpointed-reopened", &original_schema);
    }
    let mut totals = [Duration::ZERO; 2];
    let start = Instant::now();
    let (mut states, mut n) = begin_rebuild(&mut pair, &mut totals, &original_schema);
    n += pair.lists("rebuild-unpublished");
    for _ in 0..1000 {
        if states.iter().all(|state| state.ready_to_finish) {
            break;
        }
        n += rebuild_page(&mut pair, &mut states, &mut totals, &original_schema);
        n += pair.lists("rebuild-page-unpublished");
    }
    assert!(states.iter().all(|state| state.ready_to_finish));
    let (checks, ended) = finish_rebuild(&mut pair, states, &mut totals, &original_schema);
    n += checks;
    println!(
        "prediction_probe_rebuild_interval paired_first_begin_to_last_finish_result_wall_us={} includes_intervening_assertions_observers_other_arm=true writer_lock_claim=false",
        ended.duration_since(start).as_micros()
    );
    for (arm, total) in totals.iter().enumerate() {
        println!(
            "prediction_probe_rebuild_calls cohort=small arm={arm} begin_page_finish_sum_ns={} writer_lock_claim=false p95_claim=false",
            total.as_nanos()
        );
    }
    n += pair.lists("rebuild-published");
    n + final_checkpoint(&pair, &original_schema)
}

fn rebuild_page(
    pair: &mut Pair,
    states: &mut [ReconcileProgress],
    totals: &mut [Duration; 2],
    original_schema: &Schema,
) -> usize {
    let mut n = 0;
    for (arm, state) in states.iter_mut().enumerate() {
        if !state.ready_to_finish {
            let write = SplitWrite::ReconcilePage {
                token: state.token.clone(),
            };
            let (result, elapsed, _) = split_call(&mut pair.stores[arm], &write, 31);
            *state = progress(result.unwrap());
            totals[arm] += elapsed;
            sample("direct_store_rebuild", "Page", arm, elapsed, true);
            n += post_commit(pair, arm, "page-commit", UNPUBLISHED_STATE, original_schema);
            storage(pair, arm, "post-page-commit", original_schema);
        }
    }
    n
}

fn finish_rebuild(
    pair: &mut Pair,
    states: Vec<ReconcileProgress>,
    totals: &mut [Duration; 2],
    original_schema: &Schema,
) -> (usize, Instant) {
    let mut n = 0;
    let mut last_result = None;
    for (arm, state) in states.into_iter().enumerate() {
        let write = SplitWrite::FinishReconcile { token: state.token };
        let (result, elapsed, ended) = split_call(&mut pair.stores[arm], &write, 32);
        last_result = Some(ended);
        assert!(matches!(
            result.unwrap(),
            SplitWriteOutcome::Finished(Some(_))
        ));
        totals[arm] += elapsed;
        sample("direct_store_rebuild", "Finish", arm, elapsed, true);
        // Mirroring replaces the seed's synthetic question hashes; cached answers are stale.
        n += post_commit(pair, arm, "finish-commit", DIRTY_STATE, original_schema);
        storage(pair, arm, "post-finish-pre-checkpoint", original_schema);
    }
    (n, last_result.expect("both rebuild arms must finish"))
}

fn storage(pair: &Pair, arm: usize, state: &str, original_schema: &Schema) {
    let conn = &pair.stores[arm].conn;
    assert!(conn.is_autocommit());
    assert_eq!(schema(conn), *original_schema);
    let page_size: i64 = conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    let page_count: i64 = conn
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    let freelist: i64 = conn
        .query_row("PRAGMA freelist_count", [], |row| row.get(0))
        .unwrap();
    assert!(page_size > 0 && page_count >= 0 && freelist >= 0 && freelist <= page_count);
    let main_bytes = std::fs::metadata(&pair.paths[arm]).unwrap().len();
    let mut wal = pair.paths[arm].as_os_str().to_os_string();
    wal.push("-wal");
    let wal_bytes = wal_bytes(&PathBuf::from(wal));
    println!(
        "prediction_probe_storage cohort=small arm={arm} state={state} page_size={page_size} page_count={page_count} freelist_count={freelist} main_file_bytes={main_bytes} wal_file_bytes={wal_bytes:?} physical_budget_assertion=false"
    );
}

fn wal_bytes(path: &Path) -> Option<u64> {
    match std::fs::metadata(path) {
        Ok(metadata) => Some(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("WAL metadata failed: {error}"),
    }
}

fn final_checkpoint(pair: &Pair, original_schema: &Schema) -> usize {
    let mut n = 0;
    for (arm, store) in pair.stores.iter().enumerate() {
        assert!(store.conn.is_autocommit());
        let before = signature(&store.conn);
        let checkpoint: (i64, i64, i64) = store
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        println!("prediction_probe_checkpoint arm={arm} result={checkpoint:?}");
        assert_eq!(checkpoint, (0, 0, 0));
        before.assert_same_contents(&signature(&store.conn));
        storage(pair, arm, "final-explicit-checkpoint", original_schema);
        n += post_commit(
            pair,
            arm,
            "checkpoint-complete",
            DIRTY_STATE,
            original_schema,
        );
    }
    n
}
