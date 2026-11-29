//! Real file-backed reads: identities and publication revisions share one WAL snapshot.

use rail_core::ops::splits::*;
use rail_core::splits::{ConfigRevision, RulesRevision, SplitViewRevision};

use super::*;
use crate::tui::data::split_jobs::{CaptureRead, capture_targets};

fn targets_current(
    store: &rail_core::store::Store,
    expected: &SplitListResponse,
    targets: &[rail_core::splits::ThreadRef],
    after_header: impl FnOnce(),
) -> Result<bool, rail_core::store::StoreError> {
    Ok(capture_targets(store, expected, targets, false, after_header)? == CaptureRead::Current)
}

#[test]
fn teach_capture_allows_only_a_newer_view_with_the_same_identity_and_routing_versions() {
    let temp = tempfile::tempdir().unwrap();
    let (store, selected) = identity_store(&Paths::all_in(temp.path()));
    store
        .conn()
        .execute("UPDATE split_runtime SET view_revision=view_revision+1", [])
        .unwrap();
    let targets = [selected];
    let accepts = |expected: &SplitListResponse| {
        capture_targets(&store, expected, &targets, true, || {}).unwrap() == CaptureRead::Current
    };
    let mut expected = snapshot();
    assert!(accepts(&expected));
    assert!(!targets_current(&store, &expected, &targets, || {}).unwrap());
    expected.rules_revision.0 += 1;
    assert!(!accepts(&expected));
    replace_identity(&store);
    assert!(!accepts(&snapshot()));
}

fn snapshot() -> SplitListResponse {
    SplitListResponse {
        hosted_accounts: Vec::new(),
        revision: ConfigRevision::from_bytes(b"identity-read"),
        view_revision: SplitViewRevision(0),
        rules_revision: RulesRevision(0),
        feature_state: SplitFeatureState::Ready,
        definitions: vec![],
        counts: SplitCounts {
            unsorted: Some(1),
            splits: Default::default(),
        },
        service_status: SplitServiceStatus {
            pause_reason: None,
            pending_count: 0,
            error_count: 0,
            requests_started_today: 0,
            daily_request_limit: 2,
            next_retry_at: None,
            budget_reset_at: 1_800_000_000,
        },
    }
}

#[tokio::test]
async fn split_capture_checks_original_identity_without_reacquiring_reused_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (store, original) = identity_store(&paths);
    let reader = StoreReader::new(paths.db_file());
    let selected = original.clone();
    assert!(
        reader
            .read(move |store| targets_current(store, &snapshot(), &[selected], || {}))
            .await
            .unwrap()
    );
    replace_identity(&store);
    assert!(
        !reader
            .read(move |store| targets_current(store, &snapshot(), &[original], || {}))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn split_capture_rejects_every_stale_publication_component() {
    for changed in ["config", "rules", "view"] {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(tmp.path());
        let (_store, selected) = identity_store(&paths);
        let mut asked = snapshot();
        match changed {
            "config" => asked.revision = ConfigRevision::from_bytes(b"stale"),
            "rules" => asked.rules_revision.0 += 1,
            _ => asked.view_revision.0 += 1,
        }
        assert!(
            !StoreReader::new(paths.db_file())
                .read(move |store| targets_current(store, &asked, &[selected], || {}))
                .await
                .unwrap(),
            "{changed}"
        );
    }
}

#[tokio::test]
async fn split_capture_rejects_missing_consent_inbox_or_publication() {
    for sql in [
        "DELETE FROM split_accounts",
        "DELETE FROM message_folders",
        "UPDATE split_runtime SET enabled=0",
        "UPDATE split_runtime SET ready=0",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(tmp.path());
        let (store, selected) = identity_store(&paths);
        store.conn().execute_batch(sql).unwrap();
        assert!(
            !StoreReader::new(paths.db_file())
                .read(move |store| targets_current(store, &snapshot(), &[selected], || {}))
                .await
                .unwrap(),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn split_capture_mixed_missing_or_duplicate_selection_fails_as_a_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (_store, original) = identity_store(&paths);
    let mut missing = original.clone();
    missing.thread_id = 99;
    let reader = StoreReader::new(paths.db_file());
    for targets in [vec![original.clone(), missing], vec![original; 2], vec![]] {
        assert!(
            !reader
                .read(move |store| targets_current(store, &snapshot(), &targets, || {}))
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn split_capture_header_and_references_share_one_wal_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (writer, original) = identity_store(&paths);
    let reader = StoreReader::new(paths.db_file());
    let selected = original.clone();
    assert!(
        reader
            .read(
                move |store| targets_current(store, &snapshot(), &[selected], || {
                    // The first runtime read has established the snapshot. This real independent
                    // writer commits before the identity query, with no sleeps or scheduler race.
                    replace_identity(&writer);
                    writer
                        .conn()
                        .execute_batch("UPDATE split_runtime SET view_revision=view_revision+1")
                        .unwrap();
                })
            )
            .await
            .unwrap()
    );
    assert!(
        !reader
            .read(move |store| targets_current(store, &snapshot(), &[original], || {}))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn split_capture_accepts_one_hundred_and_rejects_one_hundred_one_distinct_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let envelopes: Vec<_> = inbox_threads("w", 101)
        .into_iter()
        .map(|envelope| (0, envelope))
        .collect();
    let mut store = seed_store(&paths, &[("work", "w@example.com")], &envelopes);
    store.install_split_schema_for_test().unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,
             daily_request_limit) VALUES(1,?1,'synthetic',1,1,2)",
            [snapshot().revision.to_string()],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO split_accounts(account_id,consent_version,approved_at,payload_version)
             VALUES(1,1,1700000000,1)",
            [],
        )
        .unwrap();
    for id in 1..=101 {
        store
            .conn()
            .execute(
                "INSERT INTO split_thread_state(thread_id,incarnation) VALUES(?1,?2)
            ON CONFLICT(thread_id) DO UPDATE SET incarnation=excluded.incarnation",
                (id, format!("00000000-0000-4000-8000-{id:012}")),
            )
            .unwrap();
    }
    let targets: Vec<_> = (1..=101)
        .map(|id| {
            rail_core::store::splits::thread_ref(store.conn(), id)
                .unwrap()
                .unwrap()
        })
        .collect();
    let reader = StoreReader::new(paths.db_file());
    let accepted = targets[..100].to_vec();
    assert!(
        reader
            .read(move |store| targets_current(store, &snapshot(), &accepted, || {}))
            .await
            .unwrap()
    );
    assert!(
        !reader
            .read(move |store| targets_current(store, &snapshot(), &targets, || {}))
            .await
            .unwrap()
    );
}

#[test]
fn split_capture_does_not_commit_the_callers_read_transaction() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let (store, selected) = identity_store(&paths);
    let transaction = store.conn().unchecked_transaction().unwrap();
    assert!(targets_current(&store, &snapshot(), &[selected], || {}).unwrap());
    assert!(!store.conn().is_autocommit());
    transaction.rollback().unwrap();
}
