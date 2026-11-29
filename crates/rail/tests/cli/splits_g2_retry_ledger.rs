//! Temporary eligibility changes must not purchase a fourth automatic attempt.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rail_core::provider::Body;
use rail_core::splits::jev::JevErrorKind;
use rail_core::splits::service::{SplitService, SplitServiceTask, spawn_service};
use rail_core::store::outbox::{OutboxOutcome, OutboxWrite};
use rail_core::store::snoozes::SnoozeNew;
use rail_core::sync::Batch;
use tokio::sync::mpsc;

use super::g2_controlled::{Call, Clock, Evaluator, assert_empty, key};
use super::g2_fixture::{Fixture, NOW};

struct Scenario {
    fixture: Fixture,
    clock: Arc<Clock>,
    evaluator: Arc<Evaluator>,
    calls: mpsc::UnboundedReceiver<Call>,
    service: SplitService,
    task: SplitServiceTask,
    now: i64,
}

impl Scenario {
    async fn new() -> Self {
        let fixture = Fixture::with_g1_projection().await;
        for id in [2, 3] {
            for definition in &fixture.snapshot.definitions {
                let mut request = fixture.route_request(id);
                request.destination_split_id = Some(definition.id);
                fixture.route(request, NOW).await;
            }
        }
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
            now: NOW,
        }
    }

    async fn exhaust(&mut self) {
        for attempt in 1..=3 {
            let call = self.calls.try_recv().expect("one actual evaluator attempt");
            assert_empty(&mut self.calls);
            assert!(call.fail(JevErrorKind::Transport));
            self.service.wake().await.unwrap();
            assert_eq!(self.evaluator.started.load(Ordering::SeqCst), attempt);
            assert_eq!(
                self.fixture
                    .scalar("SELECT SUM(requests_started) FROM split_budget"),
                attempt as i64
            );
            if attempt < 3 {
                let next = self
                    .service
                    .subscribe_status()
                    .borrow()
                    .next_retry_at
                    .unwrap();
                assert!(next > self.now);
                self.now = next;
                self.clock.set(next);
                self.service.wake().await.unwrap();
            }
        }
        self.quiet_exhausted();
    }

    fn quiet_exhausted(&mut self) {
        assert_empty(&mut self.calls);
        assert_eq!(self.evaluator.started.load(Ordering::SeqCst), 3);
        assert_eq!(self.evaluator.active.load(Ordering::SeqCst), 0);
        assert_eq!(
            self.fixture
                .scalar("SELECT attempts FROM split_jobs WHERE thread_id=1"),
            3
        );
        assert_eq!(
            self.fixture
                .scalar("SELECT SUM(requests_started) FROM split_budget"),
            3
        );
    }

    async fn snooze(&self, until: i64) {
        let OutboxOutcome::Snoozed { rows, snoozed } = self
            .fixture
            .writer
            .outbox_at(
                OutboxWrite::Snooze(SnoozeNew {
                    account_id: 1,
                    threads: vec![1],
                    until,
                    not_before: self.now,
                    client_token: "qa-exhausted-snooze".into(),
                }),
                self.now,
            )
            .await
            .unwrap()
        else {
            panic!("snooze outcome");
        };
        assert_eq!(snoozed, 1);
        assert_eq!(rows.len(), 1);
        let OutboxOutcome::Claimed(Some(row)) = self
            .fixture
            .writer
            .outbox_at(OutboxWrite::Claim { account_id: 1 }, self.now)
            .await
            .unwrap()
        else {
            panic!("archive claim");
        };
        assert_eq!(row.id, rows[0]);
        // Actual completion boundary; the fixture makes no provider-success claim.
        self.fixture
            .writer
            .outbox_at(
                OutboxWrite::Complete {
                    id: row.id,
                    draft_consumed: false,
                },
                self.now,
            )
            .await
            .unwrap();
    }

    async fn metadata_round_trip(&mut self) {
        let hash = self.fixture.input_hash(1);
        let until = self.now + 60;
        self.snooze(until).await;
        self.service.wake().await.unwrap();
        self.quiet_exhausted();
        self.now = until;
        self.clock.set(until);
        assert!(matches!(self.fixture.writer.outbox_at(
            OutboxWrite::Wake { account_id: 1 }, until,
        ).await.unwrap(), OutboxOutcome::Woke { threads } if threads == vec![1]));
        self.service.wake().await.unwrap();
        self.quiet_exhausted();
        assert_eq!(self.fixture.input_hash(1), hash);
    }

    async fn changed_input_gets_new_batch(&mut self) {
        let hash = self.fixture.input_hash(1);
        self.fixture
            .writer
            .write(Batch {
                bodies: vec![(
                    "qa-remote-message-0".into(),
                    Body {
                        text: "Changed semantic evidence after exhausted snooze".into(),
                        ..Body::default()
                    },
                )],
                at: Some(self.now),
                ..Batch::new(1)
            })
            .await
            .unwrap();
        self.service.wake().await.unwrap();
        let _new = self
            .calls
            .try_recv()
            .expect("changed input gets a fresh bounded batch");
        assert_empty(&mut self.calls);
        assert_eq!(self.evaluator.started.load(Ordering::SeqCst), 4);
        assert_eq!(self.evaluator.maximum.load(Ordering::SeqCst), 1);
        assert_eq!(
            self.fixture
                .scalar("SELECT attempts FROM split_jobs WHERE thread_id=1"),
            1
        );
        assert_eq!(
            self.fixture
                .scalar("SELECT SUM(requests_started) FROM split_budget"),
            4
        );
        assert_ne!(self.fixture.input_hash(1), hash);
    }

    async fn finish(self) {
        self.task.shutdown().await.unwrap();
        drop(self.service);
        self.fixture.finish().await;
    }
}

#[tokio::test]
async fn split_qa_g2_snooze_wake_preserves_exhausted_batch_until_actual_body_change() {
    let mut scenario = bounded("fixture setup", Scenario::new()).await;
    bounded("three evaluator attempts", scenario.exhaust()).await;
    bounded("snooze and wake", scenario.metadata_round_trip()).await;
    bounded(
        "new batch after a body change",
        scenario.changed_input_gets_new_batch(),
    )
    .await;
    bounded("actor shutdown", scenario.finish()).await;
}

/// Bound each phase so earlier database work cannot consume the next actor's deadline.
async fn bounded<F: std::future::Future>(phase: &str, work: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .unwrap_or_else(|_| panic!("retry ledger timed out during {phase}"))
}
