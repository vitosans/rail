//! Exercise split writes through the real store owner and its bounded channel.

use std::path::Path;
use std::time::Duration;

use rail_core::config::SecretsBackend;
use rail_core::error::ErrorClass;
use rail_core::ops::splits::SplitRouteRequest;
use rail_core::ops::{Action, RowToken};
use rail_core::provider::{Body, FolderKind, RemoteFolder};
use rail_core::splits::hosted_consent::{CONSENT_VERSION, PAYLOAD_VERSION};
use rail_core::splits::input::evaluation_request;
use rail_core::splits::*;
use rail_core::store::Store;
use rail_core::store::outbox::{NewAction, OutboxOutcome, OutboxWrite};
use rail_core::store::splits::{self, RequestReservation, SplitWrite, SplitWriteOutcome};
use rail_core::sync::batch::Batch;
use rail_core::sync::{WriterHandle, spawn_writer};

fn fixture(db: &Path) -> SplitSnapshot {
    let store = Store::open(db).unwrap();
    store.conn().execute_batch(
        r#"INSERT INTO accounts(id,name,kind,address) VALUES(1,'work','gmail','owner@example.test');
         INSERT INTO folders(id,account_id,remote_id,name,kind) VALUES(1,1,'inbox','Inbox','inbox');
         INSERT INTO threads(id,account_id,remote_id) VALUES(1,1,'first'),(2,1,'second');
         INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,date,internal_date,
           snippet,body_text,body_fetched_at) VALUES
           (1,1,1,'first','[{"address":"sender@example.test"}]','[]',1700000000,1700000000000,'hello','body',1),
           (2,1,2,'second','[{"address":"sender@example.test"}]','[]',1700000000,1700000000000,'hello','body',1);
         INSERT INTO message_folders(message_id,folder_id) VALUES(1,1),(2,1);"#,
    ).unwrap();
    SplitSnapshot {
        revision: ConfigRevision::from_bytes(b"writer-config"),
        enabled: true,
        active_accounts: vec![SplitAccount {
            account_id: 1,
            address: "owner@example.test".into(),
        }],
        consented_accounts: vec![1],
        daily_request_limit: 1,
        setup: Some(SplitSetupRecord {
            setup_version: 1,
            credential_backend: SecretsBackend::File,
            credential_ref: CredentialRef::new(),
        }),
        definitions: vec![SplitDefinition {
            id: SplitId::new(),
            name: "Billing".into(),
            question: "Does this need payment?".into(),
            filter: String::new(),
            enabled: true,
            hide_empty: false,
            remove_from_unsorted: true,
        }],
    }
}

async fn initialize(writer: &WriterHandle, snapshot: &SplitSnapshot, now: i64) {
    let receipt = writer
        .split_at(
            SplitWrite::RecordConsent {
                accounts: vec!["owner@example.test".into()],
                consent_version: CONSENT_VERSION,
                payload_version: PAYLOAD_VERSION,
                approved_at: now,
            },
            now,
        )
        .await
        .unwrap();
    assert!(matches!(receipt, SplitWriteOutcome::Applied(true)));
    let result = writer
        .split_at(
            SplitWrite::Reconcile {
                snapshot: Box::new(snapshot.clone()),
            },
            now,
        )
        .await
        .unwrap();
    assert!(matches!(result, SplitWriteOutcome::Runtime(state) if state.ready));
}

#[tokio::test]
async fn split_writer_commits_routes_and_keeps_working_after_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let snapshot = fixture(&db);
    let (writer, task) = spawn_writer(&db).unwrap();
    initialize(&writer, &snapshot, 10).await;
    let reader = Store::open_reader(&db).unwrap();
    let state = splits::runtime(reader.conn()).unwrap();
    let mut request = SplitRouteRequest {
        threads: vec![splits::thread_ref(reader.conn(), 1).unwrap().unwrap()],
        source_split_id: None,
        destination_split_id: Some(snapshot.definitions[0].id),
        scope: SplitScope::Conversation,
        expected_revision: ConfigRevision::from_bytes(b"stale"),
        expected_rules_revision: state.rules_revision,
    };
    let error = writer
        .split_at(
            SplitWrite::Route {
                request: request.clone(),
            },
            11,
        )
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::Permanent);
    assert_eq!(error.detail.unwrap().get(), "conflict");
    let rules: i64 = reader
        .conn()
        .query_row("SELECT count(*) FROM split_rules", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        rules, 0,
        "a rejected write must not leave partial routing state"
    );
    assert_eq!(splits::runtime(reader.conn()).unwrap(), state);
    request.expected_revision = snapshot.revision.clone();
    route_and_undo(&writer, &reader, request).await;
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}

async fn route_and_undo(writer: &WriterHandle, reader: &Store, request: SplitRouteRequest) {
    let rules_revision = request.expected_rules_revision;
    let SplitWriteOutcome::Routed(routed) = writer
        .split_at(SplitWrite::Route { request }, 12)
        .await
        .unwrap()
    else {
        panic!("route returned the wrong outcome");
    };
    assert!(routed.rules_revision > rules_revision);
    assert_eq!(
        reader
            .conn()
            .query_row(
                "SELECT count(*) FROM split_rules WHERE decision='include'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert!(matches!(
        writer
            .split_at(
                SplitWrite::Undo {
                    token: routed.undo_token
                },
                13
            )
            .await
            .unwrap(),
        SplitWriteOutcome::Undone(_)
    ));
    assert_eq!(
        reader
            .conn()
            .query_row(
                "SELECT count(*) FROM split_rules WHERE decision<>'cleared'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

async fn claim(
    writer: &WriterHandle,
    reader: &Store,
    snapshot: &SplitSnapshot,
    id: i64,
    now: i64,
) -> LeaseToken {
    let thread = splits::thread_ref(reader.conn(), id).unwrap().unwrap();
    let raw = splits::raw_conversation(reader.conn(), &thread).unwrap();
    let input = PreparedInput {
        thread,
        expected_dirty_revision: raw.dirty_revision,
        canonical: canonical_input(&raw).unwrap(),
        anchor: raw.anchor,
    };
    let request = evaluation_request(&input.canonical, &snapshot.definitions).unwrap();
    assert!(matches!(
        writer
            .split_at(
                SplitWrite::Prepare {
                    input: Box::new(input.clone())
                },
                now
            )
            .await
            .unwrap(),
        SplitWriteOutcome::Prepared(true)
    ));
    let SplitWriteOutcome::Claimed(Some(claimed)) = writer
        .split_at(
            SplitWrite::Claim {
                input: Box::new(input),
                request: Box::new(request),
            },
            now,
        )
        .await
        .unwrap()
    else {
        panic!("prepared eligible conversation was not claimed");
    };
    claimed.lease
}

#[tokio::test]
async fn split_writer_budget_pause_commits_and_reservations_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let snapshot = fixture(&db);
    let (writer, task) = spawn_writer(&db).unwrap();
    let now = 1_794_528_010;
    initialize(&writer, &snapshot, now).await;
    let reader = Store::open_reader(&db).unwrap();
    let first = claim(&writer, &reader, &snapshot, 1, now).await;
    let second = claim(&writer, &reader, &snapshot, 2, now).await;
    assert!(matches!(
        writer
            .split_at(
                SplitWrite::ReserveRequest {
                    lease: first,
                    utc_day: "2026-11-13".into()
                },
                now
            )
            .await
            .unwrap(),
        SplitWriteOutcome::Reservation(RequestReservation::Reserved(_))
    ));
    let result = writer
        .split_at(
            SplitWrite::ReserveRequest {
                lease: second,
                utc_day: "2026-11-13".into(),
            },
            now,
        )
        .await
        .unwrap();
    assert!(matches!(
        result,
        SplitWriteOutcome::Reservation(RequestReservation::BudgetPaused { .. })
    ));
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
    drop(reader);
    assert_paused_reservation(&db, now);
}

fn assert_paused_reservation(db: &Path, approved_at: i64) {
    let reopened = Store::open_reader(db).unwrap();
    assert!(
        splits::consent_covers(
            reopened.conn(),
            &["owner@example.test".into()],
            CONSENT_VERSION,
            PAYLOAD_VERSION,
            approved_at,
        )
        .unwrap()
    );
    assert_eq!(
        reopened
            .conn()
            .query_row(
                "SELECT requests_started FROM split_budget WHERE utc_day='2026-11-13'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    let (state, lease): (String, Option<String>) = reopened
        .conn()
        .query_row(
            "SELECT state,lease_id FROM split_jobs WHERE thread_id=2",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "budget_paused");
    assert!(
        lease.is_none(),
        "paused reservations commit their lease release"
    );
}

const INPUT_NOW: i64 = 1_700_000_000;

async fn projected_fixture(
    filter: &str,
    abort_dirty: bool,
) -> (
    tempfile::TempDir,
    WriterHandle,
    rail_core::sync::writer::WriterTask,
    Store,
    SplitSnapshot,
) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut snapshot = fixture(&db);
    snapshot.definitions[0].filter = filter.into();
    let (writer, task) = spawn_writer(&db).unwrap();
    initialize(&writer, &snapshot, INPUT_NOW).await;
    let reader = Store::open_reader(&db).unwrap();
    publish_fixture_membership(&writer, &reader, &snapshot).await;
    if abort_dirty {
        Store::open(&db)
            .unwrap()
            .conn()
            .execute_batch(
                "CREATE TRIGGER refuse_split_dirty BEFORE UPDATE ON split_thread_state
             WHEN NEW.dirty_revision > OLD.dirty_revision
             BEGIN SELECT RAISE(ABORT, 'controlled invalidation failure'); END;",
            )
            .unwrap();
    }
    (dir, writer, task, reader, snapshot)
}

async fn publish_fixture_membership(
    writer: &WriterHandle,
    reader: &Store,
    snapshot: &SplitSnapshot,
) {
    let lease = claim(writer, reader, snapshot, 1, INPUT_NOW).await;
    assert!(matches!(
        writer
            .split_at(
                SplitWrite::ReserveRequest {
                    lease: lease.clone(),
                    utc_day: "2023-11-14".into(),
                },
                INPUT_NOW
            )
            .await
            .unwrap(),
        SplitWriteOutcome::Reservation(RequestReservation::Reserved(_))
    ));
    assert!(matches!(
        writer
            .split_at(
                SplitWrite::Complete {
                    lease,
                    batch: ValidatedBatch {
                        mail_evidence: None,
                        answers: [(snapshot.definitions[0].id, 0.99)].into_iter().collect(),
                        usage: None,
                    },
                },
                INPUT_NOW
            )
            .await
            .unwrap(),
        SplitWriteOutcome::Applied(true)
    ));
    assert_eq!(split_count(reader, snapshot), Some(1));
}

fn split_count(reader: &Store, snapshot: &SplitSnapshot) -> Option<u64> {
    splits::view::counts(reader.conn(), &[1]).unwrap().splits[&snapshot.definitions[0].id]
}

fn dirty_revision(reader: &Store, id: i64) -> i64 {
    reader
        .conn()
        .query_row(
            "SELECT dirty_revision FROM split_thread_state WHERE thread_id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap()
}

fn changed_body() -> Batch {
    Batch {
        bodies: vec![(
            "first".into(),
            Body {
                text: "changed cached evidence".into(),
                ..Body::default()
            },
        )],
        at: Some(INPUT_NOW + 1),
        ..Batch::new(1)
    }
}

#[tokio::test]
async fn split_writer_body_change_withdraws_automatic_membership_before_reply() {
    let (_dir, writer, task, reader, snapshot) = projected_fixture("", false).await;
    let before = dirty_revision(&reader, 1);
    writer.write(changed_body()).await.unwrap();
    assert!(dirty_revision(&reader, 1) > before);
    assert_eq!(split_count(&reader, &snapshot), Some(0));
    assert_eq!(
        splits::view::counts(reader.conn(), &[1]).unwrap().unsorted,
        Some(2)
    );
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn split_writer_manual_choice_survives_semantic_body_invalidation() {
    let (_dir, writer, task, reader, snapshot) = projected_fixture("", false).await;
    let state = splits::runtime(reader.conn()).unwrap();
    writer
        .split_at(
            SplitWrite::Route {
                request: SplitRouteRequest {
                    threads: vec![splits::thread_ref(reader.conn(), 1).unwrap().unwrap()],
                    source_split_id: None,
                    destination_split_id: Some(snapshot.definitions[0].id),
                    scope: SplitScope::Conversation,
                    expected_revision: snapshot.revision.clone(),
                    expected_rules_revision: state.rules_revision,
                },
            },
            INPUT_NOW,
        )
        .await
        .unwrap();
    let before = dirty_revision(&reader, 1);
    writer.write(changed_body()).await.unwrap();
    assert!(dirty_revision(&reader, 1) > before);
    assert_eq!(split_count(&reader, &snapshot), Some(1));
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn split_writer_folder_only_batch_reprojects_and_notifies_without_semantic_dirty() {
    let (_dir, writer, task, reader, snapshot) = projected_fixture("", false).await;
    let dirty = dirty_revision(&reader, 1);
    let before = splits::runtime(reader.conn()).unwrap().view_revision;
    for kind in [FolderKind::Sent, FolderKind::Inbox] {
        let inbox = kind == FolderKind::Inbox;
        writer
            .write(Batch {
                folders: Some(vec![RemoteFolder {
                    remote_id: "inbox".into(),
                    name: "Renamed folder".into(),
                    kind,
                    parent: None,
                }]),
                at: Some(INPUT_NOW + 1),
                ..Batch::new(1)
            })
            .await
            .unwrap();
        assert_eq!(split_count(&reader, &snapshot), Some(u64::from(inbox)));
        assert_eq!(dirty_revision(&reader, 1), dirty);
    }
    assert!(splits::runtime(reader.conn()).unwrap().view_revision > before);
    let reserved: i64 = reader
        .conn()
        .query_row(
            "SELECT sum(requests_started) FROM split_budget",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        reserved, 1,
        "folder metadata must reuse unchanged semantic evidence"
    );
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn split_writer_optimistic_read_and_undo_reproject_without_new_evaluation() {
    let (_dir, writer, task, reader, snapshot) = projected_fixture("is:unread", false).await;
    let dirty = dirty_revision(&reader, 1);
    let OutboxOutcome::Enqueued { rows, .. } = writer
        .outbox_at(
            OutboxWrite::Enqueue(NewAction {
                account_id: 1,
                action: Action::Read { on: true },
                threads: vec![1],
                not_before: INPUT_NOW + 100,
                client_token: "read-action".into(),
            }),
            INPUT_NOW,
        )
        .await
        .unwrap()
    else {
        panic!("enqueue outcome");
    };
    assert_eq!(split_count(&reader, &snapshot), Some(0));
    writer
        .outbox_at(
            OutboxWrite::Undo {
                rows: rows
                    .into_iter()
                    .map(|row| RowToken {
                        row,
                        client_token: "read-action".into(),
                    })
                    .collect(),
            },
            INPUT_NOW + 1,
        )
        .await
        .unwrap();
    assert_eq!(split_count(&reader, &snapshot), Some(1));
    assert_eq!(dirty_revision(&reader, 1), dirty);
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}

#[tokio::test]
async fn split_writer_invalidation_error_rolls_back_the_mail_batch() {
    let (_dir, writer, task, reader, snapshot) = projected_fixture("", true).await;
    let before = dirty_revision(&reader, 1);
    assert!(writer.write(changed_body()).await.is_err());
    let body: String = reader
        .conn()
        .query_row("SELECT body_text FROM messages WHERE id=1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(body, "body");
    assert_eq!(dirty_revision(&reader, 1), before);
    assert_eq!(split_count(&reader, &snapshot), Some(1));
    drop(writer);
    assert!(task.finish(Duration::from_secs(5)).await);
}
