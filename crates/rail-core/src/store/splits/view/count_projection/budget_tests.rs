use rusqlite::Connection;

use super::{TOTALS, budget_only_update, read_sql, state};
use crate::splits::ConfigRevision;
use crate::store::Store;
use crate::store::splits::{test_support, view};

fn published(path: &std::path::Path) -> Store {
    let mut store = Store::open(path).unwrap();
    store.install_split_schema_for_test().unwrap();
    test_support::seed(store.conn(), 1, 1);
    store.conn().execute(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,daily_request_limit)
         VALUES(1,?1,'dispatch',1,1,27)",
        [revision("budget")],
    ).unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
         VALUES(1,1,1700000000,1);
         INSERT INTO split_budget(utc_day,requests_started) VALUES('2026-01-07',27);",
        )
        .unwrap();
    settle(&mut store);
    store
}

#[test]
fn replacing_a_count_trigger_requires_repair_before_counts_are_republished() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = published(&dir.path().join("store.sqlite"));
    store
        .conn()
        .execute_batch(
            "DROP TRIGGER rail_count_v1_src_message_folders_delete;
         CREATE TRIGGER rail_count_v1_src_message_folders_delete
         BEFORE DELETE ON message_folders BEGIN SELECT 1; END",
        )
        .unwrap();
    assert!(read_sql(store.conn()).is_none());
    settle(&mut store);
    store
        .conn()
        .execute("DELETE FROM message_folders WHERE message_id=1", [])
        .unwrap();
    assert_eq!(view::counts(store.conn(), &[1]).unwrap().unsorted, Some(0));
}

#[test]
fn account_payload_version_changes_invalidate_published_counts() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = published(&dir.path().join("store.sqlite"));
    store
        .conn()
        .execute(
            "UPDATE split_accounts SET payload_version=payload_version+1",
            [],
        )
        .unwrap();
    assert!(read_sql(store.conn()).is_none());
    assert!(state(store.conn()).unwrap().unwrap().global);
    assert!(!store.count_projection_step().unwrap());
    assert!(super::dormant(store.conn()));
}

fn revision(settings: &str) -> String {
    ConfigRevision::from_bytes(settings.as_bytes()).to_string()
}

fn settle(store: &mut Store) {
    assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
    assert_eq!(read_sql(store.conn()), Some(TOTALS));
}

#[test]
fn budget_only_change_preserves_counts_and_spent_requests_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let mut conn = published(&path).into_connection();
    assert_eq!(view::counts(&conn, &[1]).unwrap().unsorted, Some(1));
    let tx = conn.transaction().unwrap();
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET daily_request_limit=0,config_revision=?1",
            [revision("unlimited")],
        )
    })
    .unwrap();
    assert_eq!(read_sql(&tx), Some(TOTALS));
    tx.commit().unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();
    assert_eq!(read_sql(store.conn()), Some(TOTALS));
    assert_eq!(
        store
            .conn()
            .query_row(
                "SELECT daily_request_limit,requests_started FROM split_runtime,split_budget",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (0, 27)
    );
}

#[test]
fn generation_change_invalidates_published_counts() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = published(&dir.path().join("store.sqlite")).into_connection();
    let tx = conn.transaction().unwrap();
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET config_revision=?1,generation=generation+1",
            [revision("other")],
        )
    })
    .unwrap();
    assert!(read_sql(&tx).is_none());
}

#[test]
fn budget_only_change_preserves_scan_cursor_and_pending_count_deltas() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = published(&dir.path().join("store.sqlite"));
    for id in 3..=40 {
        test_support::seed(store.conn(), 1, id);
    }
    store
        .conn()
        .execute(
            "UPDATE split_runtime SET config_revision=?1",
            [revision("rescan")],
        )
        .unwrap();
    assert!((0..32).any(|_| {
        store.count_projection_step().unwrap();
        let h = state(store.conn()).unwrap().unwrap();
        h.phase == "scan" && h.cursor.is_some()
    }));
    let cursor = state(store.conn()).unwrap().unwrap().cursor;
    let mut conn = store.into_connection();
    let tx = conn.transaction().unwrap();
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET daily_request_limit=0,config_revision=?1",
            [revision("cap1")],
        )
    })
    .unwrap();
    tx.commit().unwrap();
    let h = state(&conn).unwrap().unwrap();
    assert_eq!(
        (h.phase.as_str(), h.cursor, h.global),
        ("scan", cursor, false)
    );
    let mut store = Store::attached(conn);
    settle(&mut store);

    let mut conn = store.into_connection();
    commit_budget_change_with_pending_delta(&mut conn);
    let mut store = Store::attached(conn);
    settle(&mut store);
    assert_eq!(view::counts(store.conn(), &[1]).unwrap().unsorted, Some(38));
}

fn commit_budget_change_with_pending_delta(conn: &mut Connection) {
    let tx = conn.transaction().unwrap();
    tx.execute("DELETE FROM message_folders WHERE message_id=1", [])
        .unwrap();
    let pending = read_sql(&tx).expect("bounded dirty overlay");
    assert_ne!(pending, TOTALS);
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET daily_request_limit=27,config_revision=?1",
            [revision("cap2")],
        )
    })
    .unwrap();
    assert_eq!(read_sql(&tx), Some(pending));
    assert_eq!(
        tx.query_row("SELECT thread FROM rail_count_v1_dirty", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    tx.commit().unwrap();
}
