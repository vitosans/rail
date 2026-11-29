use super::*;
use crate::store::Store;
use crate::store::splits::test_support::{seed, snapshot, write};

#[test]
fn a_foundation_only_database_can_revoke_without_activating_product_storage() {
    use crate::store::splits::SplitWrite;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut store = Store::open(&path).unwrap();
    seed(store.conn(), 1, 1);
    let tx = store.conn.transaction().unwrap();
    migrations::install_foundation_for_test(&tx).unwrap();
    tx.commit().unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO split_accounts VALUES(1,1,17,1);
        INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready)
        VALUES(1,'base','base',1,1)",
        )
        .unwrap();
    drop(store);

    let reader = Store::open_reader(&path).unwrap();
    assert!(
        reader
            .thread_detail(1)
            .unwrap()
            .unwrap()
            .split_ref
            .is_none()
    );
    let mut writer = Store::open(&path).unwrap();
    writer.split_write(&SplitWrite::RevokeConsent, 18).unwrap();
    assert_eq!(
        migrations::split_layout(writer.conn()).unwrap(),
        Some(migrations::SplitLayout::Foundation)
    );
    assert!(
        !writer
            .conn()
            .table_exists(None, "split_personal_examples")
            .unwrap()
    );
    assert!(
        !writer
            .conn()
            .prepare("SELECT 1 FROM split_accounts")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert!(reader.thread_detail(1).unwrap().is_some());
}

#[test]
fn settings_cannot_install_grants_and_reconciliation_preserves_daemon_time() {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    seed(&conn, 1, 1);
    seed(&conn, 2, 2);
    let config = snapshot();
    let addresses = ["owner2@example.test".into(), "owner1@example.test".into()];
    let stamp = 1_700_000_001;
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        super::super::begin_reconcile(&tx, &config),
        Err(SplitStoreError::NotReady)
    ));
    assert!(!crate::store::migrations::splits_installed(&tx).unwrap());
    tx.commit().unwrap();
    write(&mut conn, |tx| {
        record(tx, &addresses, CONSENT_VERSION, PAYLOAD_VERSION, stamp)
    });
    write(&mut conn, |tx| super::super::reconcile(tx, &config));
    assert!(consent_covers(&conn, &addresses, CONSENT_VERSION, PAYLOAD_VERSION, stamp).unwrap());
    assert!(
        !consent_covers(
            &conn,
            &addresses[..1],
            CONSENT_VERSION,
            PAYLOAD_VERSION,
            stamp
        )
        .unwrap()
    );
    assert!(
        !consent_covers(
            &conn,
            &addresses,
            CONSENT_VERSION,
            PAYLOAD_VERSION,
            stamp + 1
        )
        .unwrap()
    );
    write(&mut conn, revoke);
    assert!(!consent_covers(&conn, &addresses, CONSENT_VERSION, PAYLOAD_VERSION, stamp).unwrap());
    let tx = conn.transaction().unwrap();
    assert!(matches!(
        super::super::begin_reconcile(&tx, &config),
        Err(SplitStoreError::NotReady)
    ));
    assert_eq!(
        tx.query_row("SELECT count(*) FROM split_accounts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn replacing_scope_is_atomic_and_fences_older_leases() {
    use crate::store::splits::test_support::{fixture, lease};
    let (mut conn, config) = fixture();
    let old = lease(&mut conn, &config, 1, 10);
    let both = ["owner1@example.test".into(), "owner2@example.test".into()];
    let bad = [
        "owner2@example.test".into(),
        "unconfigured@example.test".into(),
    ];
    let tx = conn.transaction().unwrap();
    assert!(record(&tx, &bad, CONSENT_VERSION, PAYLOAD_VERSION, 12).is_err());
    assert!(consent_covers(&tx, &both, CONSENT_VERSION, PAYLOAD_VERSION, 1_700_000_000).unwrap());
    record(&tx, &both[1..], CONSENT_VERSION, PAYLOAD_VERSION, 12).unwrap();
    assert!(consent_covers(&tx, &both[1..], CONSENT_VERSION, PAYLOAD_VERSION, 12).unwrap());
    assert!(!super::super::lease_is_current(&tx, &old.lease, 12).unwrap());
}

#[test]
fn writer_retires_its_previous_account_scope_until_reconciliation() {
    use crate::store::splits::SplitWrite;
    use crate::store::splits::test_support::fixture;
    let (conn, mut config) = fixture();
    let mut store = Store::attached(conn);
    assert!(store.splits_active);
    assert_eq!(store.split_semantic_accounts.len(), 2);
    let replace = SplitWrite::RecordConsent {
        accounts: vec!["owner1@example.test".into()],
        consent_version: CONSENT_VERSION,
        payload_version: PAYLOAD_VERSION,
        approved_at: 42,
    };
    store.split_write(&replace, 42).unwrap();
    assert!(!store.splits_active);
    assert!(store.split_semantic_accounts.is_empty());
    config.consented_accounts = vec![1];
    store
        .split_write(
            &SplitWrite::Reconcile {
                snapshot: Box::new(config),
            },
            42,
        )
        .unwrap();
    assert!(store.splits_active);
    assert_eq!(store.split_semantic_accounts, BTreeSet::from([1]));
    store.split_write(&replace, 43).unwrap();
    assert!(
        store.splits_active,
        "replaying the same receipt preserves the active scope"
    );
    store.split_write(&SplitWrite::RevokeConsent, 43).unwrap();
    assert!(!store.splits_active);
    assert!(store.split_semantic_accounts.is_empty());
}
