use rusqlite::{Connection, TransactionBehavior};

use super::{LATEST_VERSION, install_split_schema, splits_installed};
use crate::store::Store;

mod lifecycle;
mod upgrade;

fn split_table_count(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'split_*'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn opening_mail_keeps_split_storage_absent() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.schema_version().unwrap(), LATEST_VERSION);
    assert!(!splits_installed(store.conn()).unwrap());
    assert_eq!(split_table_count(store.conn()), 0);
}

#[test]
fn authorized_install_preserves_the_mail_version_and_existing_rows_on_retry() {
    let profile = tempfile::tempdir().unwrap();
    let db = profile.path().join("store.db");
    let mut conn = Store::open(&db).unwrap().into_connection();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    install_split_schema(&tx).unwrap();
    tx.execute("INSERT INTO split_budget VALUES ('2026-01-01', 7)", [])
        .unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();

    let reader = Store::open_reader(&db).unwrap();
    assert_eq!(reader.schema_version().unwrap(), LATEST_VERSION);
    assert!(splits_installed(reader.conn()).unwrap());
    let tracking: i64 = reader
        .conn()
        .query_row("SELECT tracking FROM rail_split_schema", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tracking, 0);
    let spent: i64 = reader
        .conn()
        .query_row("SELECT requests_started FROM split_budget", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(spent, 7);
}

#[test]
fn rolled_back_install_leaves_mail_unchanged_and_can_be_retried() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.rollback().unwrap();
    assert_eq!(split_table_count(&conn), 0);
    assert!(!splits_installed(&conn).unwrap());

    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert!(splits_installed(&conn).unwrap());
}

#[test]
fn a_future_split_schema_is_refused_without_replacing_it() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    conn.execute_batch(
        "CREATE TABLE rail_split_schema (version INTEGER PRIMARY KEY);
         INSERT INTO rail_split_schema VALUES(3);",
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    assert!(install_split_schema(&tx).is_err());
    tx.rollback().unwrap();
    assert_eq!(split_table_count(&conn), 0);
    let version: i64 = conn
        .query_row("SELECT version FROM rail_split_schema", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 3);
}

#[test]
fn an_ordinary_body_cache_write_invalidates_its_verified_source() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    conn.execute_batch(
        "INSERT INTO accounts(id,name,kind,address) VALUES(1,'A','gmail','a@example.test');
         INSERT INTO threads(id,account_id,remote_id) VALUES(11,1,'thread');
         INSERT INTO messages(id,account_id,thread_id,remote_id) VALUES(33,1,11,'mail');",
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    let count = || {
        conn.query_row("SELECT count(*) FROM split_verified_bodies", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(count(), 0);
    for change in [
        "UPDATE messages SET body_text='replacement'",
        "UPDATE messages SET body_html='<b>replacement</b>'",
        "UPDATE messages SET body_fetched_at=1",
        "DELETE FROM messages",
    ] {
        conn.execute("INSERT INTO split_verified_bodies VALUES(33)", [])
            .unwrap();
        conn.execute_batch(change).unwrap();
        assert_eq!(count(), 0);
    }
}

#[test]
fn writer_startup_reports_optional_schema_errors_before_reading_split_state() {
    use crate::store::StoreError;

    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("mail.sqlite");
    let conn = Store::open(&path).unwrap().into_connection();
    conn.execute_batch(
        "CREATE TABLE rail_split_schema(version);
         INSERT INTO rail_split_schema VALUES(3);",
    )
    .unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(StoreError::SplitSchemaTooNew {
            found: 3,
            supported: 1
        })
    ));
    conn.execute("DELETE FROM rail_split_schema", []).unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(StoreError::DamagedSplitSchema { .. })
    ));
}
