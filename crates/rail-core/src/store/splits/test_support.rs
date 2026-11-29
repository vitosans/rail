use std::collections::BTreeMap;

use rusqlite::{Connection, Transaction, params};
use serde_json::json;

use super::*;
use crate::config::SecretsBackend;
use crate::ops::splits::SplitRouteRequest;
use crate::splits::*;
use crate::store::Store;

pub(super) fn seed(conn: &Connection, account: i64, thread: i64) {
    conn.execute(
        "INSERT OR IGNORE INTO accounts(id,name,kind,address) VALUES (?1,?2,'gmail',?3)",
        params![
            account,
            format!("account{account}"),
            format!("owner{account}@example.test")
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO folders(id,account_id,remote_id,name,kind)
        VALUES (?1,?1,'inbox','Inbox','inbox')",
        [account],
    )
    .unwrap();
    let remote = if thread <= 2 {
        "same-remote".to_owned()
    } else {
        format!("remote{thread}")
    };
    conn.execute(
        "INSERT INTO threads(id,account_id,remote_id) VALUES (?1,?2,?3)",
        params![thread, account, remote],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
        date,internal_date,snippet,body_text,body_fetched_at)
        VALUES (?1,?2,?1,CAST(?1 AS TEXT),?3,'[]',1700000000,1700000000000,'snippet','body',1)",
        params![
            thread,
            account,
            r#"[{"address":"sender@example.test","name":"Sender"}]"#
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message_folders(message_id,folder_id) VALUES (?1,?2)",
        params![thread, account],
    )
    .unwrap();
    if conn.table_exists(None, "split_verified_bodies").unwrap() {
        mark_fetched_thread_bodies(conn, thread);
    }
}

pub(super) fn mark_fetched_thread_bodies(conn: &Connection, thread: i64) {
    conn.execute(
        "INSERT INTO split_verified_bodies(message_id)
         SELECT id FROM messages WHERE thread_id=?1 AND body_fetched_at IS NOT NULL
         AND body_text IS NOT NULL ON CONFLICT(message_id) DO NOTHING",
        [thread],
    )
    .unwrap();
}

pub(super) fn definition() -> SplitDefinition {
    SplitDefinition {
        id: SplitId::new(),
        name: "Billing".into(),
        question: "Is this a bill?".into(),
        filter: String::new(),
        enabled: true,
        hide_empty: false,
        remove_from_unsorted: true,
    }
}

pub(super) fn snapshot() -> SplitSnapshot {
    let first = definition();
    let mut second = definition();
    second.name = "Follow up".into();
    second.question = "Does this need a reply?".into();
    SplitSnapshot {
        revision: ConfigRevision::from_bytes(b"config1"),
        enabled: true,
        active_accounts: (1..=2)
            .map(|account_id| SplitAccount {
                account_id,
                address: format!("owner{account_id}@example.test"),
            })
            .collect(),
        consented_accounts: vec![1, 2],
        daily_request_limit: 2,
        setup: Some(SplitSetupRecord {
            setup_version: 1,
            credential_backend: SecretsBackend::File,
            credential_ref: CredentialRef::new(),
        }),
        definitions: vec![first, second],
    }
}

pub(super) fn fixture() -> (Connection, SplitSnapshot) {
    let mut conn = Store::open_in_memory().unwrap().into_connection();
    seed(&conn, 1, 1);
    seed(&conn, 2, 2);
    let snapshot = snapshot();
    grant(&conn, &snapshot.consented_accounts);
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    crate::store::mark_split_fixture_bodies(&conn).unwrap();
    (conn, snapshot)
}

pub(super) fn persisted_fixture() -> (tempfile::TempDir, Connection, SplitSnapshot) {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = Store::open(&dir.path().join("db"))
        .unwrap()
        .into_connection();
    seed(&conn, 1, 1);
    seed(&conn, 2, 2);
    let snapshot = snapshot();
    grant(&conn, &snapshot.consented_accounts);
    write(&mut conn, |tx| reconcile(tx, &snapshot));
    crate::store::mark_split_fixture_bodies(&conn).unwrap();
    (dir, conn, snapshot)
}

pub(super) fn grant(conn: &Connection, ids: &[i64]) {
    let accounts = ids
        .iter()
        .map(|id| {
            conn.query_row("SELECT address FROM accounts WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        })
        .collect::<Vec<_>>();
    let tx = conn.unchecked_transaction().unwrap();
    if accounts.is_empty() {
        super::consent::revoke(&tx).unwrap();
    } else {
        super::consent::record(
            &tx,
            &accounts,
            hosted_consent::CONSENT_VERSION,
            hosted_consent::PAYLOAD_VERSION,
            1_700_000_000,
        )
        .unwrap();
    }
    tx.commit().unwrap();
}

pub(super) fn write<T>(
    conn: &mut Connection,
    f: impl FnOnce(&Transaction<'_>) -> Result<T, SplitStoreError>,
) -> T {
    let tx = conn.transaction().unwrap();
    let result = f(&tx).unwrap();
    tx.commit().unwrap();
    result
}

pub(super) fn request(
    conn: &Connection,
    snapshot: &SplitSnapshot,
    ids: &[i64],
) -> SplitRouteRequest {
    SplitRouteRequest {
        threads: ids
            .iter()
            .map(|id| thread_ref(conn, *id).unwrap().unwrap())
            .collect(),
        source_split_id: Some(snapshot.definitions[0].id),
        destination_split_id: Some(snapshot.definitions[1].id),
        scope: SplitScope::Conversation,
        expected_revision: snapshot.revision.clone(),
        expected_rules_revision: runtime(conn).unwrap().rules_revision,
    }
}

pub(super) fn prepared(conn: &Connection, id: i64) -> PreparedInput {
    let thread = thread_ref(conn, id).unwrap().unwrap();
    let dirty = conn
        .query_row(
            "SELECT dirty_revision FROM split_thread_state WHERE thread_id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    PreparedInput {
        thread,
        expected_dirty_revision: dirty,
        canonical: CanonicalInput {
            hash: InputHash::from_bytes(b"synthetic-state"),
            state: json!({"test":true}),
            completeness: InputCompleteness::Complete,
        },
        anchor: Some(RoutingSender {
            address: "sender@example.test".into(),
            domain: "example.test".into(),
        }),
    }
}

pub(super) fn evaluation(snapshot: &SplitSnapshot, input: &PreparedInput) -> EvaluationRequest {
    crate::splits::input::evaluation_request(&input.canonical, &snapshot.definitions).unwrap()
}

pub(super) fn lease(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    id: i64,
    now: i64,
) -> ClaimedEvaluation {
    let input = prepared(conn, id);
    write(conn, |tx| prepare(tx, &input));
    let request = evaluation(snapshot, &input);
    write(conn, |tx| claim(tx, &input, &request, now)).unwrap()
}

pub(super) fn answers(snapshot: &SplitSnapshot) -> ValidatedBatch {
    ValidatedBatch {
        mail_evidence: None,
        answers: snapshot.definitions.iter().map(|s| (s.id, 0.9)).collect(),
        usage: None,
    }
}

pub(super) fn reserved(outcome: RequestReservation) -> BudgetReservation {
    match outcome {
        RequestReservation::Reserved(reservation) => reservation,
        RequestReservation::BudgetPaused { .. } => panic!("unexpected budget pause"),
        RequestReservation::ProviderDeferred { .. } => panic!("unexpected provider cooldown"),
    }
}

pub(super) fn kinds(conn: &Connection, thread: i64) -> BTreeMap<String, String> {
    conn.prepare("SELECT split_id,kind FROM split_memberships WHERE thread_id=?1 ORDER BY split_id")
        .unwrap()
        .query_map([thread], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

pub(super) fn dump(conn: &Connection) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    let names:Vec<String>=conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'split_%' ORDER BY name").unwrap()
        .query_map([],|r|r.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
    names
        .into_iter()
        .map(|name| {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {name} ORDER BY rowid"))
                .unwrap();
            let count = stmt.column_count();
            let rows = stmt
                .query_map([], |r| {
                    (0..count).map(|i| r.get(i)).collect::<Result<Vec<_>, _>>()
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            (name, rows)
        })
        .collect()
}
