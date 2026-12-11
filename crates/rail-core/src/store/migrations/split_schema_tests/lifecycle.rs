use rusqlite::Connection;

use super::super::{
    LATEST_VERSION, apply_migration, install_split_schema, splits_installed, uninstall_split_schema,
};
use crate::store::{Store, StoreError};

fn mail_and_consent(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO accounts(id,name,kind,address) VALUES(1,'A','gmail','a@example.test');
         INSERT INTO threads(id,account_id,remote_id) VALUES(11,1,'thread');
         INSERT INTO messages(id,account_id,thread_id,remote_id) VALUES(33,1,11,'mail');
         INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
             VALUES(1,2,1700000000,3);
         INSERT INTO split_thread_state(thread_id,incarnation) VALUES(11,'first');
         INSERT INTO split_verified_bodies(message_id) VALUES(33);",
    )
    .unwrap();
}

fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn account_consent_requires_a_timestamp_and_both_versions() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    mail_and_consent(&tx);
    tx.execute("DELETE FROM split_accounts", []).unwrap();
    for sql in [
        "INSERT INTO split_accounts(account_id) VALUES(1)",
        "INSERT INTO split_accounts VALUES(1,0,123,1)",
        "INSERT INTO split_accounts VALUES(1,1,-1,1)",
        "INSERT INTO split_accounts VALUES(1,1,123,0)",
        "INSERT INTO split_accounts VALUES(1,1,'unknown',1)",
    ] {
        assert_eq!(
            tx.execute(sql, []).unwrap_err().sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }
    tx.execute("INSERT INTO split_accounts VALUES(1,2,0,3)", [])
        .unwrap();
}

#[test]
fn membership_accepts_all_routing_sources() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    mail_and_consent(&tx);
    tx.execute_batch("INSERT INTO split_definitions
        (id,name,question,filter,definition_hash,question_hash,position,enabled,hide_empty,remove_from_unsorted)
        VALUES('foo','Foo','','','d','q',0,1,0,0)").unwrap();
    let sql = "INSERT OR REPLACE INTO split_memberships
        (thread_id,split_id,definition_hash,kind,source,removal_safe)
        VALUES(11,'foo','d','included',?1,0)";
    for source in [
        "conversation",
        "sender",
        "domain",
        "filter",
        "personal",
        "model",
        "none",
    ] {
        tx.execute(sql, [source]).unwrap();
    }
    assert_eq!(
        tx.execute(sql, ["jev"]).unwrap_err().sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
}

#[test]
fn malformed_markers_and_future_versions_report_different_errors() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    conn.execute("CREATE TABLE rail_split_schema(version)", [])
        .unwrap();
    for rows in [
        "",
        "INSERT INTO rail_split_schema VALUES (1),(2)",
        "INSERT INTO rail_split_schema VALUES (0)",
        "INSERT INTO rail_split_schema VALUES (NULL)",
        "INSERT INTO rail_split_schema VALUES ('bad')",
    ] {
        let tx = conn.transaction().unwrap();
        tx.execute_batch(rows).unwrap();
        for result in [install_split_schema(&tx), uninstall_split_schema(&tx)] {
            assert!(matches!(result, Err(StoreError::DamagedSplitSchema { .. })));
        }
        tx.rollback().unwrap();
    }
    let tx = conn.transaction().unwrap();
    tx.execute("INSERT INTO rail_split_schema VALUES (3)", [])
        .unwrap();
    for result in [install_split_schema(&tx), uninstall_split_schema(&tx)] {
        assert!(matches!(
            result,
            Err(StoreError::SplitSchemaTooNew {
                found: 3,
                supported: 1
            })
        ));
    }
}

#[test]
fn split_changes_refuse_older_and_newer_mail_versions() {
    const OLDER: i64 = LATEST_VERSION - 1;
    const NEWER: i64 = LATEST_VERSION + 1;
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    for version in [OLDER, NEWER] {
        let tx = conn.transaction().unwrap();
        tx.pragma_update(None, "user_version", version).unwrap();
        for result in [install_split_schema(&tx), uninstall_split_schema(&tx)] {
            assert!(matches!(
                (version, result),
                (
                    NEWER,
                    Err(StoreError::TooNew {
                        found: NEWER,
                        supported: LATEST_VERSION
                    })
                ) | (
                    OLDER,
                    Err(StoreError::NotSetUp {
                        found: OLDER,
                        expected: LATEST_VERSION
                    })
                )
            ));
        }
        tx.rollback().unwrap();
    }
}

#[test]
fn uninstall_is_transactional_repeatable_and_keeps_unrelated_objects_and_mail() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    mail_and_consent(&tx);
    tx.execute("CREATE TABLE split_unrelated(value)", [])
        .unwrap();
    tx.commit().unwrap();

    let tx = conn.transaction().unwrap();
    uninstall_split_schema(&tx).unwrap();
    assert!(!splits_installed(&tx).unwrap());
    tx.rollback().unwrap();
    assert_eq!(
        scalar(&conn, "SELECT approved_at FROM split_accounts"),
        1_700_000_000
    );
    assert_eq!(
        scalar(&conn, "SELECT message_id FROM split_verified_bodies"),
        33
    );

    let tx = conn.transaction().unwrap();
    uninstall_split_schema(&tx).unwrap();
    uninstall_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(super::split_table_count(&conn), 1);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_unrelated"), 0);
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM sqlite_schema WHERE name='split_invalidate_body'"
        ),
        0
    );
    assert_eq!(scalar(&conn, "SELECT id FROM messages"), 33);
    conn.execute("UPDATE messages SET body_text='still works'", [])
        .unwrap();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_accounts"), 0);
}

#[test]
fn cleanup_refuses_to_delete_other_tables_rows_triggers_or_indexes() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    mail_and_consent(&tx);
    tx.execute_batch(
        "CREATE TABLE other(account_id REFERENCES split_accounts(account_id) ON DELETE CASCADE);
                      INSERT INTO other VALUES(1);",
    )
    .unwrap();
    assert!(matches!(
        uninstall_split_schema(&tx),
        Err(StoreError::SplitSchemaInUse)
    ));
    assert_eq!(scalar(&tx, "SELECT account_id FROM other"), 1);
    tx.execute_batch(
        "DROP TABLE other;
        CREATE TRIGGER other AFTER INSERT ON split_accounts BEGIN SELECT 1; END;",
    )
    .unwrap();
    assert!(matches!(
        uninstall_split_schema(&tx),
        Err(StoreError::SplitSchemaInUse)
    ));
    tx.execute_batch("DROP TRIGGER other; CREATE INDEX other ON split_accounts(approved_at);")
        .unwrap();
    assert!(matches!(
        uninstall_split_schema(&tx),
        Err(StoreError::SplitSchemaInUse)
    ));
    tx.execute_batch("DROP INDEX other").unwrap();
    uninstall_split_schema(&tx).unwrap();
}

#[test]
fn a_lost_marker_cannot_turn_leftover_data_into_a_successful_cleanup() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.execute("DROP TABLE rail_split_schema", []).unwrap();
    for result in [install_split_schema(&tx), uninstall_split_schema(&tx)] {
        assert!(matches!(result, Err(StoreError::DamagedSplitSchema { .. })));
    }
}

fn run_later_mail_migration(conn: &mut Connection) {
    // Exercise a parent table replacement as well as an additive change to messages.
    // Leaving foreign_keys enabled during DROP would silently erase the dependent rows.
    let migration = "
        CREATE TEMP TABLE retained_threads AS SELECT * FROM threads;
        DROP TABLE threads;
        CREATE TABLE threads(
            id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
            remote_id TEXT NOT NULL, subject TEXT NOT NULL DEFAULT '', participants TEXT NOT NULL DEFAULT '[]',
            last_date INTEGER NOT NULL DEFAULT 0, message_count INTEGER NOT NULL DEFAULT 0,
            unread_count INTEGER NOT NULL DEFAULT 0, is_starred INTEGER NOT NULL DEFAULT 0,
            has_attachments INTEGER NOT NULL DEFAULT 0, UNIQUE(account_id,remote_id));
        INSERT INTO threads SELECT * FROM retained_threads;
        DROP TABLE retained_threads;
        CREATE INDEX threads_by_last_date ON threads(account_id,last_date DESC);
        CREATE INDEX threads_by_date ON threads(last_date DESC,id DESC);
        ALTER TABLE messages ADD COLUMN extra_metadata TEXT;
        CREATE TEMP TABLE verify_foreign_keys(violations INTEGER CHECK(violations=0));
        INSERT INTO verify_foreign_keys SELECT count(*) FROM pragma_foreign_key_check;
        DROP TABLE verify_foreign_keys;";
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    let next = LATEST_VERSION + 1;
    let migrated = apply_migration(conn, next, migration, next);
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrated.unwrap();
}

#[test]
fn later_mail_migration_preserves_consent_cascades_and_provenance_invalidation() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    mail_and_consent(&tx);
    tx.commit().unwrap();
    run_later_mail_migration(&mut conn);
    assert_eq!(scalar(&conn, "PRAGMA user_version"), LATEST_VERSION + 1);
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
    assert_eq!(
        scalar(&conn, "SELECT message_id FROM split_verified_bodies"),
        33
    );
    assert_eq!(
        scalar(&conn, "SELECT thread_id FROM split_thread_state"),
        11
    );
    assert_eq!(
        scalar(&conn, "SELECT consent_version FROM split_accounts"),
        2
    );
    assert_eq!(
        scalar(&conn, "SELECT payload_version FROM split_accounts"),
        3
    );
    conn.execute(
        "UPDATE messages SET body_text='refetched',extra_metadata='new'",
        [],
    )
    .unwrap();
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_verified_bodies"),
        0
    );
    conn.execute("DELETE FROM accounts WHERE id=1", []).unwrap();
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_accounts"), 0);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM split_thread_state"), 0);
}

fn run_mail_migration(conn: &mut Connection, sql: &str) {
    // The runner turns foreign keys off around a migration, so a rebuild cannot cascade.
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    let next = LATEST_VERSION + 1;
    let migrated = apply_migration(conn, next, sql, next);
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrated.unwrap();
}

/// A stand-in for a later mail migration that rebuilds `table` the SQLite way. The drop takes
/// every trigger on the old table with it.
fn rebuild(conn: &Connection, table: &str) -> String {
    let create: String = conn
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
            [table],
            |row| row.get(0),
        )
        .unwrap();
    let create_new = create.replacen(
        &format!("CREATE TABLE {table}"),
        &format!("CREATE TABLE {table}_new"),
        1,
    );
    format!(
        "{create_new};
         INSERT INTO {table}_new SELECT * FROM {table};
         DROP TABLE {table};
         ALTER TABLE {table}_new RENAME TO {table};"
    )
}

fn installed_with_mail(conn: &mut Connection) {
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    mail_and_consent(&tx);
    tx.commit().unwrap();
}

fn body_trigger_count(conn: &Connection) -> i64 {
    scalar(
        conn,
        "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name='split_invalidate_body'",
    )
}

#[test]
fn a_mail_migration_that_rebuilds_messages_keeps_body_invalidation() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    installed_with_mail(&mut conn);
    let migration = rebuild(&conn, "messages");
    run_mail_migration(&mut conn, &migration);
    assert_eq!(body_trigger_count(&conn), 1);
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_verified_bodies"),
        1
    );
    conn.execute("UPDATE messages SET body_text='refetched'", [])
        .unwrap();
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_verified_bodies"),
        0
    );
}

#[test]
fn a_mail_migration_without_split_storage_adds_no_split_trigger() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let migration = rebuild(&conn, "messages");
    run_mail_migration(&mut conn, &migration);
    assert_eq!(body_trigger_count(&conn), 0);
    assert_eq!(super::split_table_count(&conn), 0);
}

#[test]
fn removal_and_reactivation_work_after_the_body_trigger_was_lost() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    installed_with_mail(&mut conn);
    conn.execute_batch("DROP TRIGGER split_invalidate_body")
        .unwrap();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(body_trigger_count(&conn), 1);
    conn.execute_batch("DROP TRIGGER split_invalidate_body")
        .unwrap();
    let tx = conn.transaction().unwrap();
    uninstall_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(super::split_table_count(&conn), 0);
    assert_eq!(scalar(&conn, "SELECT id FROM messages"), 33);
}

#[test]
fn a_damaged_or_newer_split_schema_does_not_block_a_mail_migration() {
    for marker in [
        "INSERT INTO rail_split_schema VALUES (1),(2)",
        "INSERT INTO rail_split_schema VALUES (3)",
    ] {
        let mut conn = Store::open_in_memory().unwrap().into_connection();
        conn.execute_batch(&format!(
            "CREATE TABLE rail_split_schema(version); {marker};"
        ))
        .unwrap();
        let migration = rebuild(&conn, "messages");
        run_mail_migration(&mut conn, &migration);
        assert_eq!(scalar(&conn, "PRAGMA user_version"), LATEST_VERSION + 1);
        assert_eq!(body_trigger_count(&conn), 0);
    }
}
