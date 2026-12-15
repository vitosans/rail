use super::setup_tests::{opened, respond, settings};
use crate::ops::confirm::ConfirmPlan;
use crate::ops::splits::*;
use crate::splits::setup::*;
use crate::splits::{ConfigRevision, SetupSessionId};

fn revision() -> ConfigRevision {
    ConfigRevision::from_bytes(b"setup consent fixture")
}

fn shown() -> ConfirmPlan {
    ConfirmPlan {
        text: "Accounts: reader@example.test".into(),
        plan: "plan-digest".into(),
    }
}

/// An initial wizard on the Consent step with its one account selected.
fn selected() -> SetupWizard {
    let mut wizard = opened(SplitSetupMode::Initial);
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard
}

fn consent_request(effects: &[SetupEffect]) -> &SplitSetupConsentRequest {
    match effects {
        [
            SetupEffect {
                request: SetupRequest::Consent(request),
                ..
            },
        ] => request,
        other => panic!("expected one consent request, got {other:?}"),
    }
}

/// Continue on the Consent step, then the daemon's answer with its text and plan.
fn shown_plan(wizard: &mut SetupWizard) {
    let asked = wizard.handle(SetupInput::Continue);
    consent_request(&asked);
    respond(
        wizard,
        &asked[0],
        SetupReply::ConsentPlan(RedactedPlan(shown())),
    );
}

/// Continue on the Consent step through the daemon's two-step confirmation: the daemon shows its
/// plan, the second Continue confirms it, and the daemon records consent. When Continue sends no
/// consent request (no account selected, or settings that send nothing), it returns what Continue
/// returned.
pub(super) fn agree(wizard: &mut SetupWizard) -> Vec<SetupEffect> {
    let asked = wizard.handle(SetupInput::Continue);
    if !matches!(
        asked.as_slice(),
        [SetupEffect {
            request: SetupRequest::Consent(_),
            ..
        }]
    ) {
        return asked;
    }
    respond(
        wizard,
        &asked[0],
        SetupReply::ConsentPlan(RedactedPlan(shown())),
    );
    let confirmed = wizard.handle(SetupInput::Continue);
    let accounts = consent_request(&confirmed).accounts.clone();
    respond(
        wizard,
        &confirmed[0],
        SetupReply::Consented(SplitSetupConsentResponse { accounts }),
    )
}

#[test]
fn continue_on_consent_asks_the_daemon_for_its_plan() {
    let mut wizard = selected();
    let effects = wizard.handle(SetupInput::Continue);
    assert!(
        matches!(
            effects.as_slice(),
            [SetupEffect {
                request: SetupRequest::Consent(SplitSetupConsentRequest {
                    confirm: false,
                    plan: None,
                    ..
                }),
                ..
            }]
        ),
        "{effects:?}"
    );
    let request = consent_request(&effects);
    assert_eq!(request.accounts, ["reader@example.test"]);
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert_eq!(wizard.busy(), Some(SetupBusy::Consenting));
}

#[test]
fn the_second_continue_confirms_the_plan_the_daemon_showed() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    assert_eq!(wizard.consent_plan(), Some(&shown()));
    let confirmed = wizard.handle(SetupInput::Continue);
    let request = consent_request(&confirmed);
    assert!(request.confirm);
    assert_eq!(request.plan.as_deref(), Some("plan-digest"));
    assert_eq!(request.accounts, ["reader@example.test"]);
}

#[test]
fn toggling_an_account_drops_the_held_plan() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    wizard.handle(SetupInput::ToggleAccount(0));
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn a_lost_connection_drops_the_held_plan() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    let confirmed = wizard.handle(SetupInput::Continue);
    consent_request(&confirmed);
    respond(
        &mut wizard,
        &confirmed[0],
        SetupReply::Failed(SetupFailure::Disconnected),
    );
    assert_eq!(wizard.error(), Some(SetupFailure::Disconnected));
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn back_from_the_plan_returns_to_the_account_list() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    let effects = wizard.handle(SetupInput::Back);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn consented_reply_opens_the_key_step() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    let confirmed = wizard.handle(SetupInput::Continue);
    consent_request(&confirmed);
    respond(
        &mut wizard,
        &confirmed[0],
        SetupReply::Consented(SplitSetupConsentResponse {
            accounts: vec!["reader@example.test".into()],
        }),
    );
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn a_plan_reply_while_idle_is_ignored() {
    let mut wizard = SetupWizard::new(SplitSetupMode::Initial, revision());
    let starting = wizard.handle(SetupInput::Start);
    respond(
        &mut wizard,
        &starting[0],
        SetupReply::ConsentPlan(RedactedPlan(shown())),
    );
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn local_only_settings_send_no_consent_request() {
    let mut wizard = SetupWizard::new(SplitSetupMode::Settings, revision());
    let starting = wizard.handle(SetupInput::Start);
    let mut disabled = settings(SplitSetupMode::Settings);
    disabled.enabled = false;
    respond(
        &mut wizard,
        &starting[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: disabled,
        }),
    );
    let effects = wizard.handle(SetupInput::Continue);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(wizard.step(), SetupStep::Review);
}

#[test]
fn a_held_consent_plan_hides_its_text_in_debug() {
    let plan = RedactedPlan(ConfirmPlan {
        text: "Accounts: owner@example.test".into(),
        plan: "p".into(),
    });
    let reply = SetupReply::ConsentPlan(plan.clone());
    assert!(!format!("{plan:?}").contains("example.test"));
    assert!(!format!("{reply:?}").contains("example.test"));
}
