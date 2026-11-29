//! Actual daemon authentication latch and setup-screen recovery; external probes are controlled.

use std::sync::atomic::Ordering;
use std::time::Duration;

use crossterm::event::KeyCode;
use rail_core::ops::op;
use rail_core::ops::splits::*;
use rail_core::splits::setup::{SetupEvent, SetupFailure, SetupReply, SetupRequest, SetupStep};
use rail_core::splits::{SetupSessionId, SplitDefinition, SplitId};
use rail_core::store::Store;

use super::driver::*;
use super::fixture::{Fixture, SECRET};
use crate::tui::screens::jev_setup::{Focus, JevSetupScreen, SetupNavigation};

async fn latched_fixture() -> Fixture {
    let fixture = Fixture::with_auth_failure().await;
    complete(fixture.client(), &fixture.paths).await;
    fixture.assert_no_evaluation();
    fixture
        .client()
        .call::<op::SplitPut>(&SplitPutRequest {
            create: true,
            definition: SplitDefinition {
                id: SplitId::new(),
                name: "Repair fixture".into(),
                question: "Does this synthetic message concern setup?".into(),
                filter: String::new(),
                enabled: true,
                hide_empty: false,
                remove_from_unsorted: true,
                lower: rail_core::splits::LOWER_THRESHOLD,
                upper: rail_core::splits::UPPER_THRESHOLD,
            },
            expected_revision: fixture.list().await.revision,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = fixture.list().await;
            if state.service_status.pause_reason == Some(SplitPauseReason::AuthFailed) {
                assert_eq!(state.feature_state, SplitFeatureState::Paused);
                assert_eq!(state.counts.unsorted, Some(1));
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the real evaluator result must latch public authentication failure");
    assert_work_totals(&fixture, 1);
    fixture
}

fn assert_work_totals(fixture: &Fixture, calls: usize) {
    assert_eq!(fixture.evaluations(), calls);
    let store = Store::open_reader(&fixture.paths.db_file()).unwrap();
    let budget: i64 = store
        .conn()
        .query_row(
            "SELECT COALESCE(SUM(requests_started),0) FROM split_budget",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(budget, i64::try_from(calls).unwrap());
}

async fn verified_repair(fixture: &Fixture) -> JevSetupScreen {
    let mut screen = open(fixture.client(), &fixture.paths, SplitSetupMode::Repair).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert!(screen.model().draft().accounts.is_empty());
    assert!(activate(&mut screen, Focus::Account(0)).is_empty());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Connect);
    let effects = verify(&mut screen);
    drive(&mut screen, fixture.client(), effects).await;
    assert!(screen.model().key_ready());
    assert_eq!(fixture.verifier.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        fixture.list().await.service_status.pause_reason,
        Some(SplitPauseReason::AuthFailed)
    );
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    focus(&mut screen, Focus::Limit);
    for _ in 0..3 {
        screen.handle_key(key(KeyCode::Backspace));
    }
    screen.paste("42");
    assert_eq!(screen.model().draft().daily_limit, "42");
    assert_work_totals(fixture, 1);
    screen
}

async fn failed_commit(
    fixture: &Fixture,
    screen: &mut JevSetupScreen,
    close: bool,
) -> SetupSessionId {
    fixture.verifier.outcome.store(1, Ordering::SeqCst);
    fixture.verifier.delayed.store(true, Ordering::SeqCst);
    let effect = activate(screen, Focus::Primary).pop().unwrap();
    let SetupRequest::Commit(request) = &effect.request else {
        panic!("expected setup commit")
    };
    let session_id = request.session_id;
    let client = fixture.client().clone();
    let pending = tokio::spawn(async move { execute(&client, effect).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.verifier.calls.load(Ordering::SeqCst) < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("commit must perform a new authentication probe");
    assert!(!pending.is_finished());
    if close {
        assert!(screen.handle_key(key(KeyCode::Esc)).is_empty());
    }
    fixture.verifier.release.add_permits(1);
    let response = pending.await.unwrap();
    let SetupEvent::Response {
        reply: SetupReply::Committed(saved),
        ..
    } = &response
    else {
        panic!("expected the real authoritative commit response")
    };
    assert_eq!(saved.state, SplitApplyState::RepairRequired);
    assert_eq!(saved.revision, fixture.list().await.revision);
    assert!(screen.apply(response).is_empty());
    assert_eq!(fixture.config().split_inboxes.daily_request_limit, 42);
    assert!(fixture.config().split_inboxes.setup.is_some());
    assert!(!screen.model().completed());
    assert!(!screen.model().key_ready());
    assert_eq!(screen.model().error(), Some(SetupFailure::ReviewRequired));
    assert_work_totals(fixture, 1);
    session_id
}

async fn assert_consumed(fixture: &Fixture, session_id: SetupSessionId) {
    let rejection = fixture
        .client()
        .call::<op::SplitSetupVerify>(&SplitSetupVerifyRequest {
            session_id,
            backend: rail_core::config::SecretsBackend::File,
            api_key: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        rejection.detail.as_ref().map(|value| value.get().as_str()),
        Some("not_found")
    );
    assert_eq!(fixture.verifier.calls.load(Ordering::SeqCst), 3);
    assert_work_totals(fixture, 1);
}

async fn finish_repair(fixture: &Fixture, screen: &mut JevSetupScreen) {
    let effects = activate(screen, Focus::Retry);
    assert!(matches!(effects[0].request, SetupRequest::Reload(_)));
    drive(screen, fixture.client(), effects).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert_eq!(screen.model().draft().accounts, ["reader@example.test"]);
    assert!(activate(screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Connect);
    assert_eq!(screen.model().mode(), SplitSetupMode::Repair);
    assert_eq!(screen.model().draft().daily_limit, "42");
    assert_eq!(fixture.verifier.calls.load(Ordering::SeqCst), 3);
    assert_work_totals(fixture, 1);
    let effects = activate(screen, Focus::Reuse);
    drive(screen, fixture.client(), effects).await;
    assert!(screen.model().key_ready());
    assert_eq!(fixture.verifier.calls.load(Ordering::SeqCst), 3);
    assert!(activate(screen, Focus::Primary).is_empty());
    fixture.verifier.outcome.store(0, Ordering::SeqCst);
    fixture.verifier.delayed.store(false, Ordering::SeqCst);
    let effects = activate(screen, Focus::Primary);
    drive(screen, fixture.client(), effects).await;
    assert!(screen.model().completed());
    assert_eq!(fixture.verifier.calls.load(Ordering::SeqCst), 4);
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.evaluations() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.list().await.service_status.pause_reason, None);
    assert_work_totals(fixture, 2);
}

#[tokio::test]
async fn split_setup_ipc_u02_auth_failed_repair_requires_fresh_session() {
    let mut fixture = latched_fixture().await;
    let mut screen = verified_repair(&fixture).await;
    let session_id = failed_commit(&fixture, &mut screen, false).await;
    assert_consumed(&fixture, session_id).await;
    assert_eq!(screen.focus, Focus::Retry);
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert!(!screen.controls().contains(&Focus::Key));
    assert!(!screen.controls().contains(&Focus::Verify));
    screen.paste(SECRET);
    assert!(screen.key_input.value().is_empty());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert_work_totals(&fixture, 1);
    finish_repair(&fixture, &mut screen).await;
    fixture.stop_after_evaluations(2).await;
}

#[tokio::test]
async fn split_setup_ipc_u02_escape_during_failed_repair_stays_closed() {
    let mut fixture = latched_fixture().await;
    let mut screen = verified_repair(&fixture).await;
    let session_id = failed_commit(&fixture, &mut screen, true).await;
    assert_consumed(&fixture, session_id).await;
    assert_eq!(screen.model().step(), SetupStep::Closed);
    assert_eq!(screen.take_navigation(), Some(SetupNavigation::Read));
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert_work_totals(&fixture, 1);
    fixture.stop_after_evaluations(1).await;
}
