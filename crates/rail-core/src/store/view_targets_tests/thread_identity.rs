use super::{PageAt, Scope, Store, query};
use crate::splits::ThreadRef;
use crate::store::migrations::install_split_schema;

fn identities(store: &Store) -> Option<ThreadRef> {
    let query = query(Scope::All { accounts: vec![1] });
    let page = store.thread_page(&query, PageAt::First).unwrap();
    let detail = store.thread_detail(1).unwrap().unwrap();
    let targets = store.matching_targets_with_references(&query, 10).unwrap();
    assert_eq!(page.rows.len(), 1);
    assert_eq!(targets.len(), 1);
    assert_eq!(page.rows[0].key, targets[0].0);
    assert_eq!(detail.split_ref, page.rows[0].split_ref);
    assert_eq!(detail.split_ref, targets[0].4);
    detail.split_ref
}

#[test]
fn thread_identity_follows_the_reader_snapshot_across_disable_and_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("mail.sqlite");
    let writer = Store::open(&path).unwrap();
    writer.conn().execute_batch(
        "INSERT INTO accounts(id,name,kind,address) VALUES (1,'work','gmail','work@example.test');
         INSERT INTO threads(id,account_id,remote_id) VALUES (1,1,'remote');",
    ).unwrap();
    let reader = Store::open_reader(&path).unwrap();
    assert!(identities(&reader).is_none());

    let tx = writer.conn().unchecked_transaction().unwrap();
    install_split_schema(&tx).unwrap();
    tx.execute_batch(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled)
         VALUES (1,'revision','hash',1);
         INSERT INTO split_thread_state(thread_id,incarnation)
         VALUES (1,'a81bc81b-dead-4e5d-abff-90865d1e13b1');",
    )
    .unwrap();
    let consent_version = crate::splits::hosted_consent::CONSENT_VERSION;
    let payload_version = crate::splits::hosted_consent::PAYLOAD_VERSION;
    tx.execute(
        "INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
         VALUES(1,?1,1234,?2)",
        (consent_version, payload_version),
    )
    .unwrap();
    tx.commit().unwrap();

    let pinned = reader.conn().unchecked_transaction().unwrap();
    let identity = identities(&reader).unwrap();
    assert_eq!(identity.account_id, 1);
    assert_eq!(identity.thread_id, 1);
    assert_eq!(identity.account_address, "work@example.test");
    assert_eq!(identity.remote_thread_id, "remote");
    assert_eq!(
        identity.incarnation.to_string(),
        "a81bc81b-dead-4e5d-abff-90865d1e13b1"
    );
    writer
        .conn()
        .execute("UPDATE split_runtime SET enabled=0", [])
        .unwrap();
    assert_eq!(identities(&reader).as_ref(), Some(&identity));
    pinned.commit().unwrap();
    assert!(identities(&reader).is_none());

    writer.conn().execute_batch(
        "UPDATE split_runtime SET enabled=1; UPDATE split_accounts SET payload_version=payload_version+1",
    ).unwrap();
    assert!(identities(&reader).is_none());
    writer
        .conn()
        .execute(
            "UPDATE split_accounts SET payload_version=?1",
            [payload_version],
        )
        .unwrap();
    assert_eq!(identities(&reader).as_ref(), Some(&identity));

    writer
        .conn()
        .execute("UPDATE split_thread_state SET incarnation='invalid'", [])
        .unwrap();
    assert!(identities(&reader).is_none());
}
