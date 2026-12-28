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

/// A version-12 store, opened with enforcement on, holding one account, one thread and one
/// message: what an existing Gmail user has when 0013 rebuilds `accounts`.
fn version_twelve_store_with_mail() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    migrations::migrate_up_to(&mut conn, 12).unwrap();
    conn.execute_batch(
        "INSERT INTO accounts (id, name, kind, address, sync_cursor, needs_auth)
           VALUES (1, 'work', 'gmail', 'w@example.com', 'cursor-7', 1);
         INSERT INTO threads (id, account_id, remote_id) VALUES (1, 1, 't1');
         INSERT INTO messages (id, account_id, thread_id, remote_id) VALUES (1, 1, 1, 'm1');",
    )
    .unwrap();
    conn
}

/// Every index and trigger attached to `accounts`, with its SQL (NULL for an automatic index).
fn attached_to_accounts(conn: &Connection) -> Vec<(String, String, Option<String>)> {
    let mut stmt = conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE tbl_name = 'accounts' AND type IN ('index', 'trigger') ORDER BY type, name",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

fn account_columns(conn: &Connection) -> Vec<(String, String, i64, Option<String>)> {
    let mut stmt = conn
        .prepare("SELECT name, type, \"notnull\", dflt_value FROM pragma_table_info('accounts')")
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

#[test]
fn the_accounts_rebuild_keeps_an_existing_users_mail() {
    let mut conn = version_twelve_store_with_mail();
    let columns = account_columns(&conn);
    let attached = attached_to_accounts(&conn);

    migrations::migrate(&mut conn).unwrap();

    assert_eq!(pragma(&conn, "user_version"), migrations::LATEST_VERSION);
    assert_eq!(count(&conn, "accounts"), 1);
    assert_eq!(count(&conn, "threads"), 1, "the rebuild must not cascade");
    assert_eq!(count(&conn, "messages"), 1, "the rebuild must not cascade");
    let kept: (String, String, String, i64) = conn
        .query_row(
            "SELECT name, address, sync_cursor, needs_auth FROM accounts WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        kept,
        ("work".into(), "w@example.com".into(), "cursor-7".into(), 1)
    );
    assert_eq!(account_columns(&conn), columns, "same columns, same order");
    assert_eq!(attached_to_accounts(&conn), attached);
    assert_eq!(
        pragma(&conn, "foreign_keys"),
        1,
        "enforcement comes back on"
    );
    assert_eq!(count(&conn, "pragma_foreign_key_check"), 0);
}

#[test]
fn the_rebuilt_accounts_table_still_cascades_to_mail() {
    let mut conn = version_twelve_store_with_mail();
    migrations::migrate(&mut conn).unwrap();

    conn.execute("DELETE FROM accounts WHERE id = 1", [])
        .unwrap();

    assert_eq!(
        count(&conn, "threads"),
        0,
        "threads still reference accounts"
    );
    assert_eq!(count(&conn, "messages"), 0);
}

#[test]
fn version_thirteen_accepts_imapsmtp_and_still_refuses_other_kinds() {
    let mut conn = version_twelve_store_with_mail();
    let insert = |conn: &Connection, kind: &str| {
        conn.execute(
            "INSERT INTO accounts (name, kind, address) VALUES (?1, ?1, ?1)",
            [kind],
        )
    };
    assert!(insert(&conn, "imapsmtp").is_err(), "version 12 refuses it");

    migrations::migrate(&mut conn).unwrap();

    insert(&conn, "imapsmtp").unwrap();
    assert!(insert(&conn, "pop3").is_err());
}

#[test]
fn version_fourteen_adds_the_relay_marker_to_the_outbox() {
    let mut conn = version_twelve_store_with_mail();
    migrations::migrate(&mut conn).unwrap();
    let found: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('outbox') WHERE name = 'relay_accepted_at'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(found, 1);
}
