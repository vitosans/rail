//! Independent admission-day accounting through the real writer, without an HTTP client.

use rail_core::splits::{ClaimedEvaluation, ConfigRevision};
use rail_core::store::splits::{RequestReservation, SplitWrite};

use super::g2_fixture::Fixture;

// 2023-11-15 00:00:00 UTC, deliberately distinct from the day during preparation.
const MIDNIGHT: i64 = 1_700_006_400;

async fn one_request_limit() -> Fixture {
    let mut fixture = Fixture::seeded();
    fixture.snapshot.daily_request_limit = 1;
    fixture.snapshot.revision = ConfigRevision::from_bytes(b"independent budget one");
    fixture
        .writer
        .split_at(
            SplitWrite::Reconcile {
                snapshot: Box::new(fixture.snapshot.clone()),
            },
            MIDNIGHT - 1,
        )
        .await
        .unwrap();
    fixture
}

async fn assert_admission_day(fixture: &Fixture, caller_day: &str) {
    let first = fixture.claim_unreserved(1, MIDNIGHT - 1).await;
    let RequestReservation::Reserved(reserved) =
        fixture.reserve(&first, caller_day, MIDNIGHT + 1).await
    else {
        panic!("first reservation should use the new admission day")
    };
    assert_eq!(
        reserved.utc_day, "2023-11-15",
        "caller day is not accounting authority"
    );
    assert_eq!(reserved.requests_started, 1);
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_budget"), 1);
}

async fn assert_rollback_cap(fixture: &Fixture) -> ClaimedEvaluation {
    let second = fixture.claim_unreserved(2, MIDNIGHT - 5).await;
    assert_eq!(
        fixture.reserve(&second, "2023-11-14", MIDNIGHT - 4).await,
        RequestReservation::BudgetPaused {
            retry_at: MIDNIGHT + 86_400
        }
    );
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        1
    );
    assert_eq!(
        fixture.scalar("SELECT attempts FROM split_jobs WHERE thread_id=2"),
        0
    );
    second
}

async fn assert_future_hint_cannot_reset(fixture: &Fixture, second: ClaimedEvaluation) {
    fixture
        .writer
        .split_at(
            SplitWrite::Retry {
                thread: Some(second.lease.thread.clone()),
            },
            MIDNIGHT + 2,
        )
        .await
        .unwrap();
    let retry = fixture.claim_unreserved(2, MIDNIGHT + 2).await;
    assert!(matches!(
        fixture.reserve(&retry, "2099-01-01", MIDNIGHT + 3).await,
        RequestReservation::BudgetPaused { .. }
    ));
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_budget"), 1);
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        1
    );
    assert!(!fixture.complete(retry, MIDNIGHT + 4).await);
}

#[tokio::test]
async fn split_qa_g2_w06_admission_clock_owns_day_and_rollback_cannot_evade_cap() {
    for caller_day in ["2023-11-14", "2099-01-01"] {
        let fixture = one_request_limit().await;
        assert_admission_day(&fixture, caller_day).await;
        let second = assert_rollback_cap(&fixture).await;
        assert_future_hint_cannot_reset(&fixture, second).await;
        fixture.finish().await;
    }
}
