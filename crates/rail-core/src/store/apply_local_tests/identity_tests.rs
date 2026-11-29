use super::*;

#[test]
fn stacked_label_undo_replays_into_the_original_accounts_recreated_folder() {
    let mut store = seeded();
    let t1 = thread(&store, "t1");
    let label = folder(&store, "Label_1");
    let addition = enqueue(
        &mut store,
        Action::Labels {
            add: vec![label],
            remove: vec![],
        },
        vec![t1],
        "add",
    );
    let removal = enqueue(
        &mut store,
        Action::Labels {
            add: vec![],
            remove: vec![label],
        },
        vec![t1],
        "remove",
    );
    store.conn().execute_batch("INSERT INTO accounts (name, kind, address) VALUES ('other', 'gmail', 'other@example.com');
        UPDATE folders SET account_id = 2 WHERE remote_id = 'Label_1';
        INSERT INTO folders (account_id, remote_id, name, kind) VALUES (1, 'Label_1', 'Projects', 'user');").unwrap();
    let recreated = store.conn().last_insert_rowid();
    undo(&mut store, vec![removal]);
    assert_eq!(
        members(&store, label),
        0,
        "another account gets no memberships"
    );
    assert_eq!(
        members(&store, recreated),
        2,
        "the older add is replayed by provider identity"
    );
    undo(&mut store, vec![addition]);
    assert_eq!(members(&store, label), 0);
    assert_eq!(members(&store, recreated), 0);
}

#[test]
fn upgrading_keeps_the_action_identity_after_its_reversal_is_restacked() {
    let mut store = seeded();
    let t1 = thread(&store, "t1");
    let label = folder(&store, "Label_1");
    let addition = enqueue(
        &mut store,
        Action::Labels {
            add: vec![label],
            remove: vec![],
        },
        vec![t1],
        "add",
    );
    let read = enqueue(&mut store, Action::Read { on: true }, vec![t1], "read");
    store.conn = version_eight_rows(&store);
    store.conn().execute_batch("UPDATE folders SET remote_id = 'Label_other' WHERE remote_id = 'Label_1';
        INSERT INTO folders (account_id, remote_id, name, kind) VALUES (1, 'Label_1', 'Projects', 'user');").unwrap();
    let recreated = store.conn().last_insert_rowid();
    super::super::migrations::migrate(&mut store.conn).unwrap();
    undo(&mut store, vec![read]);
    let row = store.outbox_row(addition).unwrap().unwrap();
    assert_eq!(
        store.row_action(&row).unwrap(),
        Some(Action::Labels {
            add: vec![recreated],
            remove: vec![]
        })
    );
}

/// Preserve the action/reversal data in a real v8 schema, without later additive tables.
fn version_eight_rows(store: &Store) -> rusqlite::Connection {
    let mut legacy = rusqlite::Connection::open_in_memory().unwrap();
    legacy.pragma_update(None, "foreign_keys", true).unwrap();
    super::super::migrations::migrate_up_to(&mut legacy, 8).unwrap();
    for table in [
        "accounts",
        "folders",
        "threads",
        "messages",
        "message_folders",
        "outbox",
    ] {
        let columns: Vec<String> = legacy
            .prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
            .unwrap()
            .query_map([table], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let names = columns.join(",");
        let placeholders = vec!["?"; columns.len()].join(",");
        let mut source = store
            .conn()
            .prepare(&format!("SELECT {names} FROM {table}"))
            .unwrap();
        let rows = source
            .query_map([], |row| {
                (0..columns.len())
                    .map(|index| row.get::<_, rusqlite::types::Value>(index))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap();
        let mut insert = legacy
            .prepare(&format!(
                "INSERT INTO {table} ({names}) VALUES ({placeholders})"
            ))
            .unwrap();
        for row in rows {
            insert
                .execute(rusqlite::params_from_iter(row.unwrap()))
                .unwrap();
        }
    }
    legacy
}

#[test]
fn a_noop_label_action_keeps_its_identity_when_a_local_id_is_reused() {
    let mut store = seeded();
    let t1 = thread(&store, "t1");
    let label = folder(&store, "Label_1");
    let removal = enqueue(
        &mut store,
        Action::Labels {
            add: vec![],
            remove: vec![label],
        },
        vec![t1],
        "remove",
    );
    assert!(
        store
            .outbox_row(removal)
            .unwrap()
            .unwrap()
            .reversal
            .is_empty()
    );
    store.conn().execute_batch("UPDATE folders SET remote_id = 'Label_other' WHERE remote_id = 'Label_1';
        INSERT INTO folders (account_id, remote_id, name, kind) VALUES (1, 'Label_1', 'Projects', 'user');").unwrap();
    let recreated = store.conn().last_insert_rowid();
    let row = store.outbox_row(removal).unwrap().unwrap();
    assert_eq!(
        store.row_action(&row).unwrap(),
        Some(Action::Labels {
            add: vec![],
            remove: vec![recreated]
        })
    );
    store
        .conn()
        .execute("DELETE FROM folders WHERE id = ?1", [recreated])
        .unwrap();
    assert_eq!(
        store.row_action(&row).unwrap(),
        None,
        "a reused id cannot stand in for a deleted label"
    );
}

#[test]
fn sync_reapplies_a_label_using_its_account_and_provider_identity() {
    let mut store = seeded();
    let t1 = thread(&store, "t1");
    let label = folder(&store, "Label_1");
    let addition = enqueue(
        &mut store,
        Action::Labels {
            add: vec![label],
            remove: vec![],
        },
        vec![t1],
        "add",
    );
    store.conn().execute_batch("INSERT INTO accounts (name, kind, address) VALUES ('other', 'gmail', 'other@example.com');
        UPDATE folders SET account_id = 2 WHERE remote_id = 'Label_1';
        INSERT INTO folders (account_id, remote_id, name, kind) VALUES (1, 'Label_1', 'Projects', 'user');
        DELETE FROM message_folders WHERE folder_id IN (SELECT id FROM folders WHERE account_id = 2);").unwrap();
    let recreated = store.conn().last_insert_rowid();
    store
        .apply(
            &Batch {
                upserts: vec![envelope("m1", "t1", 1_000), envelope("m2", "t1", 2_000)],
                ..Batch::new(1)
            },
            NOW + 1,
        )
        .unwrap();
    assert_eq!(members(&store, label), 0);
    assert_eq!(members(&store, recreated), 2);
    undo(&mut store, vec![addition]);
    assert_eq!(members(&store, label), 0);
    assert_eq!(members(&store, recreated), 0);
}
