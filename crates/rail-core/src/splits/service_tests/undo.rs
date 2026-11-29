use std::time::Duration;

use crate::ops::splits::{
    SplitTeachBulkApplyRequest, SplitTeachBulkItem, SplitTeachBulkReadRequest,
};
use crate::splits::RuleDecision;
use crate::splits::service_test_support::{Fixture, NOW};
use crate::store::splits::{self as repo, SplitWrite};

async fn save(fixture: &Fixture, now: i64) {
    let (request, admission) = fixture.read(|conn| {
        let read = repo::teach_bulk_read(
            conn,
            &SplitTeachBulkReadRequest {
                threads: [1, 2]
                    .into_iter()
                    .map(|id| repo::thread_ref(conn, id).unwrap().unwrap())
                    .collect(),
                split_id: fixture.snapshot.definitions[0].id,
                expected_revision: fixture.snapshot.revision.clone(),
            },
        )
        .unwrap();
        let request = SplitTeachBulkApplyRequest {
            split_id: read.split_id,
            decision: RuleDecision::Include,
            expected_revision: read.revision,
            expected_epoch: read.epoch,
            expected_rules_revision: read.rules_revision,
            items: read
                .rows
                .into_iter()
                .map(|r| SplitTeachBulkItem {
                    thread: r.thread,
                    review_token: r.review_token,
                    proposal: None,
                })
                .collect(),
        };
        let proof = repo::prepare_bulk_feedback(conn, &request).unwrap();
        (request, proof)
    });
    let mut commits = fixture.writer.subscribe_changes();
    fixture
        .writer
        .split_at(
            SplitWrite::TeachBulkApply {
                request,
                admission: Box::new(admission),
            },
            now,
        )
        .await
        .unwrap();
    commits.changed().await.unwrap();
    // Deliver the same writer notification that the daemon observer forwards.
    fixture.service.wake().await.unwrap();
}

async fn wait_for_erasure(fixture: &Fixture) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.scalar("SELECT count(*) FROM split_bulk_teach_undo") != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the service timer must erase the slot without a new client or provider notification");
}

#[tokio::test]
async fn split_service_expires_group_undo_on_its_clock_while_routing_is_paused_and_after_restart() {
    let mut fixture = Fixture::new(2, 100);
    fixture
        .service
        .reconcile(fixture.snapshot.clone(), None)
        .await
        .unwrap();
    save(&fixture, NOW).await;
    fixture.clock.set(NOW + 10);
    save(&fixture, NOW + 10).await;
    fixture.service.close_gate().await.unwrap();
    fixture.clock.set(NOW + 600);
    assert_eq!(
        fixture.scalar("SELECT expires_at FROM split_bulk_teach_undo"),
        NOW + 610
    );
    fixture.clock.set(NOW + 610);
    wait_for_erasure(&fixture).await;
    save(&fixture, NOW + 610).await;
    fixture.reopen_with_clock(Some(NOW + 1211)).await;
    wait_for_erasure(&fixture).await;
    assert_eq!(fixture.dispatch_counts(), (0, 0));
    fixture.shutdown().await;
}
