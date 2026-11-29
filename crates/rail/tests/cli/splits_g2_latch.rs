//! Independent actor plus actual writer teardown. Credential verification is a separate daemon gate.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rail_core::ops::splits::SplitPauseReason;
use rail_core::splits::ConfigRevision;
use rail_core::splits::jev::JevErrorKind;
use rail_core::splits::service::{SplitService, SplitServiceTask, spawn_service};
use rail_core::store::splits::{self, DispatchPause, RepairContext, SplitWrite, SplitWriteOutcome};
use tokio::sync::mpsc;

use super::g2_controlled::{Call, Clock, Evaluator, assert_empty, key};
use super::g2_fixture::{Fixture, NOW};

#[derive(Clone, Copy, Debug)]
enum Boundary {
    Close,
    Shutdown,
}

fn no_new_starts(
    fixture: &Fixture,
    evaluator: &Evaluator,
    calls: &mut mpsc::UnboundedReceiver<Call>,
) {
    assert_empty(calls);
    assert_eq!(evaluator.started.load(Ordering::SeqCst), 2);
    assert_eq!(evaluator.active.load(Ordering::SeqCst), 0);
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        2
    );
}

fn assert_paused_projection(fixture: &Fixture, pause: DispatchPause, now: i64) {
    let status = splits::dispatch_status(fixture.reader.conn(), now).unwrap();
    assert_eq!(status.pause, Some(pause));
    assert!(
        status.runtime.ready,
        "dispatch pause is not projection incompleteness"
    );
    assert_eq!(status.inflight, 0);
    assert_eq!(status.next_wake_at, None);
    let counts = splits::view::counts(fixture.reader.conn(), &[1, 2]).unwrap();
    assert_eq!(counts.unsorted, Some(2));
    assert!(counts.splits.values().all(|count| *count == Some(1)));
    assert_eq!(fixture.membership(3, 0), ("included".into(), true));
}

struct Scenario {
    fixture: Fixture,
    clock: Arc<Clock>,
    evaluator: Arc<Evaluator>,
    calls: mpsc::UnboundedReceiver<Call>,
    service: SplitService,
    task: SplitServiceTask,
    expected: SplitPauseReason,
    pause: DispatchPause,
}

impl Scenario {
    async fn new(expected: SplitPauseReason, pause: DispatchPause) -> Self {
        let fixture = Fixture::with_g1_projection().await;
        // Leave two pending conversations; manual authority on the third remains useful.
        fixture.route(fixture.route_request(3), NOW).await;
        let mut other = fixture.route_request(3);
        other.destination_split_id = Some(fixture.snapshot.definitions[1].id);
        fixture.route(other, NOW).await;
        let clock = Clock::new(NOW);
        let (evaluator, calls) = Evaluator::new();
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
        Self {
            fixture,
            clock,
            evaluator,
            calls,
            service,
            task,
            expected,
            pause,
        }
    }

    async fn restart(self) -> Self {
        // Shutdown is the first await: a ready result is not yielded before its command.
        self.task.shutdown().await.unwrap();
        drop(self.service);
        let fixture = self.fixture.restart().await;
        let (service, task) = spawn_service(
            fixture.db.clone(),
            fixture.writer.clone(),
            self.evaluator.clone(),
            self.clock.clone(),
        );
        Self {
            fixture,
            service,
            task,
            ..self
        }
    }

    async fn fail_at_boundary(
        mut self,
        kind: JevErrorKind,
        boundary: Boundary,
    ) -> (Self, Call, RepairContext) {
        let stale_repair = splits::repair_context(self.fixture.reader.conn()).unwrap();
        let failed = self
            .calls
            .try_recv()
            .expect("first pending evaluator at reconcile ACK");
        let cancelled = self
            .calls
            .try_recv()
            .expect("second pending evaluator at reconcile ACK");
        assert_empty(&mut self.calls);
        assert!(failed.fail(kind));
        // No scheduler yield between the ready failure and Close/Shutdown's request.
        match boundary {
            Boundary::Close => self.service.close_gate().await.unwrap(),
            Boundary::Shutdown => self = self.restart().await,
        }
        (self, cancelled, stale_repair)
    }

    fn assert_no_starts(&mut self) {
        no_new_starts(&self.fixture, &self.evaluator, &mut self.calls);
    }

    async fn reconcile_paused(&mut self, now: i64) {
        self.service
            .reconcile(self.fixture.snapshot.clone(), Some(key()))
            .await
            .unwrap();
        assert_eq!(
            self.service.subscribe_status().borrow().pause_reason,
            Some(self.expected)
        );
        assert_paused_projection(&self.fixture, self.pause, now);
        self.assert_no_starts();
    }

    async fn toggle(&mut self) {
        self.fixture.snapshot.enabled = false;
        self.fixture.snapshot.revision = ConfigRevision::from_bytes(b"qa latched disable");
        self.service
            .reconcile(self.fixture.snapshot.clone(), Some(key()))
            .await
            .unwrap();
        self.assert_no_starts();
        assert_eq!(
            splits::dispatch_status(self.fixture.reader.conn(), NOW + 46)
                .unwrap()
                .pause,
            Some(self.pause)
        );
        self.fixture.snapshot.enabled = true;
        self.fixture.snapshot.revision = ConfigRevision::from_bytes(b"qa latched reenable");
        self.reconcile_paused(NOW + 46).await;
    }

    async fn repair(&self, context: RepairContext) -> bool {
        let SplitWriteOutcome::Applied(applied) = self
            .fixture
            .writer
            .split_at(SplitWrite::RepairVerified { context }, NOW + 300)
            .await
            .unwrap()
        else {
            panic!("repair outcome")
        };
        applied
    }

    async fn reject_stale_repair(&mut self, stale: RepairContext) {
        assert!(!self.repair(stale).await);
        self.service.wake().await.unwrap();
        self.assert_no_starts();
    }

    async fn repair_once(&mut self, cancelled: Call, kind: JevErrorKind) -> [Call; 2] {
        // Repository repair CAS only; actual auth verification has separate daemon IPC cases.
        let repair = splits::repair_context(self.fixture.reader.conn()).unwrap();
        assert!(self.repair(repair.clone()).await);
        assert!(!self.repair(repair).await);
        self.service.resume().await.unwrap();
        let first = self
            .calls
            .try_recv()
            .expect("repair resumes first pending conversation");
        let second = self
            .calls
            .try_recv()
            .expect("repair resumes second pending conversation");
        assert_empty(&mut self.calls);
        assert_eq!(self.evaluator.started.load(Ordering::SeqCst), 4);
        assert_eq!(self.evaluator.maximum.load(Ordering::SeqCst), 2);
        assert_eq!(
            self.fixture
                .scalar("SELECT SUM(requests_started) FROM split_budget"),
            4
        );
        assert!(
            !cancelled.fail(kind),
            "retired attempt must be cancelled before repair"
        );
        self.service.wake().await.unwrap();
        assert_eq!(
            splits::dispatch_status(self.fixture.reader.conn(), NOW + 300)
                .unwrap()
                .pause,
            None
        );
        assert_eq!(self.service.subscribe_status().borrow().pause_reason, None);
        assert_eq!(self.evaluator.started.load(Ordering::SeqCst), 4);
        [first, second]
    }

    async fn finish(self, resumed: [Call; 2]) {
        self.task.shutdown().await.unwrap();
        drop(self.service);
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 0);
        for call in resumed {
            assert!(!call.fail(JevErrorKind::AuthFailed));
        }
        self.fixture.finish().await;
    }
}

async fn exercise(
    kind: JevErrorKind,
    expected: SplitPauseReason,
    pause: DispatchPause,
    boundary: Boundary,
) {
    let scenario = Scenario::new(expected, pause).await;
    let (mut scenario, cancelled, stale_repair) = scenario.fail_at_boundary(kind, boundary).await;
    scenario.reconcile_paused(NOW).await;
    scenario.clock.set(NOW + 46);
    scenario.service.wake().await.unwrap();
    scenario.assert_no_starts();
    scenario.toggle().await;
    let mut scenario = scenario.restart().await;
    scenario.clock.set(NOW + 300);
    scenario.reconcile_paused(NOW + 300).await;
    scenario.service.wake().await.unwrap();
    scenario.assert_no_starts();
    scenario.reject_stale_repair(stale_repair).await;
    let resumed = scenario.repair_once(cancelled, kind).await;
    scenario.finish(resumed).await;
}

#[tokio::test]
async fn split_qa_g2_auth_latch_survives_close_toggle_and_actual_writer_restart() {
    for boundary in [Boundary::Close, Boundary::Shutdown] {
        for (kind, expected, pause) in [
            (
                JevErrorKind::AuthFailed,
                SplitPauseReason::AuthFailed,
                DispatchPause::AuthFailed,
            ),
            (
                JevErrorKind::ModelMismatch,
                SplitPauseReason::UnsupportedModel,
                DispatchPause::ModelMismatch,
            ),
        ] {
            tokio::time::timeout(
                Duration::from_secs(15),
                exercise(kind, expected, pause, boundary),
            )
            .await
            .expect("bounded latch/restart scenario");
        }
    }
}
