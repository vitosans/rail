use super::*;
use crate::daemon::splits_runtime::SplitRuntime;
use crate::splits::{ConfigRevision, RuleDecision, ThreadRef};

fn thread_refs(reader: &Store) -> Vec<ThreadRef> {
    reader
        .conn()
        .prepare("SELECT id FROM threads ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| {
            splits::thread_ref(reader.conn(), row.unwrap())
                .unwrap()
                .unwrap()
        })
        .collect()
}

fn example_counts(reader: &Store) -> (i64, i64) {
    reader
        .conn()
        .query_row(
            "SELECT count(*),count(shown) FROM split_personal_examples",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

async fn reject_invalid_selections(client: &DaemonClient, read: &SplitTeachBulkReadRequest) {
    let first = &read.threads[0];
    for invalid in [
        vec![],
        vec![first.clone()],
        vec![first.clone(); 2],
        vec![first.clone(); MAX_TEACH_BULK_THREADS + 1],
    ] {
        let request = SplitTeachBulkReadRequest {
            threads: invalid,
            ..read.clone()
        };
        assert!(
            client
                .call::<op::SplitTeachBulkRead>(&request)
                .await
                .is_err()
        );
    }
    let mut foreign = read.clone();
    foreign.threads[1].account_address = "other@example.test".into();
    assert!(
        client
            .call::<op::SplitTeachBulkRead>(&foreign)
            .await
            .is_err()
    );
}

fn reviewed(preview: SplitTeachBulkReadResponse) -> SplitTeachBulkApplyRequest {
    let items = preview
        .rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| {
            assert!(row.can_learn);
            let proposal = row
                .proposal
                .expect("cold account offers a practice suggestion");
            assert_eq!(proposal.source, SplitTeachProposalSource::Practice);
            SplitTeachBulkItem {
                thread: row.thread,
                review_token: row.review_token,
                proposal: (index == 0).then_some(proposal),
            }
        })
        .collect();
    SplitTeachBulkApplyRequest {
        split_id: preview.split_id,
        decision: RuleDecision::Exclude,
        expected_revision: preview.revision,
        expected_rules_revision: preview.rules_revision,
        expected_epoch: preview.epoch,
        items,
    }
}

async fn apply_review(
    client: &DaemonClient,
    reader: &Store,
    read: &SplitTeachBulkReadRequest,
) -> SplitTeachBulkUndoRequest {
    let preview = client.call::<op::SplitTeachBulkRead>(read).await.unwrap();
    assert!(preview.rows.iter().map(|row| &row.thread).eq(&read.threads));
    let apply = reviewed(preview);
    let mut changed = apply.clone();
    changed.items[1].review_token = ConfigRevision::from_bytes(b"changed since review");
    assert!(
        client
            .call::<op::SplitTeachBulkApply>(&changed)
            .await
            .is_err()
    );
    assert_eq!(example_counts(reader), (0, 0));
    let saved = client
        .call::<op::SplitTeachBulkApply>(&apply)
        .await
        .unwrap();
    assert_eq!(saved.selected_outcomes.len(), 2);
    assert_eq!(example_counts(reader), (2, 1));
    assert!(
        client
            .call::<op::SplitTeachBulkApply>(&apply)
            .await
            .is_err()
    );
    SplitTeachBulkUndoRequest {
        threads: read.threads.clone(),
        split_id: read.split_id,
        undo_token: saved.undo_token,
        expected_revision: apply.expected_revision,
        expected_rules_revision: saved.rules_revision,
        expected_epoch: apply.expected_epoch,
    }
}

async fn undo_review(client: &DaemonClient, reader: &Store, undo: &SplitTeachBulkUndoRequest) {
    let mut partial = undo.clone();
    partial.threads.pop();
    assert!(
        client
            .call::<op::SplitTeachBulkUndo>(&partial)
            .await
            .is_err()
    );
    assert_eq!(example_counts(reader), (2, 1));
    client.call::<op::SplitTeachBulkUndo>(undo).await.unwrap();
    assert_eq!(example_counts(reader), (0, 0));
    assert!(client.call::<op::SplitTeachBulkUndo>(undo).await.is_err());
}

async fn fence_completed_read(
    client: &DaemonClient,
    runtime: &SplitRuntime,
    read: SplitTeachBulkReadRequest,
) {
    // A completed read may not expose subjects after an account was fenced.
    let gate = &runtime.before_bulk_read_return;
    gate.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let second = client.clone();
    let pending = tokio::spawn(async move { second.call::<op::SplitTeachBulkRead>(&read).await });
    tokio::time::timeout(Duration::from_secs(5), gate.reached.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), runtime.fence(false))
        .await
        .unwrap()
        .unwrap();
    gate.armed.store(false, std::sync::atomic::Ordering::SeqCst);
    gate.release.notify_one();
    assert!(pending.await.unwrap().is_err());
}

#[tokio::test]
async fn bulk_teach_socket_applies_mixed_examples_atomically_and_undoes_them_together() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let (split_id, provider) = fixture(&paths);
    let daemon = start_held(&paths, &provider).await;
    let client = daemon.connect().await;
    let listed = super::super::teach::published(&client).await;
    let reader = Store::open_reader(&paths.db_file()).unwrap();
    let threads = thread_refs(&reader);
    assert_eq!(threads.len(), 2);
    let read = SplitTeachBulkReadRequest {
        threads,
        split_id,
        expected_revision: listed.revision,
    };
    reject_invalid_selections(&client, &read).await;
    let undo = apply_review(&client, &reader, &read).await;
    undo_review(&client, &reader, &undo).await;
    fence_completed_read(&client, &daemon.runtime, read).await;
    daemon.stop().await;
}
