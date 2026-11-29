use crossterm::event::KeyCode;
use rail_core::config::{FieldKeys, Icons, SecretsBackend};
use rail_core::ops::splits::*;
use rail_core::splits::setup::*;
use rail_core::splits::{
    ConfigRevision, CredentialRef, SetupSessionId, SplitAccount, SplitSetupRecord,
};

use super::jev_setup::{Focus, JevSetupScreen, SetupNavigation};
use crate::tui::test_util::{key, render_lines, snapshot};
use crate::tui::theme::Theme;

#[path = "jev_setup_consent_tests.rs"]
mod consent;

const SIZES: [(u16, u16); 7] = [
    (80, 24),
    (90, 24),
    (120, 40),
    (150, 40),
    (160, 48),
    (60, 18),
    (40, 10),
];
const SECRET: &str = "synthetic-setup-secret-marker";

fn screen() -> JevSetupScreen {
    configured(SplitSetupMode::Initial, fixture_settings())
}

fn fixture_settings() -> SplitSetupSettings {
    SplitSetupSettings {
        enabled: false,
        accounts: vec![],
        daily_request_limit: 100,
        setup: None,
        default_backend: SecretsBackend::File,
        credential_state: SplitCredentialState::Missing,
        available_accounts: vec![
            SplitAccount {
                account_id: 1,
                address: "reader@example.test".into(),
            },
            SplitAccount {
                account_id: 2,
                address: "用戶e\u{301}@example.test".into(),
            },
        ],
    }
}

fn configured(mode: SplitSetupMode, settings: SplitSetupSettings) -> JevSetupScreen {
    let mut screen = JevSetupScreen::for_test(SetupWizard::new(
        mode,
        ConfigRevision::from_bytes(b"fixture"),
    ));
    let begin = screen.start();
    screen.apply(SetupEvent::Response {
        id: begin[0].id,
        reply: SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: settings,
        }),
    });
    screen
}

fn connected() -> JevSetupScreen {
    let mut screen = screen();
    screen.handle_key(key(KeyCode::Char(' ')));
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    assert_eq!(screen.model().step(), SetupStep::Connect);
    screen
}

fn verification(screen: &mut JevSetupScreen) -> SetupEffect {
    screen.focus = Focus::Key;
    screen.paste(SECRET);
    screen.handle_key(key(KeyCode::Enter)).remove(0)
}

fn authenticated() -> JevSetupScreen {
    let mut screen = connected();
    let verify = verification(&mut screen);
    screen.apply(SetupEvent::Response {
        id: verify.id,
        reply: SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Authenticated,
        }),
    });
    assert!(screen.model.key_ready());
    screen
}

fn reviewed() -> JevSetupScreen {
    let mut screen = authenticated();
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    assert_eq!(screen.model.step(), SetupStep::Review);
    screen
}

#[test]
fn split_setup_ui_limit_recovers_from_blank_and_saves_unlimited() {
    let mut screen = reviewed();
    screen.handle_key(key(KeyCode::Tab));
    assert_eq!(screen.focus, Focus::Limit);
    assert_eq!(screen.limit_input.value(), "100");
    for _ in 0..3 {
        screen.handle_key(key(KeyCode::Backspace));
    }
    screen.handle_key(key(KeyCode::Enter));
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(screen.model.error(), Some(SetupFailure::InvalidLimit));
    assert_eq!(screen.focus, Focus::Limit);
    let rendered = snapshot(80, 24, |frame| {
        screen.render(frame, &Theme::default(), Icons::Ascii)
    });
    assert!(rendered.contains(SetupFailure::InvalidLimit.message()));

    screen.paste("unlimited");
    screen.handle_key(key(KeyCode::Enter));
    let effects = screen.handle_key(key(KeyCode::Enter));
    let [
        SetupEffect {
            request: SetupRequest::Commit(commit),
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("expected setup commit");
    };
    assert_eq!(commit.daily_request_limit, 0);
    let mut settings = fixture_settings();
    settings.daily_request_limit = commit.daily_request_limit;
    let reopened = configured(SplitSetupMode::Settings, settings);
    assert_eq!(reopened.limit_input.value(), "Unlimited");
}

#[test]
fn split_setup_ui_key_paste_is_masked_and_cleared_at_dispatch_and_disconnect() {
    let mut screen = connected();
    screen.focus = Focus::Key;
    screen.paste(SECRET);
    for icons in [Icons::Ascii, Icons::Unicode] {
        let rendered = snapshot(80, 24, |frame| {
            screen.render(frame, &Theme::default(), icons)
        });
        assert!(!rendered.contains(SECRET));
        assert!(!rendered.contains("synthetic-setup"));
    }
    let effect = screen.handle_key(key(KeyCode::Enter));
    assert_eq!(effect.len(), 1);
    assert!(screen.key_input.value().is_empty());
    assert!(!format!("{screen:?} {effect:?}").contains(SECRET));
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    screen.apply(SetupEvent::Disconnected);
    assert!(screen.key_input.value().is_empty());
}

#[test]
fn split_setup_ui_tiny_focus_traversal_reaches_primary_and_escape_cancels() {
    let mut screen = screen();
    screen.handle_key(key(KeyCode::Char(' ')));
    for _ in 0..6 {
        render_lines(8, 3, |frame| {
            screen.render(frame, &Theme::default(), Icons::Ascii)
        });
        if screen.focus == Focus::Primary {
            break;
        }
        screen.handle_key(key(KeyCode::Tab));
    }
    assert_eq!(screen.focus, Focus::Primary);
    screen.handle_key(key(KeyCode::Enter));
    assert_eq!(screen.model.step(), SetupStep::Connect);
    screen.handle_key(key(KeyCode::Esc));
    assert_eq!(screen.model.step(), SetupStep::Consent);
    let cancel = screen.handle_key(key(KeyCode::Esc));
    assert!(matches!(cancel[0].request, SetupRequest::Cancel(_)));
}

#[test]
fn split_setup_ui_degenerate_frames_keep_state_and_never_panic() {
    for (width, height) in [(0, 0), (0, 3), (1, 24), (80, 3), (2, 2), (1, 1)] {
        for icons in [Icons::Ascii, Icons::Unicode] {
            let screen = reviewed();
            render_lines(width, height, |frame| {
                screen.render(frame, &Theme::default(), icons)
            });
            assert_eq!(screen.model.step(), SetupStep::Review);
        }
    }
}

#[test]
fn split_setup_ui_snapshots_all_required_sizes_and_states() {
    for (name, screen) in snapshot_cases() {
        for (icon_name, icons) in [("ascii", Icons::Ascii), ("unicode", Icons::Unicode)] {
            for (width, height) in SIZES {
                let text = snapshot(width, height, |frame| {
                    screen.render(frame, &Theme::default(), icons)
                });
                assert!(!text.contains(SECRET));
                insta::assert_snapshot!(
                    format!("split_setup_{name}_{icon_name}_{width}x{height}"),
                    text
                );
            }
        }
    }
}

fn repair(credential_state: SplitCredentialState) -> JevSetupScreen {
    let mut settings = fixture_settings();
    settings.enabled = true;
    settings.accounts = vec!["reader@example.test".into()];
    settings.credential_state = credential_state;
    settings.setup = Some(SplitSetupRecord {
        setup_version: 1,
        consent_version: 1,
        credential_backend: SecretsBackend::File,
        credential_ref: CredentialRef::new(),
    });
    let mut screen = configured(SplitSetupMode::Repair, settings);
    assert_eq!(screen.model.step(), SetupStep::Consent);
    assert!(screen.model.draft().accounts.is_empty());
    screen.handle_key(key(KeyCode::Char(' ')));
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    assert_eq!(screen.model.step(), SetupStep::Connect);
    screen
}

fn saved(state: SplitApplyState) -> JevSetupScreen {
    let mut screen = reviewed();
    screen.focus = Focus::Primary;
    let commit = screen.handle_key(key(KeyCode::Enter));
    screen.apply(SetupEvent::Response {
        id: commit[0].id,
        reply: SetupReply::Committed(SplitSetupCommitResponse {
            revision: ConfigRevision::from_bytes(b"saved"),
            state,
        }),
    });
    screen
}

#[test]
fn split_setup_ui_pure_terminal_repair_reloads_before_key_entry_and_honors_escape() {
    for state in [
        SplitApplyState::RepairRequired,
        SplitApplyState::SetupRequired,
    ] {
        for close in [false, true] {
            let mut screen = reviewed();
            let commit = screen.handle_key(key(KeyCode::Enter));
            if close {
                assert!(screen.handle_key(key(KeyCode::Esc)).is_empty());
            }
            assert!(
                screen
                    .apply(SetupEvent::Response {
                        id: commit[0].id,
                        reply: SetupReply::Committed(SplitSetupCommitResponse {
                            revision: ConfigRevision::from_bytes(b"saved but needs repair"),
                            state,
                        }),
                    })
                    .is_empty()
            );
            assert!(!screen.model.completed());
            assert!(!screen.model.key_ready());
            if close {
                assert_eq!(screen.model.step(), SetupStep::Closed);
                assert_eq!(screen.take_navigation(), Some(SetupNavigation::Read));
                continue;
            }
            assert_eq!(screen.focus, Focus::Retry);
            let rendered = snapshot(120, 40, |frame| {
                screen.render(frame, &Theme::default(), Icons::Ascii)
            });
            assert!(rendered.contains("Settings saved."));
            screen.focus = Focus::Key;
            screen.paste(SECRET);
            assert!(screen.key_input.value().is_empty());
            assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
            screen.focus = Focus::Retry;
            let reload = screen.handle_key(key(KeyCode::Enter));
            assert!(matches!(reload[0].request, SetupRequest::Reload(_)));
        }
    }
}

fn snapshot_cases() -> Vec<(&'static str, JevSetupScreen)> {
    let mut loading = JevSetupScreen::for_test(SetupWizard::new(
        SplitSetupMode::Initial,
        ConfigRevision::from_bytes(b"fixture"),
    ));
    loading.start();
    let mut empty = fixture_settings();
    empty.available_accounts.clear();
    let mut masked = connected();
    masked.focus = Focus::Key;
    masked.paste(SECRET);
    let mut busy = connected();
    verification(&mut busy);
    let mut error = connected();
    let verify = verification(&mut error);
    error.apply(SetupEvent::Response {
        id: verify.id,
        reply: SetupReply::Failed(SetupFailure::Unavailable),
    });
    let mut disconnected = connected();
    disconnected.apply(SetupEvent::Disconnected);
    let mut unknown = reviewed();
    unknown.handle_key(key(KeyCode::Enter));
    unknown.apply(SetupEvent::Disconnected);
    vec![
        ("loading", loading),
        ("empty", configured(SplitSetupMode::Initial, empty)),
        ("consent", screen()),
        ("connect", masked),
        ("review", reviewed()),
        ("busy", busy),
        ("error", error),
        ("disconnected", disconnected),
        ("repair_reuse", repair(SplitCredentialState::Ready)),
        ("repair_missing", repair(SplitCredentialState::Missing)),
        ("commit_unknown", unknown),
        ("done", saved(SplitApplyState::Applied)),
        ("pending", saved(SplitApplyState::SavedPendingReconcile)),
    ]
}

#[test]
fn split_setup_ui_stale_reply_preserves_new_key_and_busy_cancel_works() {
    let mut screen = connected();
    let verify = verification(&mut screen);
    screen.apply(SetupEvent::Response {
        id: verify.id,
        reply: SetupReply::Failed(SetupFailure::Unavailable),
    });
    screen.focus = Focus::Key;
    screen.paste(SECRET);
    screen.apply(SetupEvent::Response {
        id: verify.id,
        reply: SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Authenticated,
        }),
    });
    assert_eq!(screen.key_input.value(), SECRET);
    assert!(!screen.model.key_ready());
    screen.handle_key(key(KeyCode::Enter));
    screen.focus = Focus::Cancel;
    let cancel = screen.handle_key(key(KeyCode::Enter));
    assert!(matches!(cancel[0].request, SetupRequest::Cancel(_)));
    assert!(screen.key_input.value().is_empty());
}

#[test]
fn split_setup_ui_interrupted_save_can_escape_without_false_success() {
    for (width, height) in [(1, 3), (8, 3), (40, 10), (60, 18)] {
        let mut screen = reviewed();
        screen.handle_key(key(KeyCode::Enter));
        screen.apply(SetupEvent::Disconnected);
        render_lines(width, height, |frame| {
            screen.render(frame, &Theme::default(), Icons::Ascii)
        });
        assert_eq!(screen.model.error(), Some(SetupFailure::CommitUnknown));
        screen.handle_key(key(KeyCode::Esc));
        assert_eq!(screen.model.step(), SetupStep::Closed);
        assert_eq!(screen.take_navigation(), Some(SetupNavigation::Read));
        assert!(!screen.model.completed());
    }
}

#[test]
fn split_setup_ui_pending_reconcile_only_offers_reading() {
    let screen = saved(SplitApplyState::SavedPendingReconcile);
    assert_eq!(screen.controls(), [Focus::Read]);
    let rendered = snapshot(90, 24, |frame| {
        screen.render(frame, &Theme::default(), Icons::Ascii)
    });
    assert!(rendered.contains("Rail is preparing your split inboxes."));
    assert!(rendered.contains("You can read mail now."));
    assert!(!rendered.contains("Split inboxes are ready"));
    assert!(!rendered.contains("Create a split"));
}

#[test]
fn split_setup_ui_account_controls_escape_terminal_and_bidi_sequences() {
    let mut settings = fixture_settings();
    settings.available_accounts[0].address = "reader\u{1b}[31m\u{202e}@example.test".into();
    let screen = configured(SplitSetupMode::Initial, settings);
    for icons in [Icons::Ascii, Icons::Unicode] {
        let rendered = snapshot(160, 48, |frame| {
            screen.render(frame, &Theme::default(), icons)
        });
        assert!(rendered.contains("\\u{1b}[31m\\u{202e}"));
        assert!(!rendered.contains('\u{1b}'));
        assert!(!rendered.contains('\u{202e}'));
    }
}

#[test]
fn split_setup_ui_all_themes_preserve_normal_and_compact_focus() {
    use crate::tui::theme::{
        choice::{ColorDepth, ThemeChoice},
        scheme::schemes,
    };
    use ratatui::style::{Color, Style};

    let high_contrast = Theme {
        selected: Style::new().fg(Color::Yellow).bg(Color::Blue),
        ..Theme::default()
    };
    let themes = [
        ("Default", Theme::default()),
        ("High contrast", high_contrast),
    ]
    .into_iter()
    .chain(schemes().iter().map(|scheme| {
        (
            scheme.name,
            Theme::from_choice(
                ThemeChoice {
                    scheme: Some(scheme),
                    ..ThemeChoice::default()
                },
                ColorDepth::TrueColor,
            ),
        )
    }));
    let mut key_screen = connected();
    key_screen.paste(SECRET);
    assert!(
        key_screen.key_input.value() == SECRET,
        "synthetic key precondition is populated"
    );
    let screens = [screen(), key_screen, reviewed()];
    assert_eq!(screens[0].focus, Focus::Account(0));
    assert_eq!(screens[1].focus, Focus::Key);
    assert_eq!(screens[2].focus, Focus::Primary);
    for (name, theme) in themes {
        for screen in &screens {
            for icons in [Icons::Ascii, Icons::Unicode] {
                for size in [(120, 40), (60, 18), (40, 10)] {
                    assert_theme_focus(screen, &theme, name, icons, size);
                }
            }
        }
    }
}

fn assert_theme_focus(
    screen: &JevSetupScreen,
    theme: &Theme,
    name: &str,
    icons: Icons,
    (width, height): (u16, u16),
) {
    use ratatui::{Terminal, backend::TestBackend};

    let marker = if icons == Icons::Ascii { ">" } else { "›" };
    let context = format!("{name}: {:?}, {icons:?}, {width}x{height}", screen.focus);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| screen.render(frame, theme, icons))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
    assert!(!rendered.contains(SECRET), "{context}");
    assert!(!rendered.contains("synthetic-setup"), "{context}");
    if screen.focus == Focus::Key {
        let mask = if icons == Icons::Ascii {
            "***"
        } else {
            "•••"
        };
        assert!(rendered.contains(mask), "missing masked input: {context}");
    }
    let focused = buffer
        .content
        .iter()
        .find(|cell| cell.symbol() == marker)
        .unwrap_or_else(|| panic!("missing focus marker: {context}"));
    assert_eq!(Some(focused.fg), theme.selected.fg, "{context}");
    assert_eq!(Some(focused.bg), theme.selected.bg, "{context}");
}

#[test]
fn split_setup_ui_compact_scroll_reads_disclosure_and_tab_restores_visible_focus() {
    let mut screen = reviewed();
    render_lines(40, 10, |frame| {
        screen.render(frame, &Theme::default(), Icons::Ascii)
    });
    screen.handle_key(key(KeyCode::PageUp));
    assert!(screen.manual_scroll.get());
    screen.handle_key(key(KeyCode::Tab));
    assert!(!screen.manual_scroll.get());
    let rendered = snapshot(40, 10, |frame| {
        screen.render(frame, &Theme::default(), Icons::Ascii)
    });
    assert!(rendered.lines().any(|line| line.starts_with("> ")));
    screen.handle_key(key(KeyCode::Esc));
    assert_eq!(screen.model.step(), SetupStep::Connect);
}

#[test]
fn split_setup_ui_literal_paste_filters_controls_and_preserves_field_keys() {
    for keys in [FieldKeys::Basic, FieldKeys::Readline, FieldKeys::Vi] {
        let mut screen = connected();
        screen.set_field_keys(keys);
        screen.focus = Focus::Key;
        if keys == FieldKeys::Vi {
            screen.handle_key(key(KeyCode::Esc));
            assert_eq!(screen.model.step(), SetupStep::Connect);
        }
        screen.paste(&format!("\0\r\n\t{SECRET}\u{1b}\u{3}\u{7f}\u{85}"));
        assert!(
            screen.key_input.value() == SECRET,
            "pasted key excludes control characters"
        );
        if keys == FieldKeys::Vi {
            screen.handle_key(key(KeyCode::Esc));
            assert!(screen.key_input.value() == SECRET, "escape keeps the key");
            assert_eq!(screen.model.step(), SetupStep::Connect);
        }
        screen.handle_key(key(KeyCode::Esc));
        assert_eq!(screen.model.step(), SetupStep::Consent);
        assert!(screen.key_input.value().is_empty());
    }
}

#[test]
fn split_setup_ui_control_only_paste_preserves_verified_reference() {
    for keys in [FieldKeys::Basic, FieldKeys::Readline, FieldKeys::Vi] {
        let mut screen = authenticated();
        screen.set_field_keys(keys);
        screen.focus = Focus::Key;
        if keys == FieldKeys::Vi {
            screen.handle_key(key(KeyCode::Esc));
        }
        screen.paste("\0\r\n\t\u{1b}\u{3}\u{7f}\u{85}");
        assert!(screen.key_input.value().is_empty());
        assert!(screen.model.key_ready());
        assert!(screen.model.busy().is_none());
        assert!(screen.input_warning.is_none());
        screen.handle_key(key(KeyCode::Esc));
        assert_eq!(screen.model.step(), SetupStep::Consent);
        assert!(!screen.model.key_ready());
    }
}

#[test]
fn split_setup_ui_filtered_paste_enforces_the_utf8_key_byte_limit() {
    for keys in [FieldKeys::Basic, FieldKeys::Readline, FieldKeys::Vi] {
        let mut screen = connected();
        screen.set_field_keys(keys);
        if keys == FieldKeys::Vi {
            screen.handle_key(key(KeyCode::Esc));
        }
        let key = "é".repeat(2048);
        screen.paste(&format!("\r\n{key}\u{1b}\u{3}"));
        assert_eq!(screen.key_input.value().len(), 4096);
        assert!(!screen.key_input.value().chars().any(char::is_control));
        assert!(screen.input_warning.is_none());
        screen.paste("x");
        assert!(screen.key_input.value().is_empty());
        assert!(!screen.model.key_ready());
        assert_eq!(
            screen.input_warning,
            Some("API key must be at most 4096 bytes.")
        );
    }
}

#[test]
fn split_setup_ui_new_key_entry_requires_new_verification() {
    for edit in ["paste", "oversized", "keyboard"] {
        let mut screen = authenticated();
        screen.focus = Focus::Key;
        match edit {
            "paste" => screen.paste("replacement-synthetic-key"),
            "oversized" => screen.paste(&"x".repeat(4097)),
            _ => {
                screen.handle_key(key(KeyCode::Char('x')));
            }
        }
        assert!(!screen.model.key_ready(), "{edit} invalidates readiness");
        screen.handle_key(key(KeyCode::Backspace));
        assert!(
            !screen.model.key_ready(),
            "deleting keeps verification required"
        );
        screen.focus = Focus::Primary;
        assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
        assert_eq!(screen.model.step(), SetupStep::Connect);
    }
}

#[test]
fn split_setup_ui_return_to_consent_requires_verification_again() {
    let mut screen = authenticated();
    screen.focus = Focus::Key;
    screen.handle_key(key(KeyCode::Esc));
    assert_eq!(screen.model.step(), SetupStep::Consent);
    assert!(!screen.model.key_ready());
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    assert_eq!(screen.model.step(), SetupStep::Connect);
}

#[test]
fn split_setup_ui_expanding_after_compact_shows_the_full_review() {
    let screen = reviewed();
    snapshot(40, 10, |frame| {
        screen.render(frame, &Theme::default(), Icons::Ascii)
    });
    let expanded = snapshot(150, 40, |frame| {
        screen.render(frame, &Theme::default(), Icons::Unicode)
    });
    assert!(expanded.contains("SELECTED ACCOUNTS"));
    assert!(expanded.contains("reader@example.test"));
    assert!(!expanded.contains("PINNED MODEL"));
    assert!(expanded.contains("Enable split inboxes"));
    let compact = snapshot(40, 10, |frame| {
        screen.render(frame, &Theme::default(), Icons::Ascii)
    });
    assert!(compact.contains("Esc back"));
}

// Pure screen/DTO boundary checks. Real DaemonClient/handler acceptance is separate.
#[test]
fn split_setup_ui_pure_begin_reload_use_current_revision_without_implicit_consent() {
    let initial = ConfigRevision::from_bytes(b"before edit");
    let mut screen =
        JevSetupScreen::for_test(SetupWizard::new(SplitSetupMode::Initial, initial.clone()));
    let begin = screen.start();
    let SetupRequest::Begin(request) = &begin[0].request else {
        panic!("expected initial session request")
    };
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({"expected_revision": initial, "mode": "initial"})
    );
    screen.apply(SetupEvent::Response {
        id: begin[0].id,
        reply: SetupReply::Failed(SetupFailure::Conflict),
    });
    screen.focus = Focus::Retry;
    let reload = screen.handle_key(key(KeyCode::Enter));
    let SetupRequest::Reload(request) = &reload[0].request else {
        panic!("expected revision reload")
    };
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({"accounts": null})
    );
    let current = ConfigRevision::from_bytes(b"after edit");
    let reopened = screen.apply(SetupEvent::Response {
        id: reload[0].id,
        reply: SetupReply::Revision(current.clone()),
    });
    let SetupRequest::Begin(request) = &reopened[0].request else {
        panic!("expected session request with fresh revision")
    };
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({"expected_revision": current, "mode": "initial"})
    );
    assert!(screen.model.draft().accounts.is_empty());
    assert!(!screen.model.completed());
    assert_eq!(screen.model.busy(), Some(SetupBusy::Starting));
}

#[test]
fn split_setup_ui_pure_verify_and_commit_keep_session_and_wire_fields() {
    let mut screen = connected();
    let verify = verification(&mut screen);
    let SetupRequest::Verify(request) = &verify.request else {
        panic!("expected authentication-only request")
    };
    let session_id = request.session_id;
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({
            "session_id": session_id, "backend": "file", "api_key": SECRET
        })
    );
    let response = serde_json::from_value(serde_json::json!({
        "key_ready": true, "auth_status": "authenticated"
    }))
    .unwrap();
    let follow_up = screen.apply(SetupEvent::Response {
        id: verify.id,
        reply: SetupReply::Verified(response),
    });
    assert!(follow_up.is_empty());
    assert!(screen.key_input.value().is_empty());
    assert!(!screen.model.completed());
    screen.focus = Focus::Primary;
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    let commit = screen.handle_key(key(KeyCode::Enter));
    let SetupRequest::Commit(request) = &commit[0].request else {
        panic!("expected final commit")
    };
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({
            "session_id": session_id, "accounts": ["reader@example.test"],
            "daily_request_limit": 100,
            "consent_version": rail_core::splits::hosted_consent::PAYLOAD_VERSION,
            "enable": true,
            "expected_revision": ConfigRevision::from_bytes(b"fixture")
        })
    );
    assert!(screen.handle_key(key(KeyCode::Enter)).is_empty());
    assert!(!format!("{screen:?} {commit:?}").contains(SECRET));
}

#[test]
fn split_setup_ui_pure_reference_reuse_and_cancel_never_send_key_bytes() {
    let mut screen = repair(SplitCredentialState::Ready);
    screen.focus = Focus::Reuse;
    let reuse = screen.handle_key(key(KeyCode::Enter));
    let SetupRequest::Verify(request) = &reuse[0].request else {
        panic!("expected explicit reference reuse")
    };
    let session_id = request.session_id;
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({"session_id": session_id, "backend": "file", "api_key": null})
    );
    assert!(screen.key_input.value().is_empty());
    screen.focus = Focus::Cancel;
    let cancel = screen.handle_key(key(KeyCode::Enter));
    let SetupRequest::Cancel(request) = &cancel[0].request else {
        panic!("expected session cleanup only")
    };
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        serde_json::json!({"session_id": session_id})
    );
    let response = serde_json::from_value(serde_json::json!({
        "cancelled": true, "cleanup_warning": null
    }))
    .unwrap();
    screen.apply(SetupEvent::Response {
        id: cancel[0].id,
        reply: SetupReply::Cancelled(response),
    });
    screen.apply(SetupEvent::Response {
        id: reuse[0].id,
        reply: SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Reused,
        }),
    });
    assert_eq!(screen.model.step(), SetupStep::Closed);
    assert!(!screen.model.completed());
    assert!(!screen.model.key_ready());
}

#[test]
fn split_setup_ui_pure_retired_transport_error_preserves_new_sensitive_input() {
    let mut screen = connected();
    let old_verify = verification(&mut screen);
    screen.apply(SetupEvent::Response {
        id: old_verify.id,
        reply: SetupReply::Failed(SetupFailure::Unavailable),
    });
    screen.focus = Focus::Key;
    screen.paste(SECRET);
    screen.apply(SetupEvent::Response {
        id: old_verify.id,
        reply: SetupReply::Failed(SetupFailure::Disconnected),
    });
    assert_eq!(screen.key_input.value(), SECRET);
    assert_eq!(screen.model.step(), SetupStep::Connect);
    assert_eq!(screen.model.error(), None);
    screen.handle_key(key(KeyCode::Esc));
    assert!(screen.key_input.value().is_empty());
}
