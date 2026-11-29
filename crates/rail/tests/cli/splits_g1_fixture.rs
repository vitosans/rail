//! Synthetic repository fixture for independent G1 checks; never opens user state.

use rail_core::ops::splits::{SplitRouteRequest, SplitRouteResponse};
use rail_core::splits::{PreparedInput, RoutingSender, SplitId, SplitScope, SplitSnapshot};
use rail_core::store::{Store, splits};
use serde_json::json;

pub(super) fn store() -> (Store, SplitSnapshot) {
    let mut store = Store::open_in_memory().unwrap();
    let snapshot = seed(&store);
    grant(&mut store, &snapshot, 1);
    reconcile(&store, &snapshot);
    rail_core::store::mark_split_fixture_bodies(store.conn()).unwrap();
    prepare(&store, 1);
    prepare(&store, 3);
    (store, snapshot)
}

pub(super) fn consent_write(snapshot: &SplitSnapshot, approved_at: i64) -> splits::SplitWrite {
    use rail_core::splits::hosted_consent::{CONSENT_VERSION, PAYLOAD_VERSION};

    let accounts = snapshot
        .active_accounts
        .iter()
        .filter(|account| snapshot.consented_accounts.contains(&account.account_id))
        .map(|account| account.address.clone())
        .collect();
    splits::SplitWrite::RecordConsent {
        accounts,
        consent_version: CONSENT_VERSION,
        payload_version: PAYLOAD_VERSION,
        approved_at,
    }
}

pub(super) fn grant(store: &mut Store, snapshot: &SplitSnapshot, approved_at: i64) {
    store
        .split_write(&consent_write(snapshot, approved_at), approved_at)
        .unwrap();
}

/// Seed mail and return configuration without initializing split runtime state.
pub(super) fn seed(store: &Store) -> SplitSnapshot {
    store
        .conn()
        .execute_batch(
            r#"
        INSERT INTO accounts(id,name,kind,address) VALUES
          (1,'reader','gmail','reader@example.test'),(2,'other','gmail','other@example.test');
        INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES
          (1,1,'inbox','Inbox','inbox'),(2,2,'inbox','Inbox','inbox');
        INSERT INTO threads(id,account_id,remote_id) VALUES
          (1,1,'qa-remote-thread'),(2,2,'qa-remote-thread'),(3,1,'qa-other-thread');
        INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
          subject,date,internal_date,snippet,body_text,body_fetched_at)
        SELECT id,account_id,id,'qa-remote-message-'||(id-1),
          '[{"address":"sender@example.test","name":"Sender"}]',
          '[{"address":"reader@example.test"}]','subject-'||(id-1),
          1700000000+id-1,(1700000000+id-1)*1000,'synthetic snippet',
          'synthetic body '||(id-1),1 FROM threads;
        INSERT INTO message_folders(message_id,folder_id) VALUES (1,1),(2,2),(3,1);
    "#,
        )
        .unwrap();
    snapshot()
}

fn snapshot() -> SplitSnapshot {
    let definitions: Vec<_> = [(1, "Billing"), (2, "Reply")]
        .into_iter()
        .map(|(id, name)| {
            json!({"id":format!("10000000-0000-4000-8000-{id:012}"),"name":name,
            "question":format!("Does this concern {name}?"),"filter":"","enabled":true,
            "hide_empty":false,"remove_from_unsorted":true})
        })
        .collect();
    serde_json::from_value(json!({
        "revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "enabled":true,"active_accounts":[
            {"account_id":1,"address":"reader@example.test"},
            {"account_id":2,"address":"other@example.test"}],
        "consented_accounts":[1,2],"daily_request_limit":100,
        "setup":{"setup_version":1,"credential_backend":"file",
            "credential_ref":"00000000-0000-4000-8000-000000000001"},
        "definitions":definitions
    }))
    .unwrap()
}

pub(super) fn reconcile(store: &Store, snapshot: &SplitSnapshot) {
    let transaction = store.conn().unchecked_transaction().unwrap();
    splits::reconcile(&transaction, snapshot).unwrap();
    transaction.commit().unwrap();
}

fn prepare(store: &Store, id: i64) {
    let mut raw = super::raw_conversation(1);
    raw.thread = splits::thread_ref(store.conn(), id).unwrap().unwrap();
    raw.messages[0] = super::raw_message(id - 1);
    raw.dirty_revision = store
        .conn()
        .query_row(
            "SELECT dirty_revision FROM split_thread_state WHERE thread_id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    let input = PreparedInput {
        thread: raw.thread.clone(),
        expected_dirty_revision: raw.dirty_revision,
        canonical: rail_core::splits::canonical_input(&raw).unwrap(),
        anchor: Some(RoutingSender {
            address: "sender@example.test".into(),
            domain: "example.test".into(),
        }),
    };
    let transaction = store.conn().unchecked_transaction().unwrap();
    splits::prepare(&transaction, &input).unwrap();
    transaction.commit().unwrap();
}

pub(super) fn request(store: &Store, snapshot: &SplitSnapshot, ids: &[i64]) -> SplitRouteRequest {
    SplitRouteRequest {
        threads: ids
            .iter()
            .map(|id| splits::thread_ref(store.conn(), *id).unwrap().unwrap())
            .collect(),
        source_split_id: None,
        destination_split_id: Some(snapshot.definitions[0].id),
        scope: SplitScope::Conversation,
        expected_revision: snapshot.revision.clone(),
        expected_rules_revision: splits::runtime(store.conn()).unwrap().rules_revision,
    }
}

pub(super) fn commit(store: &Store, request: &SplitRouteRequest, now: i64) -> SplitRouteResponse {
    let transaction = store.conn().unchecked_transaction().unwrap();
    let response = splits::route(&transaction, request, now).unwrap();
    transaction.commit().unwrap();
    response
}

pub(super) fn broad_request(store: &Store, snapshot: &SplitSnapshot) -> SplitRouteRequest {
    let mut initial = request(store, snapshot, &[1]);
    initial.scope = SplitScope::Sender;
    commit(store, &initial, 10);
    let mut specific = request(store, snapshot, &[1]);
    specific.source_split_id = Some(snapshot.definitions[1].id);
    specific.destination_split_id = None;
    commit(store, &specific, 11);
    let mut broad = request(store, snapshot, &[1]);
    broad.source_split_id = Some(snapshot.definitions[0].id);
    broad.destination_split_id = Some(snapshot.definitions[1].id);
    broad.scope = SplitScope::Sender;
    broad
}

pub(super) fn count(store: &Store, query: &str) -> i64 {
    store.conn().query_row(query, [], |row| row.get(0)).unwrap()
}

pub(super) fn membership(store: &Store, thread_id: i64, split_id: SplitId) -> String {
    store
        .conn()
        .query_row(
            "SELECT kind FROM split_memberships WHERE thread_id=?1 AND split_id=?2",
            (thread_id, split_id.to_string()),
            |row| row.get(0),
        )
        .unwrap()
}
