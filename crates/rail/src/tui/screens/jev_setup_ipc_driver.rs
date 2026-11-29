//! Keyboard-driven setup adapter against an actual daemon connection.

use std::collections::VecDeque;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::config::FieldKeys;
use rail_core::daemon::DaemonClient;
use rail_core::ops::op;
use rail_core::ops::splits::*;
use rail_core::paths::Paths;
use rail_core::splits::setup::{SetupEffect, SetupEvent, SetupStep, SetupWizard};

use super::fixture::SECRET;
use crate::tui::screens::jev_setup::{Focus, JevSetupScreen};
use crate::tui::screens::jev_setup_effects::execute_setup_effect;

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub(super) fn focus(screen: &mut JevSetupScreen, target: Focus) {
    for _ in 0..20 {
        if screen.focus == target {
            return;
        }
        assert!(screen.handle_key(key(KeyCode::Tab)).is_empty());
    }
    panic!("the expected setup control must be reachable by keyboard");
}

pub(super) fn activate(screen: &mut JevSetupScreen, target: Focus) -> Vec<SetupEffect> {
    focus(screen, target);
    screen.handle_key(key(KeyCode::Enter))
}

pub(super) async fn execute(client: &DaemonClient, effect: SetupEffect) -> SetupEvent {
    tokio::time::timeout(Duration::from_secs(5), execute_setup_effect(client, effect))
        .await
        .unwrap()
}

pub(super) async fn drive(
    screen: &mut JevSetupScreen,
    client: &DaemonClient,
    effects: Vec<SetupEffect>,
) {
    let mut effects: VecDeque<_> = effects.into();
    let mut count = 0;
    while let Some(effect) = effects.pop_front() {
        count += 1;
        assert!(count <= 8, "setup must not loop through retries implicitly");
        let response = execute(client, effect).await;
        assert!(!format!("{response:?}").contains(SECRET));
        effects.extend(screen.apply(response));
    }
}

pub(super) async fn open(
    client: &DaemonClient,
    paths: &Paths,
    mode: SplitSetupMode,
) -> JevSetupScreen {
    let current = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    let model = if mode == SplitSetupMode::Initial {
        let enabled = client
            .call::<op::SplitEnable>(&SplitEnableRequest {
                enabled: true,
                expected_revision: current.revision,
            })
            .await
            .unwrap();
        SetupWizard::from_enable(&enabled).expect("explicit first enable requires setup")
    } else {
        SetupWizard::new(mode, current.revision)
    };
    let mut screen = JevSetupScreen::new(model, paths.clone());
    screen.set_field_keys(FieldKeys::Basic);
    let effects = screen.start();
    drive(&mut screen, client, effects).await;
    screen
}

pub(super) async fn connect_step(client: &DaemonClient, paths: &Paths) -> JevSetupScreen {
    let mut screen = open(client, paths, SplitSetupMode::Initial).await;
    assert_eq!(screen.model().step(), SetupStep::Consent);
    assert!(screen.model().draft().accounts.is_empty());
    assert!(activate(&mut screen, Focus::Account(0)).is_empty());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Connect);
    screen
}

pub(super) fn verify(screen: &mut JevSetupScreen) -> Vec<SetupEffect> {
    focus(screen, Focus::Key);
    screen.paste(SECRET);
    let effects = activate(screen, Focus::Verify);
    assert_eq!(effects.len(), 1);
    assert!(screen.key_input.value().is_empty());
    effects
}

pub(super) async fn review(client: &DaemonClient, paths: &Paths) -> JevSetupScreen {
    let mut screen = connect_step(client, paths).await;
    let effects = verify(&mut screen);
    drive(&mut screen, client, effects).await;
    assert!(screen.model().key_ready());
    assert!(activate(&mut screen, Focus::Primary).is_empty());
    assert_eq!(screen.model().step(), SetupStep::Review);
    screen
}

pub(super) async fn complete(client: &DaemonClient, paths: &Paths) {
    let mut screen = review(client, paths).await;
    let effects = activate(&mut screen, Focus::Primary);
    drive(&mut screen, client, effects).await;
    assert!(screen.model().completed());
}

pub(super) async fn enabled(client: &DaemonClient, enabled: bool) -> SplitEnableResponse {
    let current = client
        .call::<op::SplitList>(&SplitListRequest::default())
        .await
        .unwrap();
    client
        .call::<op::SplitEnable>(&SplitEnableRequest {
            enabled,
            expected_revision: current.revision,
        })
        .await
        .unwrap()
}
