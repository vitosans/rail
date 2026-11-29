//! Query publication through real repository commands; writer scheduling is tested separately.

use super::*;
use crate::store::splits::test_support::write;
use crate::store::splits::{
    ReconcilePhase, ReconcileProgress, begin_reconcile, finish_reconcile, reconcile_page,
};

fn published_fixture() -> (Store, SplitSnapshot) {
    let (mut conn, config) = crate::store::splits::test_support::fixture();
    for id in 3..=123 {
        add_thread(&conn, 1, id);
    }
    conn.execute_batch(
        "UPDATE split_thread_state SET prepared_revision=dirty_revision,
        input_hash='input-current',completeness='complete'",
    )
    .unwrap();
    prediction(&conn, 1, config.definitions[0].id);
    include(&conn, 3, config.definitions[0].id);
    project(&mut conn, &(1..=123).collect::<Vec<_>>());
    (Store::attached(conn), config)
}

fn reach_scan(conn: &mut Connection, mut progress: ReconcileProgress) -> ReconcileProgress {
    for _ in 0..1000 {
        if progress.phase == ReconcilePhase::Scan {
            return progress;
        }
        progress = write(conn, |tx| reconcile_page(tx, &progress.token));
    }
    panic!("synthetic cleanup did not reach scanning");
}

fn publish(conn: &mut Connection, mut progress: ReconcileProgress) {
    for _ in 0..1000 {
        if progress.ready_to_finish
            && write(conn, |tx| finish_reconcile(tx, &progress.token)).is_some()
        {
            return;
        }
        progress = write(conn, |tx| reconcile_page(tx, &progress.token));
        assert!(progress.processed <= 100);
        assert!(!runtime(conn).unwrap().ready);
    }
    panic!("synthetic reconciliation did not publish");
}

fn assert_hidden(store: &Store, split: SplitId, fallback: u64) {
    assert!(page_ids(store, &query(Some(split), &[1, 2]), PageAt::First).is_empty());
    let result = counts(&store.conn, &[1, 2]).unwrap();
    assert_eq!(result.splits[&split], None);
    assert_eq!(result.unsorted, Some(fallback));
}

#[test]
fn split_query_finish_publishes_fresh_sets_after_real_paged_dirty_drain() {
    let (mut store, mut config) = published_fixture();
    let split = config.definitions[0].id;
    assert_view(&store.conn, &[1, 2], Some(split), &[1, 3]);
    config.revision = ConfigRevision::from_bytes(b"query-paged-presentation");
    config.definitions[0].name = "Renamed locally".into();
    let progress = write(&mut store.conn, |tx| begin_reconcile(tx, &config));
    assert_hidden(&store, split, 123);
    let progress = reach_scan(&mut store.conn, progress);
    let progress = write(&mut store.conn, |tx| reconcile_page(tx, &progress.token));
    assert_eq!(progress.processed, 100);
    assert_hidden(&store, split, 123);
    write(&mut store.conn, |tx| {
        tx.execute("DELETE FROM message_folders WHERE message_id=2", [])?;
        mark_dirty(tx, &[1], DirtyReason::Semantic)?;
        mark_dirty(tx, &[2], DirtyReason::Eligibility)
    });
    assert!(write(&mut store.conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    assert_hidden(&store, split, 122);
    publish(&mut store.conn, progress);
    assert!(runtime(&store.conn).unwrap().ready);
    assert_view(&store.conn, &[1, 2], Some(split), &[3]);
    let unsorted: Vec<_> = (1..=123).filter(|id| ![2, 3].contains(id)).collect();
    assert_view(&store.conn, &[1, 2], None, &unsorted);
    assert_eq!(
        page_ids(&store, &query(Some(split), &[1, 2]), PageAt::First),
        [3]
    );
}

#[test]
fn split_query_stale_finish_after_new_snapshot_or_disable_cannot_reopen_old_rows() {
    let (mut store, mut config) = published_fixture();
    let split = config.definitions[0].id;
    let first = write(&mut store.conn, |tx| begin_reconcile(tx, &config));
    config.revision = ConfigRevision::from_bytes(b"query-newer-presentation");
    config.definitions[0].name = "New presentation".into();
    let second = write(&mut store.conn, |tx| begin_reconcile(tx, &config));
    assert_eq!(first.token.generation, second.token.generation);
    assert_ne!(first.token.rebuild_id, second.token.rebuild_id);
    let tx = store.conn.transaction().unwrap();
    assert!(matches!(
        reconcile_page(&tx, &first.token),
        Err(SplitStoreError::Conflict)
    ));
    assert!(matches!(
        finish_reconcile(&tx, &first.token),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_hidden(&store, split, 123);
    config.enabled = false;
    config.revision = ConfigRevision::from_bytes(b"query-disabled-rebuild");
    let disabled = write(&mut store.conn, |tx| begin_reconcile(tx, &config));
    let tx = store.conn.transaction().unwrap();
    assert!(matches!(
        finish_reconcile(&tx, &second.token),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_hidden(&store, split, 123);
    publish(&mut store.conn, disabled);
    assert!(!runtime(&store.conn).unwrap().enabled);
    assert_view(&store.conn, &[1, 2], Some(split), &[]);
    assert_view(&store.conn, &[1, 2], None, &(1..=123).collect::<Vec<_>>());
}
