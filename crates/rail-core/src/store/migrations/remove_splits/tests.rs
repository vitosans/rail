use super::super::{install_split_schema, splits_installed, uninstall_split_schema};
use super::*;
use rusqlite::OptionalExtension;

fn installed_store() -> Store {
    let mut store = Store::open_in_memory().unwrap();
    let tx = store.conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    count_projection::objects(&tx).unwrap();
    tx.execute_batch(
        "INSERT INTO accounts(id,name,kind,address) VALUES (1,'A','gmail','a@example.test');
         INSERT INTO threads(id,account_id,remote_id) VALUES (1,1,'mail');
         INSERT INTO split_runtime(singleton,config_revision,dispatch_hash)
           VALUES(1,'revision','dispatch');
         CREATE TABLE split_not_owned_by_rail(value TEXT);
         INSERT INTO split_not_owned_by_rail VALUES('keep');",
    )
    .unwrap();
    tx.commit().unwrap();
    store
}

#[test]
fn purge_removes_owned_objects_and_preserves_mail_and_unrelated_data() {
    let mut store = installed_store();
    store.remove_split_storage().unwrap();
    store.remove_split_storage().unwrap();
    assert!(!super::super::splits_installed(store.conn()).unwrap());
    let retained: (String, String) = store
        .conn()
        .query_row(
            "SELECT remote_id, value FROM threads, split_not_owned_by_rail",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(retained, ("mail".to_owned(), "keep".to_owned()));
    let leftover = store
        .conn()
        .query_row(
            "SELECT name FROM sqlite_schema WHERE (name GLOB 'rail_count_*' OR name GLOB 'split_*')
         AND name <> 'split_not_owned_by_rail' LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .unwrap();
    assert_eq!(leftover, None);
    store
        .conn()
        .execute("UPDATE threads SET subject='still writable'", [])
        .unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        super::super::LATEST_VERSION
    );
}

#[test]
fn active_classification_and_external_dependents_prevent_destructive_cleanup() {
    let mut store = installed_store();
    store
        .conn()
        .execute("UPDATE split_runtime SET enabled=1", [])
        .unwrap();
    assert!(store.remove_split_storage().is_err());
    store
        .conn()
        .execute_batch(
            "UPDATE split_runtime SET enabled=0;
         CREATE TABLE user_bookmarks(runtime REFERENCES split_runtime(singleton) ON DELETE CASCADE);
         INSERT INTO user_bookmarks VALUES(1);",
        )
        .unwrap();
    assert!(store.remove_split_storage().is_err());
    let bookmarked: i64 = store
        .conn()
        .query_row(
            "SELECT singleton FROM split_runtime JOIN user_bookmarks ON singleton=runtime",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bookmarked, 1);
}

#[test]
fn a_changed_index_preserves_earlier_triggers() {
    let mut store = installed_store();
    store
        .conn()
        .execute_batch(
            "DROP INDEX split_memberships_by_view;
             CREATE INDEX split_memberships_by_view ON split_memberships(thread_id);",
        )
        .unwrap();
    assert!(store.remove_split_storage().is_err());
    let trigger_preserved: bool = store
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE type='trigger' AND name='split_invalidate_body')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(trigger_preserved);
    assert!(super::super::splits_installed(store.conn()).unwrap());
}

#[test]
fn identifier_quoting_and_formatting_do_not_change_ownership() {
    let mut store = installed_store();
    store
        .conn()
        .execute_batch(
            "DROP INDEX split_memberships_by_view;
             CREATE INDEX [split_memberships_by_view] ON [split_memberships]
             ( [split_id] ASC , [kind] ASC , [thread_id] ASC );",
        )
        .unwrap();
    store.remove_split_storage().unwrap();
    assert!(!splits_installed(store.conn()).unwrap());
}

#[test]
fn caller_can_roll_back_uninstallation() {
    let mut store = installed_store();
    let tx = store.conn.transaction().unwrap();
    uninstall_split_schema(&tx).unwrap();
    assert!(!splits_installed(&tx).unwrap());
    tx.rollback().unwrap();
    assert!(splits_installed(store.conn()).unwrap());
}

#[test]
fn custom_mail_triggers_and_views_cannot_be_left_dangling() {
    let mut store = installed_store();
    for (kind, ddl) in [
        (
            "TRIGGER",
            "CREATE TRIGGER extension AFTER UPDATE ON threads
          BEGIN SELECT enabled FROM [split_runtime]; END",
        ),
        (
            "VIEW",
            "CREATE VIEW extension AS SELECT enabled FROM \"SPLIT_RUNTIME\"",
        ),
    ] {
        store.conn().execute_batch(ddl).unwrap();
        assert!(store.remove_split_storage().is_err());
        store
            .conn()
            .execute_batch(&format!("DROP {kind} extension"))
            .unwrap();
    }
    store.remove_split_storage().unwrap();
}

#[test]
fn a_missing_marker_cannot_report_success_while_data_remains() {
    let mut store = installed_store();
    store
        .conn()
        .execute("DROP TABLE rail_split_schema", [])
        .unwrap();
    assert!(matches!(
        store.remove_split_storage(),
        Err(StoreError::DamagedSplitSchema { .. })
    ));
    let retained: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM split_runtime", [], |row| row.get(0))
        .unwrap();
    assert_eq!(retained, 1);
}
