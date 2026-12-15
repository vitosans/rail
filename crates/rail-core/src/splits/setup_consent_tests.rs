use super::setup_tests::{opened, respond, settings};
use crate::ops::confirm::ConfirmPlan;
use crate::ops::splits::*;
use crate::splits::setup::*;
use crate::splits::{ConfigRevision, SetupSessionId, SplitAccount};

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
    assert_eq!(wizard.consent_plan(), Some(&RedactedPlan(shown())));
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
fn a_plan_reply_to_another_request_is_ignored() {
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

/// An initial wizard on the Consent step that offers two accounts, the second in mixed case.
fn two_accounts() -> SetupWizard {
    let mut wizard = SetupWizard::new(SplitSetupMode::Initial, revision());
    let starting = wizard.handle(SetupInput::Start);
    let mut offered = settings(SplitSetupMode::Initial);
    offered.available_accounts = vec![
        SplitAccount {
            account_id: 1,
            address: "zed@example.test".into(),
        },
        SplitAccount {
            account_id: 2,
            address: "Reader@Example.TEST".into(),
        },
    ];
    respond(
        &mut wizard,
        &starting[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: offered,
        }),
    );
    wizard
}

/// Shows the plan, confirms it, and answers the confirmation with `accounts` as the daemon's
/// record.
fn consented(wizard: &mut SetupWizard, accounts: &[&str]) {
    shown_plan(wizard);
    let confirmed = wizard.handle(SetupInput::Continue);
    consent_request(&confirmed);
    respond(
        wizard,
        &confirmed[0],
        SetupReply::Consented(SplitSetupConsentResponse {
            accounts: accounts.iter().map(ToString::to_string).collect(),
        }),
    );
}

#[test]
fn a_consented_reply_to_the_first_request_does_not_fit() {
    let mut wizard = selected();
    let asked = wizard.handle(SetupInput::Continue);
    consent_request(&asked);
    respond(
        &mut wizard,
        &asked[0],
        SetupReply::Consented(SplitSetupConsentResponse {
            accounts: vec!["reader@example.test".into()],
        }),
    );
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert_eq!(wizard.error(), Some(SetupFailure::Conflict));
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn a_consented_reply_for_other_accounts_does_not_fit() {
    let mut wizard = selected();
    consented(&mut wizard, &["other@example.test"]);
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert_eq!(wizard.error(), Some(SetupFailure::Conflict));
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn a_consented_reply_may_list_the_selection_normalised_and_sorted() {
    let mut wizard = two_accounts();
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::ToggleAccount(1));
    consented(&mut wizard, &["reader@example.test", "zed@example.test"]);
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert_eq!(wizard.error(), None);
}

#[test]
fn back_while_the_confirmation_is_in_flight_changes_nothing() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    let confirmed = wizard.handle(SetupInput::Continue);
    consent_request(&confirmed);
    let effects = wizard.handle(SetupInput::Back);
    assert!(wizard.consent_plan().is_some());
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(wizard.busy(), Some(SetupBusy::Confirming));
    respond(
        &mut wizard,
        &confirmed[0],
        SetupReply::Consented(SplitSetupConsentResponse {
            accounts: vec!["reader@example.test".into()],
        }),
    );
    assert_eq!(wizard.step(), SetupStep::Connect);
}

#[test]
fn a_failed_confirmation_drops_the_held_plan() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    let confirmed = wizard.handle(SetupInput::Continue);
    consent_request(&confirmed);
    respond(
        &mut wizard,
        &confirmed[0],
        SetupReply::Failed(SetupFailure::SessionExpired),
    );
    assert_eq!(wizard.error(), Some(SetupFailure::SessionExpired));
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(wizard.consent_plan().is_none());
}

#[test]
fn the_consent_plan_accessor_hides_its_text_in_debug() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    assert!(wizard.consent_plan().is_some());
    assert!(!format!("{:?}", wizard.consent_plan()).contains("example.test"));
}

#[test]
fn busy_reports_confirming_while_the_confirmation_is_pending() {
    let mut wizard = selected();
    let asked = wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.busy(), Some(SetupBusy::Consenting));
    respond(
        &mut wizard,
        &asked[0],
        SetupReply::ConsentPlan(RedactedPlan(shown())),
    );
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.busy(), Some(SetupBusy::Confirming));
}

#[test]
fn a_new_plan_in_answer_to_the_confirmation_replaces_the_held_one() {
    let mut wizard = selected();
    shown_plan(&mut wizard);
    let confirmed = wizard.handle(SetupInput::Continue);
    consent_request(&confirmed);
    let renewed = ConfirmPlan {
        text: "Accounts: reader@example.test (renewed)".into(),
        plan: "renewed-plan-digest".into(),
    };
    respond(
        &mut wizard,
        &confirmed[0],
        SetupReply::ConsentPlan(RedactedPlan(renewed.clone())),
    );
    assert_eq!(wizard.consent_plan(), Some(&RedactedPlan(renewed)));
    assert_eq!(wizard.busy(), None);
    assert_eq!(wizard.step(), SetupStep::Consent);
    let again = wizard.handle(SetupInput::Continue);
    let request = consent_request(&again);
    assert!(request.confirm);
    assert_eq!(request.plan.as_deref(), Some("renewed-plan-digest"));
}
