//! Real message relocation and whole-thread retirement through the existing writer channel.

use rail_core::provider::Envelope;
use rail_core::splits::{ConfigRevision, ThreadRef};
use rail_core::store::splits::{self, ReconcileProgress, SplitWrite, SplitWriteOutcome};
use rail_core::sync::{Batch, Prune, Sweep};

use super::g2_fixture::{Fixture, NOW};

async fn classify(fixture: &Fixture, id: i64) {
    let claim = fixture.claim(id, NOW).await;
    assert!(fixture.complete(claim, NOW + 1).await);
    assert_eq!(fixture.membership(id, 0).0, "included");
}

fn moved_message() -> Batch {
    Batch {
        upserts: vec![Envelope {
            remote_id: "qa-remote-message-0".into(),
            thread_id: "qa-other-thread".into(),
            subject: "Moved synthetic envelope".into(),
            folders: vec!["inbox".into()],
            date: NOW,
            internal_date: NOW * 1000,
            ..Envelope::default()
        }],
        at: Some(NOW + 2),
        ..Batch::new(1)
    }
}

#[tokio::test]
async fn split_qa_g2_message_move_dirties_both_identities_without_cross_account_leak() {
    let fixture = Fixture::with_g1_projection().await;
    classify(&fixture, 2).await;
    classify(&fixture, 3).await;
    let other_account = fixture.revisions(2);
    let target = fixture.revisions(3);
    let old = fixture.claim(1, NOW).await;
    fixture.writer.write(moved_message()).await.unwrap();
    assert!(
        splits::thread_ref(fixture.reader.conn(), 1)
            .unwrap()
            .is_none()
    );
    assert!(!fixture.complete(old, NOW + 3).await);
    let after = fixture.revisions(3);
    assert!(after.0 > target.0 && after.0 > after.1);
    assert_ne!(fixture.membership(3, 0).0, "included");
    assert!(!fixture.membership(3, 0).1);
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM messages WHERE thread_id=3"),
        2
    );
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_predictions WHERE thread_id=3"),
        2
    );
    assert_eq!(fixture.revisions(2), other_account);
    assert_eq!(fixture.membership(2, 0), ("included".into(), true));
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        3
    );
    fixture.finish().await;
}

fn retirement(sweep: bool) -> Batch {
    if sweep {
        Batch {
            sweep: Some(Sweep {
                started_at: NOW + 3,
                window_start_ms: None,
            }),
            at: Some(NOW + 4),
            ..Batch::new(1)
        }
    } else {
        Batch {
            prune: Some(Prune {
                window_start_ms: Some((NOW + 3) * 1000),
                search_before: NOW + 3,
            }),
            at: Some(NOW + 4),
            ..Batch::new(1)
        }
    }
}

fn assert_surviving_account(fixture: &Fixture, revision: (i64, i64)) {
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM threads WHERE account_id=1"),
        0
    );
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_thread_state"), 1);
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_rules WHERE account_id=1"),
        0
    );
    assert_eq!(
        fixture.scalar("SELECT COUNT(*) FROM split_rules WHERE account_id=2"),
        1
    );
    assert_eq!(fixture.revisions(2), revision);
    assert_eq!(fixture.membership(2, 0), ("included".into(), true));
    let counts = splits::view::counts(fixture.reader.conn(), &[1, 2]).unwrap();
    assert_eq!(counts.unsorted, Some(0));
    assert!(counts.splits.values().all(|count| *count == Some(1)));
    let removed = splits::view::counts(fixture.reader.conn(), &[1]).unwrap();
    assert_eq!(removed.unsorted, Some(0));
    assert!(removed.splits.values().all(|count| *count == Some(0)));
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        3
    );
}

#[tokio::test]
async fn split_qa_g2_sweep_and_prune_retire_authority_without_touching_other_account() {
    for sweep in [true, false] {
        let fixture = Fixture::with_g1_projection().await;
        classify(&fixture, 1).await;
        classify(&fixture, 2).await;
        fixture.route(fixture.route_request(1), NOW + 1).await;
        fixture.route(fixture.route_request(2), NOW + 1).await;
        let revision = fixture.revisions(2);
        let old = fixture.claim(3, NOW).await;
        let mut old_route = fixture.route_request(1);
        let outcome = fixture.writer.write(retirement(sweep)).await.unwrap();
        assert_eq!(if sweep { outcome.swept } else { outcome.pruned }, 2);
        assert_surviving_account(&fixture, revision);
        assert!(!fixture.complete(old, NOW + 5).await);
        old_route.expected_rules_revision = splits::runtime(fixture.reader.conn())
            .unwrap()
            .rules_revision;
        assert!(
            fixture
                .writer
                .split_at(SplitWrite::Route { request: old_route }, NOW + 5)
                .await
                .is_err()
        );
        fixture.finish().await;
    }
}

async fn grant_current_accounts(fixture: &Fixture) {
    fixture
        .writer
        .split_at(
            super::g1_fixture::consent_write(&fixture.snapshot, NOW + 2),
            NOW + 2,
        )
        .await
        .unwrap();
}

async fn begin_rebuild(fixture: &Fixture) -> ReconcileProgress {
    let outcome = fixture
        .writer
        .split_at(
            SplitWrite::BeginReconcile {
                snapshot: Box::new(fixture.snapshot.clone()),
            },
            NOW + 2,
        )
        .await
        .unwrap();
    let SplitWriteOutcome::Reconcile(progress) = outcome else {
        panic!("expected a bounded rebuild token");
    };
    progress
}

async fn finish_rebuild(fixture: &Fixture, mut progress: ReconcileProgress) {
    for _ in 0..16 {
        if progress.ready_to_finish {
            let result = fixture
                .writer
                .split_at(
                    SplitWrite::FinishReconcile {
                        token: progress.token,
                    },
                    NOW + 3,
                )
                .await
                .unwrap();
            assert!(matches!(result, SplitWriteOutcome::Finished(Some(state)) if state.ready));
            return;
        }
        let result = fixture
            .writer
            .split_at(
                SplitWrite::ReconcilePage {
                    token: progress.token,
                },
                NOW + 3,
            )
            .await
            .unwrap();
        let SplitWriteOutcome::Reconcile(next) = result else {
            panic!("expected a bounded rebuild page");
        };
        assert!(next.processed <= 100);
        progress = next;
    }
    panic!("small synthetic retirement must finish within the page bound");
}

fn assert_no_account_resurrection(fixture: &Fixture, other_revision: (i64, i64)) {
    for (sql, expected) in [
        ("SELECT COUNT(*) FROM messages WHERE account_id=1", 2),
        ("SELECT COUNT(*) FROM split_rules WHERE account_id=1", 0),
        ("SELECT COUNT(*) FROM split_rules WHERE account_id=2", 1),
        (
            "SELECT COUNT(*) FROM split_predictions p JOIN threads t ON t.id=p.thread_id WHERE t.account_id=1",
            0,
        ),
        (
            "SELECT COUNT(*) FROM split_predictions p JOIN threads t ON t.id=p.thread_id WHERE t.account_id=2",
            2,
        ),
        (
            "SELECT COUNT(*) FROM split_jobs WHERE lease_id IS NOT NULL",
            0,
        ),
        ("SELECT SUM(requests_started) FROM split_budget", 3),
    ] {
        assert_eq!(fixture.scalar(sql), expected, "{sql}");
    }
    assert_eq!(fixture.revisions(2), other_revision);
    assert_eq!(fixture.membership(2, 0), ("included".into(), true));
    let counts = splits::view::counts(fixture.reader.conn(), &[1, 2]).unwrap();
    assert_eq!(counts.unsorted, Some(2));
    assert!(counts.splits.values().all(|count| *count == Some(1)));
    let readded = splits::view::counts(fixture.reader.conn(), &[1]).unwrap();
    assert_eq!(readded.unsorted, Some(2));
    assert!(readded.splits.values().all(|count| *count == Some(0)));
}

async fn assert_retired_thread(fixture: &Fixture, old: ThreadRef) {
    let current = splits::thread_ref(fixture.reader.conn(), 1)
        .unwrap()
        .unwrap();
    assert_ne!(current.incarnation, old.incarnation);
    let mut request = fixture.route_request(1);
    request.threads = vec![old];
    assert!(
        fixture
            .writer
            .split_at(SplitWrite::Route { request }, NOW + 4)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn split_qa_g2_writer_remove_readd_supersession_cannot_resurrect_old_authority() {
    let mut fixture = Fixture::with_g1_projection().await;
    classify(&fixture, 1).await;
    classify(&fixture, 2).await;
    fixture.route(fixture.route_request(1), NOW + 1).await;
    fixture.route(fixture.route_request(2), NOW + 1).await;
    let old_thread = splits::thread_ref(fixture.reader.conn(), 1)
        .unwrap()
        .unwrap();
    let other_revision = fixture.revisions(2);
    let old = fixture.claim(3, NOW + 1).await;
    let original = fixture.snapshot.clone();
    fixture
        .snapshot
        .active_accounts
        .retain(|account| account.account_id != 1);
    fixture.snapshot.consented_accounts.retain(|id| *id != 1);
    fixture.snapshot.revision = ConfigRevision::from_bytes(b"qa account removed before cleanup");
    grant_current_accounts(&fixture).await;
    let removed = begin_rebuild(&fixture).await;
    fixture.snapshot = original;
    fixture.snapshot.revision = ConfigRevision::from_bytes(b"qa account readded before cleanup");
    grant_current_accounts(&fixture).await;
    let readded = begin_rebuild(&fixture).await;
    assert_ne!(removed.token.rebuild_id, readded.token.rebuild_id);
    assert!(
        fixture
            .writer
            .split_at(
                SplitWrite::FinishReconcile {
                    token: removed.token
                },
                NOW + 3
            )
            .await
            .is_err()
    );
    finish_rebuild(&fixture, readded).await;
    assert!(!fixture.complete(old, NOW + 4).await);
    assert_retired_thread(&fixture, old_thread).await;
    assert_no_account_resurrection(&fixture, other_revision);
    fixture.finish().await;
}
