use rusqlite::{Connection, params};

use super::{TOTALS, budget_only_update, read_sql, shape, state};
use crate::store::Store;
use crate::store::splits::{test_support, view};

fn published_v15(path: &std::path::Path) -> Store {
    let mut store = Store::open_at_version(path, 15).unwrap();
    test_support::seed(store.conn(), 1, 1);
    let config = test_support::snapshot();
    store.conn().execute(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,model,daily_request_limit)
         VALUES(1,?1,'dispatch',1,1,?2,27)",
        params![config.revision.to_string(), config.model],
    ).unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO split_accounts VALUES(1);
         INSERT INTO split_budget VALUES('2026-01-07',27);",
        )
        .unwrap();
    assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
    assert_eq!(read_sql(store.conn()), Some(TOTALS));
    store
}

#[test]
fn split_reward_upgrade_keeps_warm_counts_for_each_prediction_layout() {
    use crate::store::{migrations, splits::prediction_version};
    for versioned in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let mut conn = published_v15(&path).into_connection();
        migrations::legacy::migrate_up_to(&mut conn, 18).unwrap();
        if versioned {
            prediction_version::ensure_installed(&conn).unwrap();
        }
        for version in [19, 20, 21] {
            migrations::legacy::migrate_up_to(&mut conn, version).unwrap();
            assert_eq!(
                conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                    .unwrap(),
                version
            );
            assert!(super::supported_sources(&conn).unwrap());
            assert_eq!(read_sql(&conn), Some(TOTALS));
            assert_eq!(view::counts(&conn, &[1]).unwrap().unsorted, Some(1));
        }
        drop(conn);
        assert_eq!(read_sql(Store::open(&path).unwrap().conn()), Some(TOTALS));
    }
}

#[test]
fn split_reward_count_sources_recognize_fresh_layouts_and_reject_custom_conflicts() {
    use crate::store::{migrations, splits::prediction_version};
    for version in [19, 20, 21] {
        for versioned in [false, true] {
            let mut conn = rusqlite::Connection::open_in_memory().unwrap();
            migrations::legacy::migrate_up_to(&mut conn, version).unwrap();
            if versioned {
                prediction_version::install_objects(&conn).unwrap();
            }
            assert!(super::supported_sources(&conn).unwrap());
            conn.execute_batch(
                "CREATE UNIQUE INDEX unexpected_conflict ON split_thread_state(input_hash)",
            )
            .unwrap();
            assert!(!super::supported_sources(&conn).unwrap());
        }
    }
}

#[test]
fn opted_in_split_schema_uses_complete_count_sources_without_upgrading_mail() {
    use crate::store::{migrations, splits::prediction_version};
    for versioned in [false, true] {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        migrations::migrate(&mut conn).unwrap();
        assert!(!super::supported_sources(&conn).unwrap());
        let tx = conn.transaction().unwrap();
        migrations::install_split_schema(&tx).unwrap();
        if versioned {
            prediction_version::install_objects(&tx).unwrap();
        }
        assert_eq!(
            tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            12
        );
        assert!(super::supported_sources(&tx).unwrap());
        tx.execute_batch("SAVEPOINT removed_fence; DROP TRIGGER split_invalidate_body")
            .unwrap();
        assert!(!super::supported_sources(&tx).unwrap());
        tx.execute_batch("ROLLBACK TO removed_fence; RELEASE removed_fence")
            .unwrap();
        assert!(super::supported_sources(&tx).unwrap());
        tx.execute_batch("CREATE UNIQUE INDEX unexpected_owner ON split_thread_state(input_hash)")
            .unwrap();
        assert!(!super::supported_sources(&tx).unwrap());
    }
}

#[test]
fn split_prediction_metadata_setup_propagates_count_schema_failures() {
    use crate::store::{migrations, splits::prediction_version};
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    migrations::migrate(&mut conn).unwrap();
    let tx = conn.transaction().unwrap();
    migrations::install_split_schema(&tx).unwrap();
    tx.execute_batch("CREATE TABLE rail_count_v1_state(id INTEGER PRIMARY KEY)")
        .unwrap();
    assert!(prediction_version::ensure_installed(&tx).is_err());
    assert!(!prediction_version::installed(&tx).unwrap());
}

#[test]
fn split_budget_upgrade_preserves_published_counts_and_spent_requests() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let old = published_v15(&path);
    let triggers = shape(old.conn()).unwrap();
    drop(old);

    let mut conn = Store::open(&path).unwrap().into_connection();
    let prior_objects = super::definition_digest(&conn,"SELECT type,name,tbl_name,sql FROM main.sqlite_schema
        WHERE name GLOB 'rail_count_v1_*' AND name NOT GLOB 'rail_count_v1_personal_*' ORDER BY type,name").unwrap();
    assert_eq!(prior_objects, triggers);
    assert_eq!(read_sql(&conn), Some(TOTALS));
    assert_eq!(view::counts(&conn, &[1]).unwrap().unsorted, Some(1));
    let persisted: (i64, i64, Option<i64>) = conn.query_row(
        "SELECT daily_request_limit,requests_started,provider_retry_after FROM split_runtime,split_budget WHERE utc_day='2026-01-07'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(persisted, (27, 27, None));
    for invalid in [-1, 10_001] {
        assert!(
            conn.execute("UPDATE split_runtime SET daily_request_limit=?1", [invalid])
                .is_err()
        );
    }
    assert!(
        conn.execute("UPDATE split_runtime SET provider_retry_after=-1", [])
            .is_err()
    );

    assert_only_budget_changes_preserve_counts(&mut conn);
    drop(conn);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(read_sql(reopened.conn()), Some(TOTALS));
    assert_eq!(
        reopened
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

fn assert_only_budget_changes_preserve_counts(conn: &mut Connection) {
    let tx = conn.transaction().unwrap();
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET daily_request_limit=0,config_revision='unlimited'",
            [],
        )
    })
    .unwrap();
    assert_eq!(read_sql(&tx), Some(TOTALS));
    tx.commit().unwrap();
    let tx = conn.transaction().unwrap();
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET config_revision='other',generation=generation+1",
            [],
        )
    })
    .unwrap();
    assert!(read_sql(&tx).is_none());
    tx.rollback().unwrap();
}

#[test]
fn split_budget_upgrade_keeps_the_longest_current_provider_wait() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let old = published_v15(&path);
    let conn = old.conn();
    let now: i64 = conn
        .query_row("SELECT unixepoch()", [], |row| row.get(0))
        .unwrap();
    seed_provider_retries(conn, now);
    drop(old);
    let migrated = Store::open(&path).unwrap();
    let deadline: Option<i64> = migrated
        .conn()
        .query_row(
            "SELECT provider_retry_after FROM split_runtime WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(deadline, Some(now + 600));
    let recovery: (i64, Option<String>) = migrated
        .conn()
        .query_row(
            "SELECT retry_at,probe_lease_id FROM split_provider_recovery",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(recovery, (now + 1800, None));
}

fn seed_provider_retries(conn: &Connection, now: i64) {
    for (thread, generation, reason, delay) in [
        (3, 0, "rate_limited", 600),
        (4, 0, "rate_limited", 300),
        (5, 0, "rate_limited", -100),
        (6, 1, "rate_limited", 1200),
        (7, 0, "service_unavailable", 1800),
        (8, 1, "service_unavailable", 2400),
    ] {
        test_support::seed(conn, 1, thread);
        conn.execute(
            "INSERT INTO split_thread_state(thread_id,incarnation) VALUES(?1,?2)",
            params![thread, format!("test-{thread}")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO split_jobs(thread_id,state,generation,error_code,next_attempt_at)
            VALUES(?1,'retry',?2,?3,?4)",
            params![thread, generation, reason, now + delay],
        )
        .unwrap();
    }
}

#[test]
fn split_budget_upgrade_leaves_a_stale_count_cache_for_normal_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let old = published_v15(&path);
    old.conn()
        .execute_batch("DROP TRIGGER rail_count_v1_src_split_runtime_old")
        .unwrap();
    assert!(read_sql(old.conn()).is_none());
    drop(old);
    let mut store = Store::open(&path).unwrap();
    assert!(read_sql(store.conn()).is_none());
    assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
    assert_eq!(read_sql(store.conn()), Some(TOTALS));
}

#[test]
fn split_budget_upgrade_preserves_scan_cursor_and_pending_count_deltas() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    drop(published_v15(&path));
    let mut store = Store::open(&path).unwrap();
    for id in 3..=40 {
        test_support::seed(store.conn(), 1, id);
    }
    store
        .conn()
        .execute("UPDATE split_runtime SET config_revision='rescan'", [])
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
            "UPDATE split_runtime SET daily_request_limit=0,config_revision='cap1'",
            [],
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
    assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
    assert_eq!(read_sql(store.conn()), Some(TOTALS));

    let mut conn = store.into_connection();
    commit_budget_change_with_pending_delta(&mut conn);
    let mut store = Store::attached(conn);
    assert!((0..4).any(|_| !store.count_projection_step().unwrap()));
    assert_eq!(read_sql(store.conn()), Some(TOTALS));
}

fn commit_budget_change_with_pending_delta(conn: &mut Connection) {
    let tx = conn.transaction().unwrap();
    tx.execute("DELETE FROM message_folders WHERE message_id=1", [])
        .unwrap();
    let pending = read_sql(&tx).expect("bounded dirty overlay");
    assert_ne!(pending, TOTALS);
    budget_only_update(&tx, || {
        tx.execute(
            "UPDATE split_runtime SET daily_request_limit=27,config_revision='cap2'",
            [],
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
