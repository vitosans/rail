//! The runner itself, driven with stand-in migrations after the real ones, so a rebuild that
//! a future migration might do goes through exactly the path `Store::open` takes.

use rusqlite::Connection;

use super::{MIGRATIONS, StoreError};
use crate::store::migrations;

/// How SQLite rebuilds a table it cannot `ALTER`: create the new shape, copy, drop the old
/// table, rename. Dropping `threads` with foreign keys enforced would delete every message.
fn rebuild_threads(conn: &Connection) -> String {
    let create: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'threads'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let create_new = create.replacen("CREATE TABLE threads", "CREATE TABLE threads_new", 1);
    format!(
        "{create_new};
         INSERT INTO threads_new SELECT * FROM threads;
         DROP TABLE threads;
         ALTER TABLE threads_new RENAME TO threads;"
    )
}

/// A migration that leaves a message whose thread no longer exists.
const ORPHAN_A_MESSAGE: &str = "UPDATE messages SET thread_id = thread_id + 1000;";

fn with_extra(extra: &str) -> Vec<(i64, &str)> {
    let mut list = MIGRATIONS.to_vec();
    list.push((migrations::LATEST_VERSION + 1, extra));
    list
}

/// A store at the latest version, opened the way `Store::init` opens one, with one account,
/// one thread and one message in it.
fn store_with_a_message() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    migrations::migrate(&mut conn).unwrap();
    conn.execute_batch(
        "INSERT INTO accounts (id, name, kind, address) VALUES (1, 'a', 'gmail', 'a@example.com');
         INSERT INTO threads (id, account_id, remote_id) VALUES (1, 1, 't1');
         INSERT INTO messages (id, account_id, thread_id, remote_id) VALUES (1, 1, 1, 'm1');",
    )
    .unwrap();
    conn
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn pragma(conn: &Connection, name: &str) -> i64 {
    conn.pragma_query_value(None, name, |r| r.get(0)).unwrap()
}

#[test]
fn a_migration_can_rebuild_a_parent_table_without_deleting_its_children() {
    let mut conn = store_with_a_message();
    let rebuild = rebuild_threads(&conn);
    let list = with_extra(&rebuild);
    migrations::apply(&mut conn, &list, i64::MAX).unwrap();

    assert_eq!(
        pragma(&conn, "user_version"),
        migrations::LATEST_VERSION + 1
    );
    assert_eq!(count(&conn, "threads"), 1);
    assert_eq!(count(&conn, "messages"), 1, "the rebuild must not cascade");
    assert_eq!(
        pragma(&conn, "foreign_keys"),
        1,
        "enforcement comes back on"
    );
}

#[test]
fn a_migration_that_breaks_a_reference_is_rolled_back() {
    let mut conn = store_with_a_message();
    let list = with_extra(ORPHAN_A_MESSAGE);
    let err = migrations::apply(&mut conn, &list, i64::MAX).unwrap_err();

    assert!(
        matches!(&err, StoreError::BrokenReference { version, table, parent }
            if *version == migrations::LATEST_VERSION + 1 && table == "messages" && parent == "threads"),
        "{err:?}"
    );
    assert_eq!(pragma(&conn, "user_version"), migrations::LATEST_VERSION);
    let thread_id: i64 = conn
        .query_row("SELECT thread_id FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(thread_id, 1, "the migration's writes were rolled back");
    assert_eq!(
        pragma(&conn, "foreign_keys"),
        1,
        "enforcement comes back on"
    );
}

#[test]
fn a_rebuilt_parent_still_cascades_to_its_children() {
    let mut conn = store_with_a_message();
    let rebuild = rebuild_threads(&conn);
    let list = with_extra(&rebuild);
    migrations::apply(&mut conn, &list, i64::MAX).unwrap();

    conn.execute("DELETE FROM threads WHERE id = 1", [])
        .unwrap();
    assert_eq!(
        count(&conn, "messages"),
        0,
        "messages still reference threads"
    );
}

#[test]
fn an_orphan_from_before_the_migration_does_not_block_it() {
    let mut conn = store_with_a_message();
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    conn.execute(
        "INSERT INTO messages (id, account_id, thread_id, remote_id) VALUES (2, 1, 99, 'm2')",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    let list = with_extra("ALTER TABLE threads ADD COLUMN spare TEXT;");
    migrations::apply(&mut conn, &list, i64::MAX).unwrap();

    assert_eq!(
        pragma(&conn, "user_version"),
        migrations::LATEST_VERSION + 1
    );
    assert_eq!(count(&conn, "messages"), 2, "the old orphan is left alone");
}

#[test]
fn a_migration_that_fails_leaves_the_version_and_enforcement_as_they_were() {
    let mut conn = store_with_a_message();
    let list = with_extra("ALTER TABLE no_such_table ADD COLUMN x TEXT;");
    let err = migrations::apply(&mut conn, &list, i64::MAX).unwrap_err();

    assert!(matches!(err, StoreError::Sqlite(_)), "{err:?}");
    assert_eq!(pragma(&conn, "user_version"), migrations::LATEST_VERSION);
    assert_eq!(pragma(&conn, "foreign_keys"), 1);
}

#[test]
fn a_connection_without_enforcement_keeps_it_off() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    migrations::migrate(&mut conn).unwrap();
    assert_eq!(pragma(&conn, "foreign_keys"), 0);
}

#[test]
fn an_up_to_date_store_is_left_alone() {
    let mut conn = store_with_a_message();
    migrations::migrate(&mut conn).unwrap();
    assert_eq!(pragma(&conn, "user_version"), migrations::LATEST_VERSION);
    assert_eq!(pragma(&conn, "foreign_keys"), 1);
}
