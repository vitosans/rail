use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::ops::splits::SplitPauseReason;
use crate::splits::jev::JevErrorKind;
use crate::splits::service_test_support::{Fixture, NOW};

#[tokio::test]
async fn split_service_retries_are_finite_with_two_then_eight_second_backoff() {
    let mut fixture = Fixture::new(1, 100);
    fixture.enable().await;
    assert!(fixture.call().await.fail(JevErrorKind::Timeout));
    fixture
        .status_until(|s| s.next_retry_at == Some(NOW + 2))
        .await;
    fixture.clock.set(NOW + 1);
    fixture.service.wake().await.unwrap();
    fixture.no_call().await;
    fixture.clock.set(NOW + 2);
    fixture.service.wake().await.unwrap();
    assert!(fixture.call().await.fail(JevErrorKind::Unavailable));
    fixture
        .status_until(|s| s.next_retry_at == Some(NOW + 10))
        .await;
    fixture.clock.set(NOW + 10);
    fixture.service.wake().await.unwrap();
    assert!(fixture.call().await.fail(JevErrorKind::Timeout));
    fixture
        .status_until(|s| s.error_count == 1 && s.next_retry_at.is_none())
        .await;
    fixture.clock.set(NOW + 86400);
    fixture.service.wake().await.unwrap();
    fixture.no_call().await;
    assert_eq!(fixture.evaluator.started.load(Ordering::SeqCst), 3);
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_outage_allows_one_recovery_call_across_accounts_and_restart() {
    let mut fixture = Fixture::new(12, 0);
    fixture.enable().await;
    let first = fixture.call().await;
    let already_sent = fixture.call().await;
    assert!(first.fail(JevErrorKind::Transport));
    fixture
        .status_until(|status| {
            status.pause_reason == Some(SplitPauseReason::ProviderUnavailable)
                && status.next_retry_at == Some(NOW + 2)
        })
        .await;
    assert!(already_sent.complete());
    fixture.no_call().await;
    assert_eq!(fixture.dispatch_counts(), (2, 2));

    fixture.route().await;
    fixture.restart_service().await;
    fixture.no_call().await;
    fixture.clock.set(NOW + 2);
    let probe = fixture.call().await;
    fixture.no_call().await;
    fixture
        .status_until(|status| {
            status.pause_reason == Some(SplitPauseReason::ProviderUnavailable)
                && status.next_retry_at.is_none()
        })
        .await;
    assert!(probe.fail(JevErrorKind::Unavailable));
    fixture.service.wake().await.unwrap();
    fixture.clock.set(NOW + 9);
    fixture.no_call().await;
    fixture.clock.set(NOW + 10);
    let recovered = fixture.call().await;
    fixture.no_call().await;
    assert!(recovered.complete());
    let resumed = (fixture.call().await, fixture.call().await);
    assert_eq!(fixture.dispatch_counts(), (6, 6));
    assert_eq!(fixture.evaluator.maximum.load(Ordering::SeqCst), 2);
    assert_eq!(
        fixture.scalar("SELECT count(*) FROM split_provider_recovery"),
        0
    );
    drop(resumed);
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_outage_probe_preserves_an_overlapping_server_deadline() {
    let mut fixture = Fixture::new(8, 0);
    fixture.enable().await;
    let first = fixture.call().await;
    let older = fixture.call().await;
    assert!(first.fail(JevErrorKind::Transport));
    fixture
        .status_until(|s| s.next_retry_at == Some(NOW + 2))
        .await;
    fixture.clock.set(NOW + 2);
    let probe = fixture.call().await;
    assert!(older.fail_after(JevErrorKind::Unavailable, Duration::from_secs(90)));
    fixture
        .status_until(|s| s.next_retry_at == Some(NOW + 92))
        .await;
    assert!(probe.complete());
    fixture.no_call().await;
    fixture.clock.set(NOW + 91);
    fixture.no_call().await;
    fixture.clock.set(NOW + 92);
    let next = fixture.call().await;
    fixture.no_call().await;
    assert_eq!(fixture.dispatch_counts(), (4, 4));
    assert!(next.complete());
    let resumed = (fixture.call().await, fixture.call().await);
    drop(resumed);
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_outage_caps_backoff_and_recovers_an_interrupted_probe() {
    let mut fixture = Fixture::new(24, 0);
    fixture.enable().await;
    let first = fixture.call().await;
    let sibling = fixture.call().await;
    assert!(first.fail(JevErrorKind::Timeout));
    assert!(sibling.fail(JevErrorKind::Timeout));
    let mut now = NOW;
    for delay in [2, 8, 32, 128, 300, 300] {
        let deadline = now + delay;
        fixture
            .status_until(|s| s.next_retry_at == Some(deadline))
            .await;
        fixture.clock.set(deadline - 1);
        fixture.no_call().await;
        fixture.clock.set(deadline);
        let probe = fixture.call().await;
        fixture.no_call().await;
        assert!(probe.fail(JevErrorKind::Unavailable));
        now = deadline;
    }
    fixture
        .status_until(|s| s.next_retry_at == Some(now + 300))
        .await;
    fixture.clock.set(now + 300);
    let interrupted = fixture.call().await;
    fixture.restart_service().await;
    assert!(!interrupted.complete());
    fixture.clock.set(now + 344);
    fixture.no_call().await;
    fixture.clock.set(now + 345);
    let replacement = fixture.call().await;
    fixture.no_call().await;
    assert_eq!(fixture.dispatch_counts(), (10, 10));
    assert_eq!(
        fixture.scalar("SELECT count(*) FROM split_provider_recovery"),
        1
    );
    assert!(replacement.complete());
    let resumed = (fixture.call().await, fixture.call().await);
    assert_eq!(
        fixture.scalar("SELECT count(*) FROM split_provider_recovery"),
        0
    );
    drop(resumed);
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_provider_retry_after_holds_other_threads_across_restart() {
    let mut fixture = Fixture::new(4, 0);
    fixture.enable().await;
    let first = fixture.call().await;
    let second = fixture.call().await;
    assert!(first.rate_limited(Duration::from_secs(9)));
    fixture
        .status_until(|s| {
            s.pause_reason == Some(SplitPauseReason::RateLimited)
                && s.next_retry_at == Some(NOW + 9)
        })
        .await;
    assert!(second.rate_limited(Duration::from_secs(4)));
    fixture
        .until(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM split_jobs WHERE state='retry'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
                == 2
        })
        .await;
    fixture.restart_service().await;
    fixture.clock.set(NOW + 8);
    fixture.no_call().await;
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        2
    );
    fixture.clock.set(NOW + 9);
    fixture.service.wake().await.unwrap();
    let resumed = fixture.call().await;
    assert!(resumed.complete());
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_retry_after_is_capped_and_never_shortens_backoff() {
    let mut fixture = Fixture::new(1, 100);
    fixture.enable().await;
    assert!(
        fixture
            .call()
            .await
            .rate_limited(Duration::from_secs(2 * 86400))
    );
    fixture
        .status_until(|status| status.next_retry_at == Some(NOW + 86400))
        .await;
    fixture.clock.set(NOW + 86399);
    fixture.no_call().await;
    fixture.clock.set(NOW + 86400);
    fixture.service.wake().await.unwrap();
    assert!(fixture.call().await.rate_limited(Duration::from_secs(1)));
    fixture
        .status_until(|status| status.next_retry_at == Some(NOW + 86408))
        .await;
    fixture.clock.set(NOW + 86407);
    fixture.no_call().await;
    fixture.clock.set(NOW + 86408);
    fixture.service.wake().await.unwrap();
    let last = fixture.call().await;
    assert_eq!(fixture.dispatch_counts(), (3, 3));
    drop(last);
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_auth_latch_survives_same_config_restart_with_two_pending_threads() {
    let mut fixture = Fixture::new(3, 100);
    fixture.enable().await;
    let rejected = fixture.call().await;
    let other = fixture.call().await;
    assert!(rejected.fail(JevErrorKind::AuthFailed));
    fixture
        .status_until(|s| s.pause_reason == Some(SplitPauseReason::AuthFailed))
        .await;
    assert!(!other.complete());
    fixture.restart_service().await;
    fixture.clock.set(NOW + 100);
    fixture.service.wake().await.unwrap();
    fixture.no_call().await;
    assert_eq!(fixture.evaluator.started.load(Ordering::SeqCst), 2);
    assert_eq!(
        fixture.service.subscribe_status().borrow().pause_reason,
        Some(SplitPauseReason::AuthFailed)
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn split_service_status_is_unchanged_across_ticks_while_both_slots_hold_due_work() {
    let mut fixture = Fixture::new(6, 100);
    fixture.enable().await;
    let held = (fixture.call().await, fixture.call().await);
    fixture.service.wake().await.unwrap();
    let before = fixture.service.subscribe_status().borrow().clone();
    fixture.clock.set(NOW + 1);
    fixture.service.wake().await.unwrap();
    let after = fixture.service.subscribe_status().borrow().clone();
    assert_eq!(
        before.next_retry_at, None,
        "due work waiting for a slot has no retry time"
    );
    assert_eq!(after, before);
    assert!(before.pause_reason.is_none());
    assert_eq!(fixture.evaluator.started.load(Ordering::SeqCst), 2);
    drop(held);
    fixture.shutdown().await;
}
