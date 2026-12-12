use rusqlite::Connection;

use super::super::{
    LATEST_VERSION, install_split_schema, split_schema::INVALIDATE_BODY, splits_installed,
    uninstall_split_schema,
};
use crate::store::{Store, StoreError, splits::view};

fn install_v1(conn: &Connection) {
    conn.execute_batch(include_str!("fixtures/foundation_0001.sql"))
        .unwrap();
    conn.execute_batch(INVALIDATE_BODY).unwrap();
    conn.execute_batch(
        "INSERT INTO accounts(id,name,kind,address) VALUES(1,'A','gmail','a@example.test');
         INSERT INTO threads(id,account_id,remote_id,subject) VALUES(2,1,'thread','Subject');
         INSERT INTO messages(id,account_id,thread_id,remote_id,body_text)
             VALUES(3,1,2,'message','cached');
         INSERT INTO split_accounts VALUES(1,1,1700000000,1);
         INSERT INTO split_verified_bodies VALUES(3);
         INSERT INTO split_definitions VALUES('a','A','Q','','def','question',0,1,0,0);
         INSERT INTO split_thread_state(thread_id,incarnation,input_hash) VALUES(2,'first','input');
         INSERT INTO split_rules VALUES('rule',1,'a','conversation','first',2,'include',7,100);
         INSERT INTO split_predictions VALUES(2,'a','input','question',0.92,101);
         INSERT INTO split_jobs(thread_id,state,attempts,next_attempt_at) VALUES(2,'retry',2,500);
         INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,generation)
             VALUES(1,'config','dispatch',1,1,12);
         INSERT INTO split_reconcile_state(
             singleton,rebuild_id,snapshot_hash,config_revision,generation,phase,cursor,
             active_accounts_json,definition_ids_json,retired_accounts_json,retired_definitions_json,
             target_ready,published,preserve_cooldown,limit_raised)
             VALUES(1,'checkpoint','snapshot','config',12,'complete',NULL,'[1]','[]','[]','[]',1,1,0,0);
         UPDATE rail_split_schema SET tracking=2,recheck_accounts='[1]';",
    )
    .unwrap();
}

fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn assert_v1_rows(conn: &Connection) {
    let preserved = "SELECT count(*) FROM accounts a
        JOIN messages m ON m.account_id=a.id
        JOIN split_verified_bodies v ON v.message_id=m.id
        JOIN split_accounts c ON c.account_id=a.id
        JOIN split_jobs j ON j.thread_id=m.thread_id
        JOIN split_rules r ON r.thread_id=j.thread_id
        JOIN split_predictions p ON p.thread_id=r.thread_id AND p.split_id=r.split_id
        WHERE a.id=1 AND m.body_text='cached' AND c.consent_version=1
        AND c.approved_at=1700000000 AND c.payload_version=1 AND j.state='retry'
        AND j.attempts=2 AND j.next_attempt_at=500 AND r.revision=7 AND r.decision='include'
        AND p.input_hash='input' AND p.question_hash='question'
        AND p.probability=0.92 AND p.computed_at=101";
    assert_eq!(scalar(conn, preserved), 1);
    assert_eq!(
        scalar(conn, "SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
}

#[test]
fn authorized_upgrade_of_foundation_is_atomic_and_repeatable() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    install_v1(&conn);
    let product_table = "SELECT count(*) FROM sqlite_schema WHERE name='split_personal_examples'";
    let version = "SELECT version FROM rail_split_schema";
    let stamp_column =
        "SELECT count(*) FROM pragma_table_info('rail_split_schema') WHERE name='product_layout'";
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    assert_eq!(scalar(&tx, version), 1);
    assert_eq!(
        scalar(&tx, "SELECT product_layout FROM rail_split_schema"),
        1
    );
    assert_eq!(scalar(&tx, product_table), 1);
    tx.rollback().unwrap();
    assert_eq!(scalar(&conn, version), 1);
    assert_eq!(scalar(&conn, stamp_column), 0);
    assert_eq!(scalar(&conn, product_table), 0);
    let previous = "SELECT count(*) FROM split_runtime r JOIN split_reconcile_state work
        ON r.generation=work.generation, rail_split_schema s
        WHERE r.generation=12 AND r.ready=1 AND work.published=1
        AND s.tracking=2 AND s.recheck_accounts='[1]'";
    assert_eq!(scalar(&conn, previous), 1);
    assert_v1_rows(&conn);

    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert!(splits_installed(&conn).unwrap());
    assert_eq!(scalar(&conn, version), 1);
    assert_eq!(
        scalar(&conn, "SELECT product_layout FROM rail_split_schema"),
        1
    );
    assert_eq!(scalar(&conn, "PRAGMA user_version"), LATEST_VERSION);
    let fenced = "SELECT count(*) FROM split_runtime, rail_split_schema
        WHERE generation=13 AND ready=0 AND tracking=0 AND recheck_accounts IS NULL
        AND NOT EXISTS(SELECT 1 FROM split_reconcile_state)";
    assert_eq!(scalar(&conn, fenced), 1);
    assert_v1_rows(&conn);
    conn.execute("UPDATE messages SET body_text='refetched' WHERE id=3", [])
        .unwrap();
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_verified_bodies"),
        0
    );
}

#[test]
fn ordinary_writer_and_reader_leave_a_v1_profile_usable_until_activation() {
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("mail.sqlite");
    let store = Store::open(&path).unwrap();
    install_v1(store.conn());
    drop(store);

    for store in [
        Store::open(&path).unwrap(),
        Store::open_reader(&path).unwrap(),
    ] {
        assert!(!splits_installed(store.conn()).unwrap());
        let detail = store.thread_detail(2).unwrap().unwrap();
        assert_eq!(detail.subject, "Subject");
        assert_eq!(detail.messages.len(), 1);
        assert!(detail.split_ref.is_none());
        assert!(view::counts(store.conn(), &[1]).unwrap().splits.is_empty());
        assert_eq!(
            scalar(store.conn(), "SELECT version FROM rail_split_schema"),
            1
        );
        assert_v1_rows(store.conn());
    }
}

#[test]
fn v1_cleanup_preserves_mail_and_an_external_table_with_a_later_product_name() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    install_v1(&conn);
    conn.execute_batch(
        "CREATE TABLE split_reward_clock(user_value INTEGER);
         INSERT INTO split_reward_clock VALUES(79);",
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    uninstall_split_schema(&tx).unwrap();
    tx.commit().unwrap();

    assert!(!splits_installed(&conn).unwrap());
    assert_eq!(
        scalar(&conn, "SELECT user_value FROM split_reward_clock"),
        79
    );
    assert_eq!(
        scalar(&conn, "SELECT id FROM messages WHERE body_text='cached'"),
        3
    );
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        uninstall_split_schema(&tx),
        Err(StoreError::DamagedSplitSchema { .. })
    ));
    tx.execute("ALTER TABLE split_reward_clock RENAME TO user_clock", [])
        .unwrap();
    uninstall_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(scalar(&conn, "SELECT user_value FROM user_clock"), 79);
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
}

#[test]
fn partially_extended_foundation_is_rejected_without_touching_user_data() {
    for partial in [
        "ALTER TABLE split_thread_state ADD COLUMN personal_input_revision INTEGER",
        "CREATE TABLE split_personal_examples(user_value INTEGER);
         INSERT INTO split_personal_examples VALUES(79)",
    ] {
        let mut conn = Store::open_in_memory().unwrap().into_connection();
        install_v1(&conn);
        conn.execute_batch(partial).unwrap();
        let schema_before = scalar(&conn, "PRAGMA schema_version");
        let changes_before = conn.total_changes();
        let tx = conn.transaction().unwrap();
        assert!(matches!(
            install_split_schema(&tx),
            Err(StoreError::DamagedSplitSchema { .. })
        ));
        assert_eq!(scalar(&tx, "PRAGMA schema_version"), schema_before);
        assert_eq!(tx.total_changes(), changes_before);
        assert_v1_rows(&tx);
        tx.rollback().unwrap();
    }
}

#[test]
fn a_foundation_that_lost_its_body_trigger_can_still_be_adopted_or_removed() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    install_v1(&conn);
    conn.execute_batch("DROP TRIGGER split_invalidate_body")
        .unwrap();
    let tx = conn.transaction().unwrap();
    uninstall_split_schema(&tx).unwrap();
    tx.rollback().unwrap();
    let tx = conn.transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.commit().unwrap();
    assert!(splits_installed(&conn).unwrap());
    conn.execute("UPDATE messages SET body_text='refetched'", [])
        .unwrap();
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM split_verified_bodies"),
        0
    );
}
