//! G2 guarantees through normal socket handlers; these are offline integration tests.

use std::sync::atomic::Ordering;
use std::time::Duration;

use rail_core::config::SecretsBackend;
use rail_core::ops::splits::{
    SplitApplyState, SplitEnableRequest, SplitFeatureState, SplitPauseReason,
    SplitSetupCommitRequest, SplitSetupVerifyRequest,
};
use rail_core::ops::{ErrorCode, op};
use rail_core::splits::jev::JevErrorKind;
use rail_core::splits::{ConfigRevision, SetupSessionId};

use super::g2_controlled::{Call, assert_empty};
use super::g2_daemon_fixture::Fixture;
use super::g2_fixture::NOW;

async fn latched(fixture: &mut Fixture, kind: JevErrorKind, pause: SplitPauseReason) -> Call {
    fixture.published().await;
    let first = tokio::time::timeout(Duration::from_secs(5), fixture.calls.recv())
        .await
        .unwrap()
        .unwrap();
    let cancelled = tokio::time::timeout(Duration::from_secs(5), fixture.calls.recv())
        .await
        .unwrap()
        .unwrap();
    assert_empty(&mut fixture.calls);
    assert_eq!(fixture.budget(), 2);
    assert!(first.fail(kind));
    // Database publication may precede the runtime wrapper's Resume acknowledgement.
    let state = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = fixture.list().await;
            if state.service_status.pause_reason == Some(pause) {
                break state;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("failure must reach the normal public paused state");
    assert_eq!(state.service_status.pause_reason, Some(pause));
    assert_eq!(state.feature_state, SplitFeatureState::Paused);
    assert_eq!(state.counts.unsorted, Some(2));
    assert!(state.counts.splits.values().all(|count| *count == Some(0)));
    fixture.quiet(2, 2);
    cancelled
}

async fn stable_pause(fixture: &mut Fixture, pause: SplitPauseReason) {
    fixture.clock.set(NOW + 300);
    assert_eq!(
        fixture.published().await.service_status.pause_reason,
        Some(pause)
    );
    fixture.quiet(2, 2);
    fixture.restart().await;
    assert_eq!(
        fixture.published().await.service_status.pause_reason,
        Some(pause)
    );
    fixture.quiet(2, 2);
    fixture.set_enabled(false).await;
    assert_eq!(
        fixture.set_enabled(true).await,
        SplitApplyState::SetupRequired
    );
    assert_eq!(
        fixture.list().await.feature_state,
        SplitFeatureState::Disabled
    );
    fixture.quiet(2, 2);
    assert_eq!(fixture.verifier.started.load(Ordering::SeqCst), 0);
}

async fn next_attempt_pair(fixture: &mut Fixture) -> [Call; 2] {
    let first = tokio::time::timeout(Duration::from_secs(5), fixture.calls.recv())
        .await
        .expect("first pending conversation must be admitted")
        .unwrap();
    let second = tokio::time::timeout(Duration::from_secs(5), fixture.calls.recv())
        .await
        .expect("second pending conversation must be admitted")
        .unwrap();
    [first, second]
}

async fn repair(fixture: &mut Fixture, cancelled: Call, read_during_probe: bool) -> SetupSessionId {
    let verifications = fixture.verifier.started.load(Ordering::SeqCst);
    let request = fixture.repair_request().await;
    assert_eq!(
        fixture.verifier.started.load(Ordering::SeqCst),
        verifications
    );
    let client = fixture.client().clone();
    let commit = client.call::<op::SplitSetupCommit>(&request);
    tokio::pin!(commit);
    let probe = tokio::select! {
        result = &mut commit => panic!("repair returned before fresh verification: {result:?}"),
        probe = fixture.verifications.recv() => probe.unwrap(),
    };
    fixture.quiet(2, 2);
    if read_during_probe {
        let state = fixture.list().await;
        assert_eq!(
            state.service_status.pause_reason,
            Some(SplitPauseReason::AuthFailed)
        );
        assert_eq!(
            fixture.verifier.started.load(Ordering::SeqCst),
            verifications + 1
        );
        fixture.quiet(2, 2);
    }
    assert!(probe.succeed());
    commit.await.unwrap();
    let state = fixture.published().await;
    assert_eq!(state.service_status.pause_reason, None);
    assert_eq!(
        fixture.verifier.started.load(Ordering::SeqCst),
        verifications + 1
    );
    let _current_attempts = next_attempt_pair(fixture).await;
    assert_eq!(fixture.evaluator.started.load(Ordering::SeqCst), 4);
    assert_eq!(fixture.budget(), 4);
    assert!(!cancelled.fail(JevErrorKind::AuthFailed));
    assert_eq!(fixture.list().await.service_status.pause_reason, None);
    request.session_id
}

async fn reject_repair(
    fixture: &mut Fixture,
    request: &SplitSetupCommitRequest,
    disconnect_probe: bool,
) {
    let client = fixture.client().clone();
    let commit = client.call::<op::SplitSetupCommit>(request);
    tokio::pin!(commit);
    let probe = tokio::select! {
        result = &mut commit => panic!("repair returned before fresh verification: {result:?}"),
        probe = fixture.verifications.recv() => probe.unwrap(),
    };
    fixture.quiet(2, 2);
    if disconnect_probe {
        drop(probe);
    } else {
        assert!(probe.fail(JevErrorKind::AuthFailed));
    }
    let response = commit.await.unwrap();
    assert_eq!(response.state, SplitApplyState::RepairRequired);
    // Saving is authoritative even when the later fresh auth probe cannot resume work.
    let saved = std::fs::read(fixture.paths.config_file()).unwrap();
    assert_eq!(response.revision, ConfigRevision::from_bytes(&saved));
    assert!(
        rail_core::config::load(&fixture.paths.config_file())
            .unwrap()
            .split_inboxes
            .enabled
    );
    let state = fixture.published().await;
    assert_eq!(state.feature_state, SplitFeatureState::Paused);
    assert_eq!(
        state.service_status.pause_reason,
        Some(SplitPauseReason::AuthFailed)
    );
    assert_eq!(fixture.verifier.started.load(Ordering::SeqCst), 1);
    fixture.quiet(2, 2);
}

async fn retired_repair_session(fixture: &mut Fixture, request: &SplitSetupCommitRequest) {
    let saved = std::fs::read(fixture.paths.config_file()).unwrap();
    let verify = fixture
        .client()
        .call::<op::SplitSetupVerify>(&SplitSetupVerifyRequest {
            session_id: request.session_id,
            backend: SecretsBackend::File,
            api_key: None,
        })
        .await
        .unwrap_err();
    let commit = fixture
        .client()
        .call::<op::SplitSetupCommit>(request)
        .await
        .unwrap_err();
    for error in [verify, commit] {
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.detail.unwrap().get(), "not_found");
    }
    assert_eq!(std::fs::read(fixture.paths.config_file()).unwrap(), saved);
    assert_eq!(fixture.verifier.started.load(Ordering::SeqCst), 1);
    assert!(matches!(
        fixture.verifications.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
    fixture.quiet(2, 2);
}

#[tokio::test]
async fn split_qa_g2_daemon_failed_fresh_repair_preserves_pause_and_retires_session() {
    for disconnect_probe in [false, true] {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut fixture = Fixture::new().await;
            let cancelled = latched(
                &mut fixture,
                JevErrorKind::AuthFailed,
                SplitPauseReason::AuthFailed,
            )
            .await;
            fixture.clock.set(NOW + 300);
            let request = fixture.repair_request().await;
            reject_repair(&mut fixture, &request, disconnect_probe).await;
            retired_repair_session(&mut fixture, &request).await;
            let fresh_session = repair(&mut fixture, cancelled, true).await;
            assert_ne!(fresh_session, request.session_id);
            assert_eq!(fixture.verifier.started.load(Ordering::SeqCst), 2);
            fixture.stop().await;
        })
        .await
        .expect("failed fresh repair must remain paused until deliberate new-session repair");
    }
}

#[tokio::test]
async fn split_qa_g2_daemon_auth_model_latch_requires_fresh_current_repair_after_restart() {
    for (kind, pause) in [
        (JevErrorKind::AuthFailed, SplitPauseReason::AuthFailed),
        (
            JevErrorKind::ModelMismatch,
            SplitPauseReason::UnsupportedModel,
        ),
    ] {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut fixture = Fixture::new().await;
            let cancelled = latched(&mut fixture, kind, pause).await;
            stable_pause(&mut fixture, pause).await;
            repair(&mut fixture, cancelled, false).await;
            fixture.stop().await;
        })
        .await
        .expect("bounded real daemon lifecycle");
    }
}

async fn disable_during_probe(fixture: &mut Fixture) {
    fixture.clock.set(NOW + 300);
    let request = fixture.repair_request().await;
    let client = fixture.client().clone();
    let commit = client.call::<op::SplitSetupCommit>(&request);
    tokio::pin!(commit);
    let probe = tokio::select! {
        result = &mut commit => panic!("repair skipped fresh verification: {result:?}"),
        probe = fixture.verifications.recv() => probe.unwrap(),
    };
    let other = fixture.connect().await;
    let revision = rail_core::splits::ConfigRevision::from_bytes(
        &std::fs::read(fixture.paths.config_file()).unwrap(),
    );
    tokio::time::timeout(
        Duration::from_secs(1),
        other.call::<op::SplitEnable>(&SplitEnableRequest {
            enabled: false,
            expected_revision: revision,
        }),
    )
    .await
    .expect("disable must preempt a blocked auth probe")
    .unwrap();
    fixture.quiet(2, 2);
    // Disabling must release the verifier even if the provider never replies.
    assert_eq!(
        commit.await.unwrap().state,
        SplitApplyState::SavedPendingReconcile
    );
    assert!(
        !probe.succeed(),
        "the disabled verifier still accepts replies"
    );
    assert_eq!(
        fixture.list().await.feature_state,
        SplitFeatureState::Disabled
    );
    fixture.quiet(2, 2);
    drop(other);
}

#[tokio::test]
async fn split_qa_g2_daemon_disable_preempts_blocked_repair_and_stale_probe_cannot_resume() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut fixture = Fixture::new().await;
        let cancelled = latched(
            &mut fixture,
            JevErrorKind::AuthFailed,
            SplitPauseReason::AuthFailed,
        )
        .await;
        disable_during_probe(&mut fixture).await;
        assert!(!cancelled.fail(JevErrorKind::AuthFailed));
        fixture.restart().await;
        assert_eq!(
            fixture.list().await.feature_state,
            SplitFeatureState::Disabled
        );
        fixture.quiet(2, 2);
        fixture.stop().await;
    })
    .await
    .expect("bounded control preemption");
}

#[tokio::test]
async fn split_qa_g2_daemon_read_during_repair_preserves_current_probe_authorization() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut fixture = Fixture::new().await;
        let cancelled = latched(
            &mut fixture,
            JevErrorKind::AuthFailed,
            SplitPauseReason::AuthFailed,
        )
        .await;
        fixture.clock.set(NOW + 300);
        repair(&mut fixture, cancelled, true).await;
        fixture.stop().await;
    })
    .await
    .expect("ordinary read must not invalidate fresh current repair");
}

fn live_leases(fixture: &Fixture) -> Vec<(String, i64, i64)> {
    let reader = fixture.reader();
    let mut statement = reader
        .conn()
        .prepare(
            "SELECT lease_id,lease_until,attempts FROM split_jobs
                  WHERE state='leased' ORDER BY thread_id",
        )
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn assert_persisted_cooldown(fixture: &Fixture) {
    let retained: i64 = fixture
        .reader()
        .conn()
        .query_row(
            "SELECT count(*) FROM split_jobs WHERE lease_id IS NULL
             AND next_attempt_at=?1 AND attempts=1 AND request_reserved=0",
            [NOW + 45],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained, 2);
    assert!(live_leases(fixture).is_empty());
}

#[tokio::test]
async fn split_qa_g2_full_daemon_restart_preserves_reserved_lease_expiry_and_budget() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut fixture = Fixture::new().await;
        fixture.published().await;
        let [old_first, old_second] = next_attempt_pair(&mut fixture).await;
        let before = live_leases(&fixture);
        assert_eq!(before.len(), 2);
        assert_eq!(fixture.budget(), 2);
        fixture.restart().await;
        fixture.clock.set(NOW + 44);
        fixture.published().await;
        fixture.quiet(2, 2);
        assert_persisted_cooldown(&fixture);
        fixture.clock.set(NOW + 45);
        let _current_attempts = next_attempt_pair(&mut fixture).await;
        let after = live_leases(&fixture);
        assert_eq!(after.len(), 2);
        for ((old, _, _), (new, until, attempts)) in before.into_iter().zip(after) {
            assert_ne!(old, new);
            assert_eq!((until, attempts), (NOW + 90, 2));
        }
        assert_eq!(fixture.evaluator.started.load(Ordering::SeqCst), 4);
        assert_eq!(fixture.budget(), 4);
        assert!(!old_first.fail(JevErrorKind::AuthFailed));
        assert!(!old_second.fail(JevErrorKind::ModelMismatch));
        assert_eq!(fixture.list().await.service_status.pause_reason, None);
        fixture.stop().await;
    })
    .await
    .expect("full daemon restart must retain the exact lease deadline and reservations");
}
