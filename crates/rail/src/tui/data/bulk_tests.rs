//! The two reads bulk selection adds, against a seeded store: a match read a newer press
//! overtakes, and what the `Matched` and `Sender` events put in the log.

use std::time::Duration;

use rail_core::paths::Paths;
use rail_core::store::view::PageAt;

use super::tests::{events, request};
use super::*;
use crate::tui::test_util::{inbox_threads, seed_store};

#[path = "split_capture_tests.rs"]
mod split_capture_tests;

fn identity_store(paths: &Paths) -> (rail_core::store::Store, rail_core::splits::ThreadRef) {
    let envelopes: Vec<_> = inbox_threads("w", 1).into_iter().map(|e| (0, e)).collect();
    let mut store = seed_store(paths, &[("work", "w@example.com")], &envelopes);
    store.install_split_schema_for_test().unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,
         daily_request_limit) VALUES(1,?1,'synthetic',1,1,2)",
            [rail_core::splits::ConfigRevision::from_bytes(b"identity-read").to_string()],
        )
        .unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
         VALUES(1,1,1700000000,1);
         INSERT INTO split_thread_state(thread_id,incarnation)
         VALUES(1,'00000000-0000-4000-8000-000000000001')
         ON CONFLICT(thread_id) DO UPDATE SET incarnation=excluded.incarnation;",
        )
        .unwrap();
    let expected = serde_json::from_value(serde_json::json!({
        "account_id": 1, "account_address": "w@example.com", "thread_id": 1,
        "remote_thread_id": "wt0", "incarnation": "00000000-0000-4000-8000-000000000001"
    }))
    .unwrap();
    (store, expected)
}

fn replace_identity(store: &rail_core::store::Store) {
    store
        .conn()
        .execute_batch(
            "UPDATE threads SET remote_id='replacement-thread' WHERE id=1;
         UPDATE split_thread_state SET incarnation='00000000-0000-4000-8000-000000000002'
         WHERE thread_id=1;",
        )
        .unwrap();
}

#[tokio::test]
async fn split_selection_bulk_read_retains_the_exact_reference_after_identity_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (store, expected) = identity_store(&paths);
    let reader = StoreReader::new(paths.db_file());
    let got = events(
        reader.matching_targets(request(1, PageAt::First), 10),
        1,
        Duration::from_secs(5),
    )
    .await;
    let [
        MailEvent::Matched {
            result: Ok(rows), ..
        },
    ] = got.as_slice()
    else {
        panic!("actual bulk read failed: {got:?}")
    };
    assert_eq!(rows.len(), 1);
    let (key, account_id, _, _, reference) = &rows[0];
    assert_eq!(reference.as_ref(), Some(&expected));
    assert_eq!(key.thread_id, expected.thread_id);
    assert_eq!(*account_id, expected.account_id);
    replace_identity(&store);
    let got = events(
        reader.list(request(2, PageAt::First)),
        1,
        Duration::from_secs(5),
    )
    .await;
    let [
        MailEvent::Listed {
            result: Ok(outcome),
            ..
        },
    ] = got.as_slice()
    else {
        panic!("actual replacement list read failed: {got:?}")
    };
    assert_ne!(outcome.page.rows[0].split_ref.as_ref(), Some(&expected));
    assert_eq!(reference.as_ref(), Some(&expected));
}

#[tokio::test]
async fn split_selection_reader_read_retains_the_exact_reference_after_identity_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (store, expected) = identity_store(&paths);
    let reader = StoreReader::new(paths.db_file());
    let got = events(reader.thread(7, 1), 1, Duration::from_secs(5)).await;
    let [
        MailEvent::Thread {
            seq: 7,
            result: Ok(Some(detail)),
            ..
        },
    ] = got.as_slice()
    else {
        panic!("actual reader read failed: {got:?}")
    };
    assert_eq!(detail.split_ref.as_ref(), Some(&expected));
    assert_eq!(detail.account_id, expected.account_id);
    assert_eq!(detail.messages.len(), 1);
    replace_identity(&store);
    let fresh = store.thread_detail(1).unwrap().unwrap();
    assert_ne!(fresh.split_ref.as_ref(), Some(&expected));
    assert_eq!(detail.split_ref.as_ref(), Some(&expected));
    assert!(!format!("{detail:?}").contains("w@example.com"));
}

fn invalid_identity_reader() -> (tempfile::TempDir, StoreReader) {
    corrupt_identity_reader("'invalid-identity'")
}

fn corrupt_identity_reader(value: &str) -> (tempfile::TempDir, StoreReader) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (store, _) = identity_store(&paths);
    store
        .conn()
        .execute(
            &format!("UPDATE split_thread_state SET incarnation={value} WHERE thread_id=1"),
            [],
        )
        .unwrap();
    (tmp, StoreReader::new(paths.db_file()))
}

async fn assert_invalid_identity_page(scope: ScopeChoice) {
    let (_tmp, reader) = invalid_identity_reader();
    assert_identity_page(&reader, scope).await;
}

async fn assert_identity_page(reader: &StoreReader, scope: ScopeChoice) {
    let mut asked = request(1, PageAt::First);
    asked.scope = scope;
    let got = events(reader.list(asked), 1, Duration::from_secs(5)).await;
    let [
        MailEvent::Listed {
            result: Ok(outcome),
            ..
        },
    ] = got.as_slice()
    else {
        panic!("optional malformed identity hid the ordinary page: {got:?}")
    };
    assert_eq!(outcome.page.rows.len(), 1);
    assert_eq!(outcome.page.rows[0].key.thread_id, 1);
    assert!(outcome.page.rows[0].split_ref.is_none());
}

#[tokio::test]
async fn split_selection_invalid_reference_keeps_ordinary_inbox_visible() {
    assert_invalid_identity_page(ScopeChoice::Unified).await;
}

#[tokio::test]
async fn split_selection_invalid_reference_keeps_unsorted_visible() {
    assert_invalid_identity_page(ScopeChoice::Unsorted).await;
}

#[tokio::test]
async fn split_selection_invalid_reference_keeps_reader_messages_visible() {
    let (_tmp, reader) = invalid_identity_reader();
    assert_identity_thread(&reader).await;
}

async fn assert_identity_thread(reader: &StoreReader) {
    let got = events(reader.thread(1, 1), 1, Duration::from_secs(5)).await;
    let [
        MailEvent::Thread {
            result: Ok(Some(detail)),
            ..
        },
    ] = got.as_slice()
    else {
        panic!("optional malformed identity hid the reader: {got:?}")
    };
    assert_eq!(detail.thread_id, 1);
    assert_eq!(detail.messages.len(), 1);
    assert!(detail.split_ref.is_none());
}

#[tokio::test]
async fn split_selection_invalid_reference_keeps_bulk_targets_visible() {
    let (_tmp, reader) = invalid_identity_reader();
    assert_identity_targets(&reader).await;
}

async fn assert_identity_targets(reader: &StoreReader) {
    let got = events(
        reader.matching_targets(request(1, PageAt::First), 10),
        1,
        Duration::from_secs(5),
    )
    .await;
    let [
        MailEvent::Matched {
            result: Ok(rows), ..
        },
    ] = got.as_slice()
    else {
        panic!("optional malformed identity hid bulk targets: {got:?}")
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0.thread_id, 1);
    assert!(rows[0].4.is_none());
}

#[tokio::test]
async fn split_selection_blob_reference_keeps_ordinary_inbox_visible() {
    let (_tmp, reader) = corrupt_identity_reader("X'FF'");
    assert_identity_page(&reader, ScopeChoice::Unified).await;
}

#[tokio::test]
async fn split_selection_blob_reference_keeps_unsorted_visible() {
    let (_tmp, reader) = corrupt_identity_reader("X'FF'");
    assert_identity_page(&reader, ScopeChoice::Unsorted).await;
}

#[tokio::test]
async fn split_selection_blob_reference_keeps_reader_messages_visible() {
    let (_tmp, reader) = corrupt_identity_reader("X'FF'");
    assert_identity_thread(&reader).await;
}

#[tokio::test]
async fn split_selection_blob_reference_keeps_bulk_targets_visible() {
    let (_tmp, reader) = corrupt_identity_reader("X'FF'");
    assert_identity_targets(&reader).await;
}

#[tokio::test]
async fn split_selection_invalid_utf8_reference_keeps_ordinary_inbox_visible() {
    let (_tmp, reader) = corrupt_identity_reader("CAST(X'FF' AS TEXT)");
    assert_identity_page(&reader, ScopeChoice::Unified).await;
}

#[tokio::test]
async fn split_selection_invalid_utf8_reference_keeps_reader_messages_visible() {
    let (_tmp, reader) = corrupt_identity_reader("CAST(X'FF' AS TEXT)");
    assert_identity_thread(&reader).await;
}

#[tokio::test]
async fn split_selection_metadata_does_not_swallow_database_failures() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (store, _) = identity_store(&paths);
    store
        .conn()
        .execute_batch("DROP TABLE split_thread_state")
        .unwrap();
    let reader = StoreReader::new(paths.db_file());
    let got = events(reader.thread(1, 1), 1, Duration::from_secs(5)).await;
    assert!(
        matches!(
            got.as_slice(),
            [MailEvent::Thread {
                result: Err(ReadError::Failed(_)),
                ..
            }]
        ),
        "a genuine SQL failure must remain an error: {got:?}"
    );
}

#[tokio::test]
async fn a_match_read_overtaken_by_a_newer_one_skips_its_query() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let envelopes: Vec<_> = inbox_threads("w", 3).into_iter().map(|e| (0, e)).collect();
    seed_store(&paths, &[("work", "w@example.com")], &envelopes);
    let reader = StoreReader::new(paths.db_file());
    let older = reader.matching_targets(request(1, PageAt::First), 10);
    let newer = reader.matching_targets(request(2, PageAt::First), 10);
    let got = events(older, 1, Duration::from_secs(5)).await;
    assert!(
        matches!(
            got.as_slice(),
            [MailEvent::Matched {
                seq: 1,
                result: Err(ReadError::Stale)
            }]
        ),
        "{got:?}"
    );
    assert_eq!(
        reader.queries(),
        0,
        "the stale read never reached the store"
    );
    let got = events(newer, 1, Duration::from_secs(5)).await;
    let [
        MailEvent::Matched {
            seq: 2,
            result: Ok(targets),
        },
    ] = got.as_slice()
    else {
        panic!("{got:?}")
    };
    assert_eq!(targets.len(), 3);
    assert_eq!(reader.queries(), 1);
}

#[test]
fn the_bulk_events_log_names_and_numbers_only() {
    let sender = MailEvent::Sender {
        seq: 1,
        result: Ok(Some(rail_core::provider::Mailbox {
            name: None,
            address: "dana@example.com".into(),
        })),
    };
    let line = format!("{sender:?}");
    assert!(!line.contains("example.com"), "{line}");
    assert!(!line.contains("Mailbox"), "{line}");
    assert!(
        line.contains("seq: 1") && line.contains("ok: true"),
        "{line}"
    );

    let key = |id: i64| rail_core::store::view::ThreadKey {
        last_date: id,
        thread_id: id,
    };
    let matched = MailEvent::Matched {
        seq: 1,
        result: Ok(vec![
            (key(41), 1, false, true, None),
            (key(42), 1, true, false, None),
            (key(43), 2, false, false, None),
        ]),
    };
    let line = format!("{matched:?}");
    assert!(line.contains("len: 3"), "{line}");
    for id in ["41", "42", "43"] {
        assert!(!line.contains(id), "a thread id reached the log: {line}");
    }

    let failed = MailEvent::Matched {
        seq: 2,
        result: Err(ReadError::NotSetUp),
    };
    let line = format!("{failed:?}");
    assert!(
        line.contains("ok: false") && line.contains("len: 0"),
        "{line}"
    );
}
