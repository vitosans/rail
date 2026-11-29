use crate::config::SecretsBackend;
use crate::ops::splits::*;
use crate::splits::setup::*;
use crate::splits::{
    ConfigRevision, CredentialRef, SetupSessionId, SplitAccount, SplitSetupRecord,
};

fn revision() -> ConfigRevision {
    ConfigRevision::from_bytes(b"setup fixture")
}

#[test]
fn split_setup_u02_authoritative_repair_result_retires_session_before_retry() {
    for (state, mode) in [
        (SplitApplyState::RepairRequired, SplitSetupMode::Repair),
        (SplitApplyState::SetupRequired, SplitSetupMode::Initial),
    ] {
        let mut wizard = verified();
        wizard.handle(SetupInput::Continue);
        wizard.handle(SetupInput::DailyLimit("42".into()));
        let save = wizard.handle(SetupInput::Continue);
        respond(
            &mut wizard,
            &save[0],
            SetupReply::Committed(SplitSetupCommitResponse {
                revision: ConfigRevision::from_bytes(b"saved requiring repair"),
                state,
            }),
        );
        assert!(!wizard.completed());
        assert!(!wizard.key_ready());
        assert_eq!(wizard.draft().daily_limit, "42");
        assert!(
            wizard
                .handle(SetupInput::Verify(Some("replacement".into())))
                .is_empty()
        );
        let reload = wizard.handle(SetupInput::Retry);
        assert!(matches!(
            reload.as_slice(),
            [SetupEffect {
                request: SetupRequest::Reload(_),
                ..
            }]
        ));
        let begin = respond(
            &mut wizard,
            &reload[0],
            SetupReply::Revision(ConfigRevision::from_bytes(b"saved requiring repair")),
        );
        assert!(matches!(&begin[0].request, SetupRequest::Begin(request) if request.mode == mode));
    }
}

fn settings(mode: SplitSetupMode) -> SplitSetupSettings {
    let initial = mode == SplitSetupMode::Initial;
    SplitSetupSettings {
        enabled: !initial,
        accounts: vec!["reader@example.test".into()],
        available_accounts: vec![SplitAccount {
            account_id: 1,
            address: "reader@example.test".into(),
        }],
        default_backend: SecretsBackend::File,
        credential_state: if initial {
            SplitCredentialState::Missing
        } else {
            SplitCredentialState::Ready
        },
        daily_request_limit: 100,
        setup: (!initial).then(|| SplitSetupRecord {
            setup_version: 1,
            consent_version: 1,
            credential_backend: SecretsBackend::File,
            credential_ref: CredentialRef::new(),
        }),
    }
}

fn respond(wizard: &mut SetupWizard, effect: &SetupEffect, reply: SetupReply) -> Vec<SetupEffect> {
    wizard.apply(SetupEvent::Response {
        id: effect.id,
        reply,
    })
}

fn opened(mode: SplitSetupMode) -> SetupWizard {
    let mut wizard = SetupWizard::new(mode, revision());
    let effects = wizard.handle(SetupInput::Start);
    assert_eq!(effects.len(), 1);
    respond(
        &mut wizard,
        &effects[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: settings(mode),
        }),
    );
    wizard
}

fn connect() -> SetupWizard {
    let mut wizard = opened(SplitSetupMode::Initial);
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Connect);
    wizard
}

fn verified() -> SetupWizard {
    let mut wizard = connect();
    let effects = wizard.handle(SetupInput::Verify(Some("synthetic-setup-key".into())));
    respond(
        &mut wizard,
        &effects[0],
        SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Authenticated,
        }),
    );
    wizard
}

#[test]
fn split_setup_u01_only_explicit_setup_required_enable_opens_initial_wizard() {
    for state in [
        SplitApplyState::Applied,
        SplitApplyState::RepairRequired,
        SplitApplyState::SavedPendingReconcile,
    ] {
        assert!(
            SetupWizard::from_enable(&SplitEnableResponse {
                revision: revision(),
                state
            })
            .is_none()
        );
    }
    assert!(
        SetupWizard::from_enable(&SplitEnableResponse {
            revision: revision(),
            state: SplitApplyState::SetupRequired,
        })
        .is_some()
    );
}

#[test]
fn split_setup_u02_initial_consent_starts_empty_and_unknown_accounts_do_not_grant_consent() {
    let mut wizard = opened(SplitSetupMode::Initial);
    assert!(wizard.draft().accounts.is_empty());
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    assert_eq!(wizard.step(), SetupStep::Consent);
    wizard.handle(SetupInput::ToggleAccount(99));
    assert!(wizard.draft().accounts.is_empty());
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Connect);
}

#[test]
fn split_setup_u02_auth_probe_is_single_effect_and_never_commits() {
    let mut wizard = connect();
    let effects = wizard.handle(SetupInput::Verify(Some("synthetic-setup-key".into())));
    assert!(matches!(&effects[0].request, SetupRequest::Verify(_)));
    assert!(
        wizard
            .handle(SetupInput::Verify(Some("duplicate".into())))
            .is_empty()
    );
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    assert!(
        respond(
            &mut wizard,
            &effects[0],
            SetupReply::Verified(SplitSetupVerifyResponse {
                key_ready: true,
                auth_status: SplitAuthStatus::Authenticated,
            })
        )
        .is_empty()
    );
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert!(!wizard.completed());
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Review);
    let commits = wizard.handle(SetupInput::Continue);
    let SetupRequest::Commit(request) = &commits[0].request else {
        panic!("expected final commit")
    };
    assert!(request.enable);
    assert_eq!(request.consent_version, 1);
    assert_eq!(request.accounts, ["reader@example.test"]);
    assert!(wizard.handle(SetupInput::Continue).is_empty());
}

#[test]
fn split_setup_c03_cancel_at_each_precommit_step_only_cleans_session() {
    let mut review = verified();
    review.handle(SetupInput::Continue);
    for mut wizard in [
        opened(SplitSetupMode::Initial),
        connect(),
        verified(),
        review,
    ] {
        let effects = wizard.handle(SetupInput::Cancel);
        assert_eq!(effects.len(), 1);
        assert!(matches!(effects[0].request, SetupRequest::Cancel(_)));
        assert!(!wizard.completed());
        respond(
            &mut wizard,
            &effects[0],
            SetupReply::Cancelled(SplitSetupCancelResponse {
                cancelled: true,
                cleanup_warning: None,
            }),
        );
        assert_eq!(wizard.step(), SetupStep::Closed);
        assert!(!wizard.completed());
        assert!(wizard.handle(SetupInput::Continue).is_empty());
    }
}

#[test]
fn split_setup_c03_cancel_during_begin_cleans_the_late_session_once() {
    let mut wizard = SetupWizard::new(SplitSetupMode::Initial, revision());
    let begin = wizard.handle(SetupInput::Start);
    assert!(wizard.handle(SetupInput::Cancel).is_empty());
    let cancel = respond(
        &mut wizard,
        &begin[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: settings(SplitSetupMode::Initial),
        }),
    );
    assert_eq!(cancel.len(), 1);
    assert!(matches!(cancel[0].request, SetupRequest::Cancel(_)));
    assert!(wizard.handle(SetupInput::Cancel).is_empty());
}

#[test]
fn split_setup_u02_cancel_during_verification_ignores_the_late_success() {
    let mut wizard = connect();
    let verification = wizard.handle(SetupInput::Verify(Some("synthetic-setup-key".into())));
    let cancel = wizard.handle(SetupInput::Cancel);
    assert!(matches!(cancel[0].request, SetupRequest::Cancel(_)));
    assert!(
        respond(
            &mut wizard,
            &verification[0],
            SetupReply::Verified(SplitSetupVerifyResponse {
                key_ready: true,
                auth_status: SplitAuthStatus::Authenticated,
            })
        )
        .is_empty()
    );
    assert!(!wizard.key_ready());
    assert!(!wizard.completed());
}

#[test]
fn split_setup_c04_repair_uses_saved_reference_only_after_deliberate_choice() {
    let mut wizard = opened(SplitSetupMode::Repair);
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(wizard.draft().accounts.is_empty());
    assert!(wizard.handle(SetupInput::Verify(None)).is_empty());
    assert!(
        wizard
            .handle(SetupInput::Verify(Some("unused".into())))
            .is_empty()
    );
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    assert_eq!(wizard.step(), SetupStep::Consent);
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert!(wizard.can_reuse_key());
    assert!(!wizard.key_ready());
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    let effects = wizard.handle(SetupInput::Verify(None));
    let SetupRequest::Verify(request) = &effects[0].request else {
        panic!("expected reuse")
    };
    assert!(request.api_key.is_none());
    respond(
        &mut wizard,
        &effects[0],
        SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Reused,
        }),
    );
    assert!(wizard.key_ready());
    assert!(!wizard.completed());
}

#[test]
fn split_setup_c04_missing_or_unsupported_credential_cannot_be_reused_or_overwritten() {
    for version_case in [0, 1, 2] {
        let unsupported = version_case != 0;
        let mut wizard = SetupWizard::new(SplitSetupMode::Repair, revision());
        let begin = wizard.handle(SetupInput::Start);
        let mut current = settings(SplitSetupMode::Repair);
        if version_case == 1 {
            current.setup.as_mut().unwrap().setup_version = 2;
        } else if version_case == 2 {
            current.setup.as_mut().unwrap().consent_version = 2;
        } else {
            current.credential_state = SplitCredentialState::Missing;
        }
        respond(
            &mut wizard,
            &begin[0],
            SetupReply::Begun(SplitSetupBeginResponse {
                session_id: SetupSessionId::new(),
                current_nonsecret_settings: current,
            }),
        );
        assert!(!wizard.can_reuse_key());
        assert!(wizard.handle(SetupInput::Verify(None)).is_empty());
        if unsupported {
            assert!(
                wizard
                    .handle(SetupInput::Verify(Some("replacement".into())))
                    .is_empty()
            );
            assert_eq!(wizard.error(), Some(SetupFailure::UnsupportedSetup));
        }
    }
}

#[test]
fn split_setup_older_disclosure_requires_new_selection_before_any_verification() {
    let mut current = settings(SplitSetupMode::Repair);
    current.setup.as_mut().unwrap().consent_version = 0;
    let mut wizard = SetupWizard::new(SplitSetupMode::Repair, revision());
    let begin = wizard.handle(SetupInput::Start);
    respond(
        &mut wizard,
        &begin[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: current,
        }),
    );
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(wizard.draft().accounts.is_empty());
    assert!(wizard.handle(SetupInput::Verify(None)).is_empty());
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Connect);
}

#[test]
fn split_setup_u02_return_to_consent_requires_new_account_approval_and_key_check() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    wizard.handle(SetupInput::Back);
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert!(wizard.key_ready());
    wizard.handle(SetupInput::Back);
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(!wizard.key_ready());
    assert!(wizard.handle(SetupInput::Verify(None)).is_empty());
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Consent);
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert!(!format!("{wizard:?}").contains("synthetic-setup-key"));
}

#[test]
fn split_setup_back_during_key_check_ignores_key_results_on_consent_screen() {
    for reply in [
        SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Authenticated,
        }),
        SetupReply::Failed(SetupFailure::AuthFailed),
    ] {
        let mut wizard = connect();
        let effects = wizard.handle(SetupInput::Verify(Some("test-key".into())));
        wizard.handle(SetupInput::Back);
        respond(&mut wizard, &effects[0], reply);
        assert_eq!(wizard.step(), SetupStep::Consent);
        assert_eq!(wizard.error(), None);
        assert!(!wizard.key_ready());
        wizard.handle(SetupInput::Continue);
        assert!(!wizard.can_continue());
    }
}

#[test]
fn split_setup_disabled_settings_never_probe_and_can_clear_all_accounts() {
    let mut current = settings(SplitSetupMode::Settings);
    current.enabled = false;
    let mut wizard = SetupWizard::new(SplitSetupMode::Settings, revision());
    let begin = wizard.handle(SetupInput::Start);
    respond(
        &mut wizard,
        &begin[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: current,
        }),
    );
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert_eq!(wizard.draft().accounts, ["reader@example.test"]);
    wizard.handle(SetupInput::ToggleAccount(0));
    assert!(wizard.draft().accounts.is_empty());
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    assert_eq!(wizard.step(), SetupStep::Review);
    assert!(
        wizard
            .handle(SetupInput::Verify(Some("unused".into())))
            .is_empty()
    );
    wizard.handle(SetupInput::Back);
    assert_eq!(wizard.step(), SetupStep::Consent);
    wizard.handle(SetupInput::Continue);
    assert!(wizard.can_continue());
    let save = wizard.handle(SetupInput::Continue);
    let SetupRequest::Commit(request) = &save[0].request else {
        panic!("expected local settings save");
    };
    assert!(!request.enable);
    assert!(request.accounts.is_empty());
}

#[test]
fn split_setup_explicit_reenable_requires_fresh_selection_and_can_reuse_key() {
    let mut current = settings(SplitSetupMode::Repair);
    current.enabled = false;
    let mut wizard = SetupWizard::new(SplitSetupMode::Initial, revision());
    let begin = wizard.handle(SetupInput::Start);
    respond(
        &mut wizard,
        &begin[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: current,
        }),
    );
    assert_eq!(wizard.mode(), SplitSetupMode::Repair);
    assert!(wizard.enables_splits());
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert!(wizard.draft().accounts.is_empty());
    assert!(!wizard.can_continue());
    wizard.handle(SetupInput::ToggleAccount(0));
    wizard.handle(SetupInput::Continue);
    assert_eq!(wizard.step(), SetupStep::Connect);
    assert!(wizard.can_reuse_key());
}

#[test]
fn split_setup_u02_conflict_retains_draft_and_requires_reload_and_review() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    wizard.handle(SetupInput::DailyLimit("42".into()));
    let commit = wizard.handle(SetupInput::Continue);
    respond(
        &mut wizard,
        &commit[0],
        SetupReply::Failed(SetupFailure::Conflict),
    );
    assert_eq!(wizard.draft().accounts, ["reader@example.test"]);
    assert_eq!(wizard.draft().daily_limit, "42");
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    let reload = wizard.handle(SetupInput::Retry);
    assert!(matches!(reload[0].request, SetupRequest::Reload(_)));
    let begin = respond(
        &mut wizard,
        &reload[0],
        SetupReply::Revision(ConfigRevision::from_bytes(b"changed")),
    );
    assert!(matches!(begin[0].request, SetupRequest::Begin(_)));
    respond(
        &mut wizard,
        &begin[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: settings(SplitSetupMode::Initial),
        }),
    );
    assert_eq!(wizard.step(), SetupStep::Consent);
    assert_eq!(wizard.draft().daily_limit, "42");
    assert!(!wizard.key_ready());
    assert!(!wizard.completed());
}

#[test]
fn split_setup_u02_disconnect_retains_nonsecret_draft_and_retires_session() {
    let mut wizard = verified();
    wizard.apply(SetupEvent::Disconnected);
    assert_eq!(wizard.draft().accounts, ["reader@example.test"]);
    assert!(!wizard.key_ready());
    assert_eq!(wizard.error(), Some(SetupFailure::Disconnected));
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    let retry = wizard.handle(SetupInput::Retry);
    assert!(matches!(retry[0].request, SetupRequest::Begin(_)));
}

#[test]
fn split_setup_u02_auth_unavailable_never_marks_credential_ready() {
    for status in [
        SplitAuthStatus::AuthFailed,
        SplitAuthStatus::Unavailable,
        SplitAuthStatus::Reused,
    ] {
        let mut wizard = connect();
        let verify = wizard.handle(SetupInput::Verify(Some("synthetic-setup-key".into())));
        respond(
            &mut wizard,
            &verify[0],
            SetupReply::Verified(SplitSetupVerifyResponse {
                key_ready: true,
                auth_status: status,
            }),
        );
        assert!(!wizard.key_ready());
        assert_eq!(wizard.step(), SetupStep::Connect);
    }
}

#[test]
fn split_setup_commit_cannot_override_the_hosted_model() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    let effects = wizard.handle(SetupInput::Continue);
    let SetupRequest::Commit(commit) = &effects[0].request else {
        panic!("expected a setup commit");
    };
    let mut wire = serde_json::to_value(commit).unwrap();
    assert!(wire.get("model").is_none());
    wire["model"] = serde_json::json!("jev-9.9.9");
    assert!(serde_json::from_value::<SplitSetupCommitRequest>(wire).is_err());
}

#[test]
fn split_setup_u02_review_rejects_invalid_request_limit() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    for limit in ["", "  ", "10001", "-1", "1.5", "one", "unlimit"] {
        wizard.handle(SetupInput::DailyLimit(limit.into()));
        assert!(!wizard.can_continue());
        assert!(wizard.handle(SetupInput::Continue).is_empty());
        assert_eq!(wizard.error(), Some(SetupFailure::InvalidLimit));
    }
}

#[test]
fn split_setup_review_commits_explicit_unlimited_and_finite_limits() {
    for (entry, expected) in [
        ("Unlimited", 0),
        (" uNLimiTEd ", 0),
        ("0", 0),
        ("1", 1),
        ("10000", 10_000),
    ] {
        let mut wizard = verified();
        wizard.handle(SetupInput::Continue);
        wizard.handle(SetupInput::DailyLimit(entry.into()));
        assert!(wizard.can_continue(), "{entry}");
        let effects = wizard.handle(SetupInput::Continue);
        let [
            SetupEffect {
                request: SetupRequest::Commit(commit),
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("expected setup commit for {entry}");
        };
        assert_eq!(commit.daily_request_limit, expected);
    }
}

#[test]
fn split_setup_u02_commit_escape_waits_for_truth_and_pending_reconcile_is_not_ready() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    let commit = wizard.handle(SetupInput::Continue);
    assert!(wizard.handle(SetupInput::Cancel).is_empty());
    assert!(!wizard.completed());
    respond(
        &mut wizard,
        &commit[0],
        SetupReply::Committed(SplitSetupCommitResponse {
            revision: revision(),
            state: SplitApplyState::SavedPendingReconcile,
        }),
    );
    assert!(wizard.completed());
    assert_eq!(wizard.step(), SetupStep::Closed);
    assert_eq!(
        wizard.commit_state(),
        Some(SplitApplyState::SavedPendingReconcile)
    );
}

#[test]
fn split_setup_u02_cleanup_warning_retains_only_reference_and_safe_code() {
    let mut wizard = connect();
    let cancel = wizard.handle(SetupInput::Cancel);
    let reference = CredentialRef::new();
    respond(
        &mut wizard,
        &cancel[0],
        SetupReply::Cancelled(SplitSetupCancelResponse {
            cancelled: true,
            cleanup_warning: Some(SplitCleanupWarning {
                code: SplitCleanupWarningCode::CredentialCleanupFailed,
                credential_ref: reference,
            }),
        }),
    );
    assert_eq!(wizard.cleanup_warning().unwrap().credential_ref, reference);
    assert_eq!(wizard.step(), SetupStep::Closed);
}

#[test]
fn split_setup_u02_lost_commit_reply_is_unknown_and_escape_can_close() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    let commit = wizard.handle(SetupInput::Continue);
    wizard.apply(SetupEvent::Disconnected);
    assert_eq!(wizard.error(), Some(SetupFailure::CommitUnknown));
    assert!(!wizard.completed());
    assert!(!wizard.can_continue());
    assert!(wizard.handle(SetupInput::Back).is_empty());
    assert_eq!(wizard.step(), SetupStep::Closed);
    respond(
        &mut wizard,
        &commit[0],
        SetupReply::Committed(SplitSetupCommitResponse {
            revision: revision(),
            state: SplitApplyState::Applied,
        }),
    );
    assert!(!wizard.completed());
    assert_eq!(wizard.error(), Some(SetupFailure::CommitUnknown));
}

#[test]
fn split_setup_u02_conflict_before_begin_loads_current_defaults_after_reload() {
    let mut wizard = SetupWizard::new(SplitSetupMode::Initial, revision());
    let begin = wizard.handle(SetupInput::Start);
    respond(
        &mut wizard,
        &begin[0],
        SetupReply::Failed(SetupFailure::Conflict),
    );
    let reload = wizard.handle(SetupInput::Retry);
    let begin = respond(&mut wizard, &reload[0], SetupReply::Revision(revision()));
    let mut current = settings(SplitSetupMode::Initial);
    current.daily_request_limit = 73;
    respond(
        &mut wizard,
        &begin[0],
        SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: current,
        }),
    );
    assert_eq!(wizard.draft().backend, SecretsBackend::File);
    assert_eq!(wizard.draft().daily_limit, "73");
    assert!(wizard.draft().accounts.is_empty());
}

// Pure-state adapter boundary tests; these do not exercise a daemon connection.
#[test]
fn split_setup_u02_correlated_transport_loss_retires_save_without_retrying_it() {
    let mut wizard = verified();
    wizard.handle(SetupInput::Continue);
    wizard.handle(SetupInput::DailyLimit("73".into()));
    let save = wizard.handle(SetupInput::Continue);
    respond(
        &mut wizard,
        &save[0],
        SetupReply::Failed(SetupFailure::Disconnected),
    );
    assert_eq!(wizard.error(), Some(SetupFailure::CommitUnknown));
    assert_eq!(wizard.step(), SetupStep::Review);
    assert!(!wizard.completed());
    assert!(!wizard.key_ready());
    assert_eq!(wizard.draft().accounts, ["reader@example.test"]);
    assert_eq!(wizard.draft().daily_limit, "73");
    assert!(wizard.handle(SetupInput::Continue).is_empty());
    let reload = wizard.handle(SetupInput::Retry);
    assert!(matches!(reload[0].request, SetupRequest::Reload(_)));
    assert!(wizard.handle(SetupInput::Retry).is_empty());
    respond(
        &mut wizard,
        &save[0],
        SetupReply::Committed(SplitSetupCommitResponse {
            revision: revision(),
            state: SplitApplyState::Applied,
        }),
    );
    assert_eq!(wizard.busy(), Some(SetupBusy::Reloading));
    assert!(!wizard.completed());
}

#[test]
fn split_setup_u02_retired_transport_failure_cannot_disconnect_a_reopened_form() {
    let mut retired = SetupWizard::new(SplitSetupMode::Initial, revision());
    let retired_begin = retired.handle(SetupInput::Start);
    retired.apply(SetupEvent::Disconnected);
    retired.handle(SetupInput::Cancel);
    assert_eq!(retired.step(), SetupStep::Closed);
    let mut current = SetupWizard::new(SplitSetupMode::Initial, revision());
    let current_begin = current.handle(SetupInput::Start);
    assert_ne!(retired_begin[0].id, current_begin[0].id);
    respond(
        &mut current,
        &retired_begin[0],
        SetupReply::Failed(SetupFailure::Disconnected),
    );
    assert_eq!(current.step(), SetupStep::Loading);
    assert_eq!(current.busy(), Some(SetupBusy::Starting));
    assert_eq!(current.error(), None);
    respond(
        &mut current,
        &current_begin[0],
        SetupReply::Failed(SetupFailure::Disconnected),
    );
    assert_eq!(current.step(), SetupStep::Consent);
    assert_eq!(current.error(), Some(SetupFailure::Disconnected));
}

#[test]
fn split_setup_c09_lost_cancel_reply_reports_unconfirmed_cleanup_and_stays_closed() {
    let mut wizard = verified();
    let cancel = wizard.handle(SetupInput::Cancel);
    respond(
        &mut wizard,
        &cancel[0],
        SetupReply::Failed(SetupFailure::Disconnected),
    );
    assert_eq!(wizard.step(), SetupStep::Closed);
    assert_eq!(wizard.error(), Some(SetupFailure::CleanupUnconfirmed));
    assert!(!wizard.key_ready());
    assert!(!wizard.completed());
    assert!(wizard.handle(SetupInput::Retry).is_empty());
    respond(
        &mut wizard,
        &cancel[0],
        SetupReply::Cancelled(SplitSetupCancelResponse {
            cancelled: true,
            cleanup_warning: None,
        }),
    );
    assert_eq!(wizard.error(), Some(SetupFailure::CleanupUnconfirmed));
}

#[test]
fn split_setup_c06_lost_internal_cancel_reply_closes_without_reopening_session() {
    let mut wizard = connect();
    let verify = wizard.handle(SetupInput::Verify(Some("synthetic-setup-key".into())));
    respond(
        &mut wizard,
        &verify[0],
        SetupReply::Failed(SetupFailure::Conflict),
    );
    let reload = wizard.handle(SetupInput::Retry);
    let cancel = respond(
        &mut wizard,
        &reload[0],
        SetupReply::Revision(ConfigRevision::from_bytes(b"changed")),
    );
    assert!(matches!(cancel[0].request, SetupRequest::Cancel(_)));
    let effects = respond(
        &mut wizard,
        &cancel[0],
        SetupReply::Failed(SetupFailure::Disconnected),
    );
    assert!(effects.is_empty());
    assert_eq!(wizard.step(), SetupStep::Closed);
    assert_eq!(wizard.error(), Some(SetupFailure::CleanupUnconfirmed));
    assert!(!wizard.key_ready());
    assert!(!wizard.completed());
    assert!(wizard.handle(SetupInput::Retry).is_empty());
}
