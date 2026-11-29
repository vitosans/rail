use super::fixture::{Pair, SCOPES, list_oracle};
use super::*;

fn settle(store: &mut Store) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while store.count_projection_step().unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "projection did not converge"
        );
    }
}

fn check(store: &Store, fast: bool) {
    let conn = store.conn();
    assert_eq!(count_projection::read_sql(conn).is_some(), fast);
    for (scope, accounts) in SCOPES.into_iter().enumerate() {
        assert!(
            counts(conn, accounts) == list_oracle(conn, accounts),
            "count differs from list oracle for scope {scope}"
        );
    }
}

#[test]
fn unknown_source_conflicts_prevent_activation_and_reseal() {
    for before_activation in [true, false] {
        let mut pair = Pair::new(false);
        let store = &mut pair.stores[1];
        if !before_activation {
            settle(store);
            check(store, true);
        }
        let raw = Connection::open(&pair.paths[1]).unwrap();
        raw.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA recursive_triggers=OFF;
            UPDATE messages SET subject='indexed' WHERE id=1;
            CREATE UNIQUE INDEX extra_source_owner ON messages(lower(subject) COLLATE NOCASE) WHERE subject<>'';
            INSERT OR REPLACE INTO messages(id,account_id,thread_id,remote_id,subject,internal_date)
            VALUES(100,2,2,'different-remote','INDEXED',1);").unwrap();
        assert_eq!(
            raw.query_row("SELECT count(*) FROM messages WHERE id=1", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        check(store, false);
        let cookie: i64 = raw
            .pragma_query_value(None, "schema_version", |r| r.get(0))
            .unwrap();
        assert!(!store.count_projection_step().unwrap());
        check(store, false);
        assert_eq!(
            raw.pragma_query_value(None, "schema_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            cookie
        );
        assert_eq!(
            count_projection::installed(store.conn()),
            !before_activation
        );
        raw.execute_batch("DROP INDEX extra_source_owner").unwrap();
        settle(store);
        check(store, true);
    }
}

#[test]
fn unrelated_schema_changes_and_missing_dirty_table_rebuild_from_sources() {
    let mut pair = Pair::new(false);
    let store = &mut pair.stores[1];
    settle(store);
    let raw = Connection::open(&pair.paths[1]).unwrap();
    raw.execute_batch("CREATE INDEX extra_nonunique ON messages(subject)")
        .unwrap();
    check(store, false);
    settle(store);
    check(store, true);
    raw.execute_batch("DROP TABLE rail_count_v1_dirty").unwrap();
    check(store, false);
    assert!(
        raw.execute(
            "UPDATE messages SET subject='before recovery' WHERE id=1",
            []
        )
        .is_err()
    );
    let mut reopened = Store::open(&pair.paths[1]).unwrap();
    // An already-open SQLite connection can retain a failed prepare from the broken
    // schema until it steps a statement or reopens. Check both ordinary legacy paths.
    let reopened_raw = Connection::open(&pair.paths[1]).unwrap();
    reopened_raw
        .execute(
            "UPDATE messages SET subject='new legacy writer' WHERE id=1",
            [],
        )
        .unwrap();
    let repaired: bool = raw
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name='rail_count_v1_dirty')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(repaired);
    raw.execute(
        "UPDATE messages SET subject='after recovery' WHERE id=1",
        [],
    )
    .unwrap();
    check(&reopened, false);
    settle(&mut reopened);
    check(&reopened, true);
}

#[test]
fn conflicting_incarnation_replacement_dirties_both_owners() {
    let mut pair = Pair::new(false);
    let store = &mut pair.stores[1];
    settle(store);
    let raw = Connection::open(&pair.paths[1]).unwrap();
    raw.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA recursive_triggers=OFF;
        INSERT OR REPLACE INTO split_thread_state(thread_id,incarnation,dirty_revision,prepared_revision,input_hash,completeness)
        SELECT 2,incarnation,dirty_revision,prepared_revision,input_hash,completeness FROM split_thread_state WHERE thread_id=1").unwrap();
    check_pending(store);
    let owners: Vec<i64> = raw
        .prepare("SELECT thread FROM rail_count_v1_dirty ORDER BY thread")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(owners, [1, 2]);
    settle(store);
    check(store, true);
}

#[test]
fn dense_thread_commits_and_recovers_after_shrinking() {
    let mut pair = Pair::new(false);
    let store = &mut pair.stores[1];
    settle(store);
    let raw = Connection::open(&pair.paths[1]).unwrap();
    raw.execute_batch(
        "WITH RECURSIVE ids(n) AS (VALUES(1000) UNION ALL SELECT n+1 FROM ids WHERE n<1511)
        INSERT INTO messages(id,account_id,thread_id,remote_id,internal_date)
        SELECT n,1,1,printf('dense-%d',n),1 FROM ids",
    )
    .unwrap();
    assert_eq!(
        raw.query_row("SELECT count(*) FROM messages WHERE thread_id=1", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        513
    );
    check(store, false);
    assert!(matches!(
        store.count_projection_step(),
        Err(rusqlite::Error::InvalidQuery)
    ));
    check(store, false);
    raw.execute("DELETE FROM messages WHERE id=1511", [])
        .unwrap();
    settle(store);
    check(store, true);
}

fn check_pending(store: &Store) {
    assert!(
        count_projection::read_sql(store.conn())
            .unwrap()
            .starts_with("/* pending */")
    );
    check(store, true);
}

#[test]
fn pending_read_subtracts_old_accounts_and_adds_live_eligible_threads_in_one_snapshot() {
    let mut pair = Pair::new(false);
    settle(&mut pair.stores[1]);
    pair.both("PRAGMA foreign_keys=OFF; UPDATE threads SET account_id=2 WHERE id=3;
        DELETE FROM message_folders WHERE message_id=1;
        DELETE FROM split_thread_state WHERE thread_id=2;
        INSERT INTO threads(id,account_id,remote_id) VALUES(-20,1,'adding');
        INSERT INTO messages(id,account_id,thread_id,remote_id,internal_date) VALUES(-20,1,-20,'adding',1);
        INSERT INTO message_folders(message_id,folder_id) VALUES(-20,1);");
    let store = &pair.stores[1];
    let before = super::fixture::signature(store.conn());
    check_pending(store);
    for scope in SCOPES {
        assert_eq!(
            counts(store.conn(), scope),
            counts(pair.stores[0].conn(), scope)
        );
    }
    assert_eq!(before, super::fixture::signature(store.conn()));
    let expected = counts(store.conn(), &[1, 2]).unwrap();
    let raw = Connection::open(&pair.paths[1]).unwrap();
    let result = counts_with_phase(store.conn(), &[1, 2], |_, phase| {
        if matches!(phase, CountPhase::HeaderRead) {
            raw.execute("DELETE FROM message_folders WHERE message_id=-20", [])
                .unwrap();
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(result, expected);
    assert_ne!(counts(store.conn(), &[1, 2]).unwrap(), expected);
    check_pending(store);
}

#[test]
fn pending_read_bounds_dirty_owners_and_rejects_damaged_totals_or_contributions() {
    let mut pair = Pair::new(false);
    let store = &mut pair.stores[1];
    settle(store);
    let raw = Connection::open(&pair.paths[1]).unwrap();
    raw.execute_batch(
        "WITH RECURSIVE keys(n) AS (VALUES(100) UNION ALL SELECT n+1 FROM keys WHERE n<227)
        INSERT INTO threads(id,account_id,remote_id) SELECT n,1,printf('pending-%d',n) FROM keys;
        INSERT INTO messages(id,account_id,thread_id,remote_id,internal_date)
        SELECT id,1,id,remote_id,1 FROM threads WHERE id>=100;
        INSERT INTO message_folders(message_id,folder_id) SELECT id,1 FROM messages WHERE id>=100",
    )
    .unwrap();
    check_pending(store);
    raw.execute(
        "INSERT INTO threads(id,account_id,remote_id) VALUES(228,1,'pending-228')",
        [],
    )
    .unwrap();
    check(store, false);
    assert!(store.count_projection_step().unwrap());
    let (advanced, pending): (i64, i64) = raw
        .query_row(
            "SELECT
        (SELECT sum(inbox) FROM rail_count_v1_thread WHERE thread>=100),
        (SELECT count(*) FROM rail_count_v1_dirty)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((advanced, pending), (16, 113));
    check_pending(store);
    raw.execute("DELETE FROM rail_count_v1_thread WHERE thread=1", [])
        .unwrap();
    check(store, false);
    settle(store);
    raw.execute("DELETE FROM message_folders WHERE message_id=1", [])
        .unwrap();
    check_pending(store);
    assert!(raw.execute("DELETE FROM rail_count_v1_total", []).unwrap() > 0);
    check(store, false);
    settle(store);
    check(store, true);
}

fn source_trigger_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name GLOB 'rail_count_v1_*' AND tbl_name NOT GLOB 'rail_count_v1_*'",[],|r|r.get(0)).unwrap()
}

#[test]
fn retirement_is_atomic_and_legacy_writes_stay_canonical_until_fully_rebuilt() {
    let mut pair = Pair::new(false);
    let path = &pair.paths[1];
    let store = &mut pair.stores[1];
    settle(store);
    let raw = Connection::open(path).unwrap();
    let other = Connection::open(path).unwrap();
    let attached = source_trigger_count(&raw);
    assert!(attached > 0);
    let pinned = Store::open_reader(path).unwrap();
    let pinned_tx = pinned.conn().unchecked_transaction().unwrap();
    let old = counts(&pinned_tx, &[1, 2]).unwrap();
    let mut prepared = raw
        .prepare("DELETE FROM message_folders WHERE message_id=?1")
        .unwrap();
    assert_retirement_rollback(&raw, &other, attached);
    check(store, true);
    raw.execute_batch("UPDATE split_runtime SET enabled=0")
        .unwrap();
    let mut reopened = Store::open(path).unwrap();
    assert_reopen_keeps_retired_schema(&raw, path);
    assert_eq!(prepared.execute([1]).unwrap(), 1);
    raw.execute_batch(
        "UPDATE split_runtime SET enabled=1,ready=1; UPDATE split_runtime SET enabled=0;",
    )
    .unwrap();
    other
        .execute_batch(
            "UPDATE threads SET account_id=2 WHERE id=3;
        UPDATE split_runtime SET enabled=1,ready=1;",
        )
        .unwrap();
    check(&reopened, false);
    assert_eq!(counts(&pinned_tx, &[1, 2]).unwrap(), old);
    assert_ne!(counts(reopened.conn(), &[1, 2]).unwrap(), old);
    pinned_tx.commit().unwrap();
    assert!(reopened.count_projection_step().unwrap());
    assert_eq!(source_trigger_count(&raw), attached);
    check(&reopened, false);
    settle(&mut reopened);
    check(&reopened, true);
}

fn assert_retirement_rollback(writer: &Connection, reader: &Connection, attached: i64) {
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE split_runtime SET enabled=0")
        .unwrap();
    assert!(count_projection::retire(writer).unwrap());
    assert_eq!(source_trigger_count(writer), 0);
    assert_eq!(source_trigger_count(reader), attached);
    writer.execute_batch("ROLLBACK").unwrap();
    assert!(!count_projection::dormant(writer));
}

fn assert_reopen_keeps_retired_schema(raw: &Connection, path: &std::path::Path) {
    assert!(count_projection::dormant(raw));
    assert_eq!(source_trigger_count(raw), 0);
    assert_eq!(
        raw.query_row("SELECT count(*) FROM rail_count_v1_seal", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let schema: i64 = raw
        .pragma_query_value(None, "schema_version", |r| r.get(0))
        .unwrap();
    drop(Store::open(path).unwrap());
    assert_eq!(
        schema,
        raw.pragma_query_value(None, "schema_version", |r| r.get::<_, i64>(0))
            .unwrap()
    );
}

#[test]
fn disabled_source_writes_survive_missing_optional_metadata_and_unknown_reenable_schema() {
    let mut pair = Pair::new(false);
    let store = &mut pair.stores[1];
    settle(store);
    let raw = Connection::open(&pair.paths[1]).unwrap();
    raw.execute_batch(
        "CREATE UNIQUE INDEX unknown_conflict ON threads(lower(remote_id),account_id);
         UPDATE split_runtime SET enabled=0;",
    )
    .unwrap();
    assert!(!store.count_projection_step().unwrap());
    raw.execute_batch(
        "DROP TABLE rail_count_v1_dirty;
        DELETE FROM message_folders WHERE message_id=1;
        UPDATE split_runtime SET enabled=1,ready=1;",
    )
    .unwrap();
    assert!(!store.count_projection_step().unwrap());
    assert_eq!(source_trigger_count(&raw), 0);
    check(store, false);
    raw.execute_batch("DROP INDEX unknown_conflict").unwrap();
    settle(store);
    check(store, true);
    assert!(source_trigger_count(&raw) > 0);
}

#[tokio::test]
async fn dormant_writer_requires_a_fresh_grant_before_rebuilding_counts() {
    use std::time::{Duration, Instant};
    let mut pair = Pair::new(false);
    settle(&mut pair.stores[1]);
    let raw = Connection::open(&pair.paths[1]).unwrap();
    assert!(source_trigger_count(&raw) > 0);
    let (writer, task) = crate::sync::writer::spawn_writer(&pair.paths[1]).unwrap();
    assert_eq!(source_trigger_count(&raw), 0);
    // Opening an ordinary connection to still-enabled legacy state cannot resume the worker.
    drop(Store::open(&pair.paths[1]).unwrap());
    raw.execute_batch(
        "DELETE FROM message_folders WHERE message_id=1;
        UPDATE split_runtime SET enabled=1,ready=1;",
    )
    .unwrap();
    // A legacy client's update cannot restart periodic work or install source triggers.
    writer.sync_accounts(vec![]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(550)).await;
    assert_eq!(source_trigger_count(&raw), 0);
    assert!(count_projection::dormant(&raw));

    writer
        .split_at(
            SplitWrite::Reconcile {
                snapshot: Box::new(pair.config.clone()),
            },
            1,
        )
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while count_projection::read_sql(&raw).is_none() {
        assert!(
            Instant::now() < deadline,
            "authorized re-enable failed to republish"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    check(&pair.stores[1], true);
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}
