//! Independent scheduler ordering through its public actor and the actual file-backed writer.

use std::sync::atomic::Ordering;

use rail_core::ops::splits::SplitPauseReason;
use rail_core::splits::jev::JevErrorKind;
use rail_core::splits::service::spawn_service;

use super::g2_controlled::{Call, Clock, Evaluator, assert_empty, key};
use super::g2_fixture::{Fixture, NOW};

fn first_attempts(
    fixture: &Fixture,
    evaluator: &Evaluator,
    calls: &mut tokio::sync::mpsc::UnboundedReceiver<Call>,
) -> (Call, Call) {
    let failed = calls
        .try_recv()
        .expect("reconcile ACK must include the first evaluator poll");
    let cancelled = calls
        .try_recv()
        .expect("both allowed slots should start in this fixture");
    assert_eq!(failed.request.model, fixture.snapshot.model);
    assert_eq!(evaluator.maximum.load(Ordering::SeqCst), 2);
    assert_empty(calls);
    (failed, cancelled)
}

#[tokio::test]
async fn split_qa_g2_auth_ready_failure_survives_immediately_queued_unchanged_reload() {
    for (kind, pause) in [
        (JevErrorKind::AuthFailed, SplitPauseReason::AuthFailed),
        (
            JevErrorKind::ModelMismatch,
            SplitPauseReason::UnsupportedModel,
        ),
    ] {
        let fixture = Fixture::seeded();
        let clock = Clock::new(NOW);
        let (evaluator, mut calls) = Evaluator::new();
        let (service, task) = spawn_service(
            fixture.db.clone(),
            fixture.writer.clone(),
            evaluator.clone(),
            clock.clone(),
        );
        service
            .reconcile(fixture.snapshot.clone(), Some(key()))
            .await
            .unwrap();
        let (failed, cancelled) = first_attempts(&fixture, &evaluator, &mut calls);
        assert!(failed.fail(kind));
        // Deliberately no await between the ready failure and queued same-context reload.
        service
            .reconcile(fixture.snapshot.clone(), Some(key()))
            .await
            .unwrap();
        assert_eq!(
            service.subscribe_status().borrow().pause_reason,
            Some(pause),
            "same-context reload must not discard an already ready current failure"
        );
        assert!(!cancelled.fail(JevErrorKind::Timeout));
        clock.set(NOW + 46);
        service.wake().await.unwrap();
        assert_empty(&mut calls);
        assert_eq!(evaluator.started.load(Ordering::SeqCst), 2);
        assert_eq!(evaluator.active.load(Ordering::SeqCst), 0);
        assert_eq!(
            fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
            2
        );
        task.shutdown().await.unwrap();
        drop(service);
        fixture.finish().await;
    }
}
