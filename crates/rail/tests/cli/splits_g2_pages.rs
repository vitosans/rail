//! Actual writer progress and durable publication; no scheduler or daemon is simulated.

use std::time::Duration;

use rail_core::provider::{Body, FolderKind, RemoteFolder};
use rail_core::splits::{ConfigRevision, SplitId};
use rail_core::store::filter;
use rail_core::store::splits::{
    self, ReconcileProgress, ReconcileToken, SplitWrite, SplitWriteOutcome,
};
use rail_core::store::view::{AccountFilter, ListQuery, PageAt, Scope};
use rail_core::sync::Batch;

use super::g2_fixture::{Fixture, NOW};

async fn begin(fixture: &Fixture) -> ReconcileProgress {
    let SplitWriteOutcome::Reconcile(progress) = fixture
        .writer
        .split_at(
            SplitWrite::BeginReconcile {
                snapshot: Box::new(fixture.snapshot.clone()),
            },
            NOW,
        )
        .await
        .unwrap()
    else {
        panic!("begin outcome")
    };
    progress
}

async fn page(fixture: &Fixture, token: &ReconcileToken) -> ReconcileProgress {
    let SplitWriteOutcome::Reconcile(progress) = fixture
        .writer
        .split_at(
            SplitWrite::ReconcilePage {
                token: token.clone(),
            },
            NOW,
        )
        .await
        .unwrap()
    else {
        panic!("page outcome")
    };
    assert!(
        progress.processed <= 100,
        "one writer turn exceeds the page contract"
    );
    progress
}

async fn ready(fixture: &Fixture, mut progress: ReconcileProgress) -> ReconcileProgress {
    for _ in 0..16 {
        if progress.ready_to_finish {
            return progress;
        }
        progress = page(fixture, &progress.token).await;
    }
    panic!("bounded synthetic rebuild did not finish");
}

fn list(fixture: &Fixture, split: Option<SplitId>) -> Vec<i64> {
    let query = ListQuery {
        scope: split.map_or_else(
            || Scope::Unsorted {
                accounts: vec![1, 2],
            },
            |split_id| Scope::Split {
                accounts: vec![1, 2],
                split_id,
            },
        ),
        filter: filter::parse(""),
        saved: None,
        account: AccountFilter::Any,
        utc_offset: 0,
    };
    let mut at = PageAt::First;
    let mut ids = Vec::new();
    for _ in 0..10 {
        let page = fixture.reader.thread_page(&query, at).unwrap();
        ids.extend(page.rows.iter().map(|row| row.key.thread_id));
        if !page.older {
            ids.sort_unstable();
            return ids;
        }
        at = PageAt::Older(page.rows.last().unwrap().key);
    }
    panic!("bounded synthetic query did not finish");
}

fn assert_unpublished(fixture: &Fixture, expected_unsorted: &[i64]) {
    assert!(!splits::runtime(fixture.reader.conn()).unwrap().ready);
    let counts = splits::view::counts(fixture.reader.conn(), &[1, 2]).unwrap();
    assert!(counts.splits.values().all(Option::is_none));
    assert_eq!(counts.unsorted, Some(expected_unsorted.len() as u64));
    for definition in &fixture.snapshot.definitions {
        assert!(list(fixture, Some(definition.id)).is_empty());
    }
    assert_eq!(list(fixture, None), expected_unsorted);
}

async fn first_scan(fixture: &Fixture, mut progress: ReconcileProgress) -> ReconcileProgress {
    for _ in 0..10 {
        progress = page(fixture, &progress.token).await;
        if progress.processed == 100 {
            break;
        }
    }
    assert_eq!(progress.processed, 100);
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_thread_state"),
        100
    );
    progress
}

fn interleaved_batches() -> [Batch; 2] {
    [
        Batch {
            bodies: vec![(
                "qa-remote-message-0".into(),
                Body {
                    text: "Changed while a scan is unpublished".into(),
                    ..Body::default()
                },
            )],
            at: Some(NOW + 1),
            ..Batch::new(1)
        },
        Batch {
            folders: Some(vec![RemoteFolder {
                remote_id: "inbox".into(),
                name: "Archive".into(),
                kind: FolderKind::Archive,
                parent: None,
            }]),
            at: Some(NOW + 2),
            ..Batch::new(2)
        },
    ]
}

async fn normal_work(fixture: &Fixture) -> i64 {
    let cursor = fixture.scalar("SELECT cursor FROM split_reconcile_state");
    let dirty_before = fixture.revisions(1).0;
    for batch in interleaved_batches() {
        tokio::time::timeout(Duration::from_secs(5), fixture.writer.write(batch))
            .await
            .unwrap()
            .unwrap();
    }
    assert!(fixture.revisions(1).0 > dirty_before);
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_reconcile_dirty WHERE thread_id=1"),
        1
    );
    assert_eq!(
        fixture.scalar("SELECT cursor FROM split_reconcile_state"),
        cursor,
        "normal writer work completes before another reconcile page"
    );
    cursor
}

async fn finish_publication(fixture: &Fixture, resumed: ReconcileProgress, expected: &[i64]) {
    let final_page = ready(fixture, resumed).await;
    assert_unpublished(fixture, expected);
    assert!(
        matches!(fixture.writer.split_at(SplitWrite::FinishReconcile {
        token: final_page.token,
    }, NOW + 3).await.unwrap(), SplitWriteOutcome::Finished(Some(state)) if state.ready)
    );
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_reconcile_dirty"),
        0
    );
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_thread_state"),
        203
    );
    assert_eq!(list(fixture, None), expected);
    let counts = splits::view::counts(fixture.reader.conn(), &[1, 2]).unwrap();
    assert_eq!(counts.unsorted, Some(202));
    assert!(counts.splits.values().all(|count| *count == Some(0)));
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_budget"), 0);
}

#[tokio::test]
async fn split_qa_g2_pages_allow_real_mail_work_and_resume_after_actual_writer_restart() {
    let fixture = Fixture::seeded_with_extra(200);
    let progress = begin(&fixture).await;
    let mut expected = vec![1, 2, 3];
    expected.extend(10..210);
    assert_unpublished(&fixture, &expected);
    let progress = first_scan(&fixture, progress).await;
    let cursor = normal_work(&fixture).await;
    expected.retain(|id| *id != 2);
    assert_unpublished(&fixture, &expected);
    let fixture = fixture.restart().await;
    let resumed = begin(&fixture).await;
    assert_eq!(resumed.token, progress.token);
    assert_eq!(
        fixture.scalar("SELECT cursor FROM split_reconcile_state"),
        cursor
    );
    finish_publication(&fixture, resumed, &expected).await;
    fixture.finish().await;
}

#[tokio::test]
async fn split_qa_g2_stale_finish_cannot_publish_over_rename_or_disable() {
    let mut fixture = Fixture::seeded();
    let old = ready(&fixture, begin(&fixture).await).await;
    fixture.snapshot.definitions[0].name = "Renamed during final publication".into();
    fixture.snapshot.revision = ConfigRevision::from_bytes(b"qa presentation supersedes");
    let renamed = begin(&fixture).await;
    assert_eq!(old.token.generation, renamed.token.generation);
    assert_ne!(old.token.rebuild_id, renamed.token.rebuild_id);
    assert!(
        fixture
            .writer
            .split_at(SplitWrite::FinishReconcile { token: old.token }, NOW + 1)
            .await
            .is_err()
    );
    let renamed = ready(&fixture, renamed).await;
    fixture.snapshot.enabled = false;
    fixture.snapshot.revision = ConfigRevision::from_bytes(b"qa disable supersedes");
    let disabled = begin(&fixture).await;
    assert!(
        fixture
            .writer
            .split_at(
                SplitWrite::FinishReconcile {
                    token: renamed.token
                },
                NOW + 2
            )
            .await
            .is_err()
    );
    finish_disabled(&fixture, disabled).await;
    fixture.finish().await;
}

async fn finish_disabled(fixture: &Fixture, disabled: ReconcileProgress) {
    let disabled = ready(fixture, disabled).await;
    assert!(
        matches!(fixture.writer.split_at(SplitWrite::FinishReconcile {
        token: disabled.token,
    }, NOW + 3).await.unwrap(), SplitWriteOutcome::Finished(Some(state)) if !state.enabled && state.ready)
    );
    assert_eq!(
        splits::runtime(fixture.reader.conn()).unwrap().revision,
        fixture.snapshot.revision
    );
    assert_eq!(list(fixture, None), vec![1, 2, 3]);
    for definition in &fixture.snapshot.definitions {
        assert!(list(fixture, Some(definition.id)).is_empty());
    }
    let counts = splits::view::counts(fixture.reader.conn(), &[1, 2]).unwrap();
    assert_eq!(counts.unsorted, Some(3));
    assert!(counts.splits.values().all(|count| *count == Some(0)));
    assert!(
        splits::due_threads(fixture.reader.conn(), NOW + 100, 100)
            .unwrap()
            .is_empty()
    );
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_budget"), 0);
}
