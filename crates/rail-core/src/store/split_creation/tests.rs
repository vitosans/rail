use super::{SplitCreationContext, SplitCreationKind};
use crate::store::{Store, filter};
use rusqlite::params_from_iter;

fn fixture() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .conn()
        .execute_batch(
            r#"INSERT INTO accounts(id,name,kind,address) VALUES
                 (1,'Work','gmail','alice@example.test'), (2,'Work','gmail','bob@example.test');
               INSERT INTO threads(id,account_id,remote_id,subject,participants) VALUES
                 (1,1,'thread','Rollup subject','[{"address":"participant@example.test"}]'),
                 (2,2,'thread','Other owner','[]'), (3,1,'another','Another thread','[]');
               INSERT INTO messages(id,account_id,thread_id,remote_id,subject,internal_date) VALUES
                 (10,1,1,'first','Initial proposal',1000), (11,1,1,'middle','Tied date',2000),
                 (12,1,1,'latest','Latest reply',2000), (20,2,2,'first','Other owner',5000),
                 (30,1,3,'another','Another thread',3000);
               UPDATE messages SET
                 from_json='[{"name":"Not a mailbox","address":"author@private.test"}]',
                 to_json='[{"name":"Not an address","address":"to@example.test"}]',
                 cc_json='[{"address":"TO@example.test"},{"address":"cc@example.test"}]',
                 bcc_json='[{"address":"bcc@example.test"}]' WHERE id=10;
               UPDATE messages SET from_json='[{"address":"reply@new.test"}]' WHERE id=12;
               INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES
                 (1,1,'Label_42','Receipts','user'), (2,2,'Label_42','Receipts','user'),
                 (3,1,'INBOX','Inbox','inbox'), (4,1,'IMPORTANT','Important','label'),
                 (5,1,'CATEGORY_SOCIAL','Category: Social','label'),
                 (6,1,'Label_77','Latest only','user'), (7,2,'Label_88','Wrong account','user'),
                 (8,1,'Label_99','Receipts','user');
               INSERT INTO message_folders(message_id,folder_id) VALUES
                 (10,1),(10,3),(10,4),(10,5),(12,6),(20,2),(30,8);
            "#,
        )
        .unwrap();
    store
}

fn values(context: &SplitCreationContext, kind: SplitCreationKind) -> Vec<&str> {
    let mut found: Vec<_> = context
        .choices
        .iter()
        .filter(|choice| choice.kind == kind)
        .map(|choice| choice.value.as_str())
        .collect();
    found.sort_unstable();
    found
}

fn matching_threads(store: &Store, text: &str) -> Vec<i64> {
    let (predicate, params) = filter::parse_local(text).message_sql(0).unwrap();
    store
        .conn()
        .prepare(&format!(
            "SELECT t.id FROM threads t WHERE {predicate} ORDER BY t.id"
        ))
        .unwrap()
        .query_map(params_from_iter(params), |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn selected_message_supplies_its_own_headers_and_list_uses_latest_by_date_then_id() {
    use SplitCreationKind::{Domain, Label, Recipient, Sender, Subject};
    let store = fixture();
    let selected = store.split_creation_context(1, Some(10)).unwrap().unwrap();
    assert_eq!(
        (selected.thread_id, selected.account_id, selected.message_id),
        (1, 1, 10)
    );
    assert_eq!(selected.remote_message_id, "first");
    assert_eq!(values(&selected, Sender), ["author@private.test"]);
    assert_eq!(values(&selected, Domain), ["private.test"]);
    assert_eq!(values(&selected, Subject), ["Initial proposal"]);
    let mut recipients: Vec<_> = values(&selected, Recipient)
        .into_iter()
        .map(str::to_ascii_lowercase)
        .collect();
    recipients.sort_unstable();
    assert_eq!(
        recipients,
        ["bcc@example.test", "cc@example.test", "to@example.test"]
    );
    assert_eq!(
        values(&selected, Label),
        ["Category: Social", "Important", "Receipts"]
    );

    let latest = store.split_creation_context(1, None).unwrap().unwrap();
    assert_eq!(latest.message_id, 12);
    assert_eq!(latest.remote_message_id, "latest");
    assert_eq!(values(&latest, Sender), ["reply@new.test"]);
    assert_eq!(values(&latest, Subject), ["Latest reply"]);
    assert!(values(&latest, Recipient).is_empty());
    assert_eq!(values(&latest, Label), ["Latest only"]);
}

#[test]
fn stale_selected_id_or_mismatched_owner_never_falls_back_to_another_message() {
    let store = fixture();
    store
        .conn()
        .execute_batch(
            "INSERT INTO messages(id,account_id,thread_id,remote_id,internal_date)
         VALUES(40,2,1,'mismatched-owner',100000);
         INSERT INTO message_folders(message_id,folder_id) VALUES (10,7);",
        )
        .unwrap();
    for (thread, message) in [(1, 999), (999, 10), (1, 30), (1, 20), (1, 40)] {
        assert!(
            store
                .split_creation_context(thread, Some(message))
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(
        store
            .split_creation_context(1, None)
            .unwrap()
            .unwrap()
            .message_id,
        12
    );
    let first = store.split_creation_context(1, Some(10)).unwrap().unwrap();
    assert!(!values(&first, SplitCreationKind::Label).contains(&"Wrong account"));
}

#[test]
fn criteria_use_the_open_mail_transaction_without_installing_split_storage() {
    let store = fixture();
    assert!(!crate::store::migrations::splits_installed(store.conn()).unwrap());
    let transaction = store.conn().unchecked_transaction().unwrap();
    transaction
        .execute("UPDATE messages SET subject='Preview' WHERE id=10", [])
        .unwrap();
    let selected = store.split_creation_context(1, Some(10)).unwrap().unwrap();
    assert_eq!(values(&selected, SplitCreationKind::Subject), ["Preview"]);
    transaction.rollback().unwrap();
    let selected = store.split_creation_context(1, Some(10)).unwrap().unwrap();
    assert_eq!(
        values(&selected, SplitCreationKind::Subject),
        ["Initial proposal"]
    );
    assert!(!crate::store::migrations::splits_installed(store.conn()).unwrap());
}

#[test]
fn context_captures_the_same_identity_as_the_reader_and_reuses_an_open_snapshot() {
    let store = fixture();
    let transaction = store.conn().unchecked_transaction().unwrap();
    crate::store::migrations::install_split_schema(&transaction).unwrap();
    transaction
        .execute_batch(
            "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,daily_request_limit)
             VALUES(1,'fixture','hash',1,1,100);
             INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
             VALUES(1,1,1700000000,1);
             INSERT INTO split_thread_state(thread_id,incarnation)
             VALUES (1,'a81bc81b-dead-4e5d-abff-90865d1e13b1');",
        )
        .unwrap();
    let selected = store.split_creation_context(1, Some(10)).unwrap().unwrap();
    let identity = selected.split_ref.as_ref().unwrap();
    assert_eq!(identity.account_address, "alice@example.test");
    assert_eq!(identity.remote_thread_id, "thread");
    assert_eq!(
        selected.split_ref,
        store.thread_detail(1).unwrap().unwrap().split_ref
    );
    assert!(!format!("{selected:?}").contains("alice@example.test"));
    transaction
        .execute("UPDATE split_runtime SET enabled=0 WHERE singleton=1", [])
        .unwrap();
    assert!(store.thread_detail(1).unwrap().unwrap().split_ref.is_none());
    transaction.rollback().unwrap();
    assert!(
        store
            .split_creation_context(1, Some(10))
            .unwrap()
            .unwrap()
            .split_ref
            .is_none()
    );
}

#[test]
fn label_filter_survives_renames_and_scopes_the_provider_id_to_its_owner() {
    let store = fixture();
    let label = |thread, message| {
        store
            .split_creation_context(thread, Some(message))
            .unwrap()
            .unwrap()
            .choices
            .into_iter()
            .find(|choice| choice.kind == SplitCreationKind::Label && choice.value == "Receipts")
            .unwrap()
            .filter
    };
    let alice = label(1, 10);
    let bob = label(2, 20);
    assert_ne!(alice, bob);
    assert_eq!(matching_threads(&store, &alice), [1]);
    assert_eq!(matching_threads(&store, &bob), [2]);
    store
        .conn()
        .execute_batch(
            "UPDATE folders SET name='Renamed' WHERE id=1;
         UPDATE accounts SET name='New work account name' WHERE id=1;",
        )
        .unwrap();
    assert_eq!(matching_threads(&store, &alice), [1]);
}

#[test]
fn unsafe_and_oversize_metadata_cannot_become_choices_or_leak_in_debug() {
    let store = fixture();
    store
        .conn()
        .execute_batch(
            r#"UPDATE messages SET
             subject=replace(hex(zeroblob(5000)), '0', 'S'),
             from_json='[{"address":"bad\u001b@broken.test"}]',
             to_json='[{"address":"bad\nrecipient@example.test"}]',
             cc_json='invalid json' WHERE id=10;
           UPDATE folders SET name='Private' || char(0x202e) || 'label' WHERE id=1;
           UPDATE folders SET remote_id=hex(zeroblob(5000)) WHERE id=5;"#,
        )
        .unwrap();
    let selected = store.split_creation_context(1, Some(10)).unwrap().unwrap();
    for kind in [
        SplitCreationKind::Subject,
        SplitCreationKind::Sender,
        SplitCreationKind::Domain,
    ] {
        assert!(values(&selected, kind).is_empty());
    }
    assert_eq!(values(&selected, SplitCreationKind::Label), ["Important"]);
    assert_eq!(
        values(&selected, SplitCreationKind::Recipient),
        ["bcc@example.test"]
    );
    for choice in &selected.choices {
        assert!(
            choice
                .value
                .chars()
                .all(|c| !c.is_control() && !crate::config::is_format_char(c))
        );
        assert!(choice.filter.len() <= filter::MAX_FILTER_CHARS);
    }
    assert!(!format!("{selected:?}").contains("bcc@example.test"));
    assert!(!format!("{:?}", selected.choices).contains("bcc@example.test"));
}
