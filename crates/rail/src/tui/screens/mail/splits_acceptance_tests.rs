//! Independent split-inbox acceptance checks, registered beneath `mail::tests`.
//! G0 checks drive the existing event loop and inspect rendered text. Bounded G1
//! checks exercise pure state with synthetic typed replies, not connected IPC.

use crossterm::event::KeyCode;
use rail_core::ops::splits::{
    SplitAuthStatus, SplitListResponse, SplitRoutePreviewResponse, SplitRulesListResponse,
    SplitSetupBeginResponse, SplitSetupMode, SplitSetupSettings, SplitSetupVerifyResponse,
};
use rail_core::splits::setup::{SetupEvent, SetupInput, SetupReply, SetupStep, SetupWizard};
use rail_core::splits::{
    ConfigRevision, ResolutionKind, ResolutionSource, RouteOutcome, RoutingSender, SetupSessionId,
    SplitResolution, SplitScope, SplitViewRevision, ThreadRef,
};

use super::{Fixture, fixture, press};
use crate::tui::data::splits_link::SplitReply;
use crate::tui::screen::Screen;
use crate::tui::screens::jev_setup::{Focus, JevSetupScreen};
use crate::tui::screens::mail::splits::SplitUi;
use crate::tui::test_util::{key, render_lines};
use crate::tui::theme::Theme;

fn drawn(fixture: &Fixture, width: u16, height: u16) -> String {
    render_lines(width, height, |frame| {
        fixture.screen.view(frame, &Theme::default());
    })
    .join("\n")
}

/// U01/P01: ordinary startup must neither show split rows nor open onboarding.
#[tokio::test]
async fn split_disabled_startup_preserves_the_mail_surface() {
    let fixture = fixture(2).await;
    for (width, height) in [(90, 24), (150, 40)] {
        let screen = drawn(&fixture, width, height);
        assert!(
            !screen.contains("SPLITS"),
            "P01 at {width}x{height}: {screen}"
        );
        assert!(
            !screen.contains("Set up split inboxes"),
            "P02: startup must not open setup at {width}x{height}"
        );
        assert!(
            screen.contains("All inboxes"),
            "ordinary Inbox stays reachable"
        );
    }
}

/// The real palette discloses the hosted transfer before the user chooses setup.
#[tokio::test]
async fn split_explicit_enable_is_reachable_through_the_palette() {
    let mut fixture = fixture(2).await;
    press(&mut fixture, KeyCode::Char(':')).await;
    for letter in "Enable split inboxes".chars() {
        press(&mut fixture, KeyCode::Char(letter)).await;
    }
    let palette = fixture.screen.modal.as_ref().expect("the palette opened");
    let [compact, large] = [(90, 24), (150, 40)].map(|(width, height)| {
        let screen = drawn(&fixture, width, height);
        assert!(screen.contains("Command palette"), "{screen}");
        assert!(
            screen.matches("Enable split inboxes").count() >= 2,
            "{screen}"
        );
        let rows = render_lines(width, height, |frame| {
            palette.render(frame, frame.area(), &Theme::default());
        });
        rows.iter()
            .filter_map(|row| row.split('│').nth(1))
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    });
    assert_eq!(compact, large, "the full disclosure fits at both sizes");
    insta::assert_snapshot!(compact, @r"
        :Enable split inboxes
        Split inboxes send the content of your email to TypeSafe, a
        third-party service, to be classified. It is off unless you turn it
        on.
        Enable split inboxes (off by default, email content to TypeSafe)
        ");
    for (width, height) in [(0, 0), (0, 3), (1, 1), (1, 3), (70, 3)] {
        let _ = drawn(&fixture, width, height);
    }
}

fn qa_split_listing() -> SplitListResponse {
    serde_json::from_value(serde_json::json!({
        "revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "view_revision":1,"rules_revision":1,"feature_state":"ready",
        "definitions":[{"id":"10000000-0000-4000-8000-000000000001",
            "name":"Billing","question":"Does this concern billing?"}],
        "counts":{"unsorted":3,"splits":{"10000000-0000-4000-8000-000000000001":1}},
        "service_status":{"pause_reason":null,"pending_count":2,
            "error_count":0,"requests_started_today":1,"daily_request_limit":100,
            "next_retry_at":null,"budget_reset_at":1800000000}
    }))
    .unwrap()
}

fn qa_route_ui() -> (SplitUi, SplitListResponse, ThreadRef) {
    let listing = qa_split_listing();
    let thread: ThreadRef = serde_json::from_value(serde_json::json!({
        "account_id":1,"account_address":"reader@example.test","thread_id":1,
        "remote_thread_id":"qa-thread","incarnation":"00000000-0000-4000-8000-000000000001"
    }))
    .unwrap();
    let rules = SplitRulesListResponse {
        revision: listing.revision.clone(),
        view_revision: listing.view_revision,
        rules_revision: listing.rules_revision,
        routing_sender: Some(RoutingSender {
            address: "sender@example.test".into(),
            domain: "example.test".into(),
        }),
        applicable_rules: vec![],
        question_versions: Default::default(),
        resolutions: Default::default(),
    };
    let mut ui = SplitUi::new(listing.clone(), rail_core::config::FieldKeys::Readline);
    assert!(ui.open_route(vec![thread.clone()], None, Some(rules)));
    ui.route_mut().unwrap().destination = Some(listing.definitions[0].id);
    ui.route_mut().unwrap().set_scope(SplitScope::Sender);
    (ui, listing, thread)
}

fn qa_preview_reply(listing: &SplitListResponse, thread: ThreadRef, view: i64) -> SplitReply {
    SplitReply::Preview(SplitRoutePreviewResponse {
        revision: listing.revision.clone(),
        view_revision: SplitViewRevision(view),
        rules_revision: listing.rules_revision,
        affected_conversations: 1,
        selected_outcomes: vec![RouteOutcome {
            thread,
            source_resolution: None,
            destination_resolution: Some(SplitResolution {
                kind: ResolutionKind::Included,
                source: ResolutionSource::Sender,
                probability: None,
                removal_safe: true,
            }),
            requested_effect_applied: true,
        }],
    })
}

#[test]
fn split_qa_g1_u04_known_newer_view_retires_cached_broad_preview() {
    let (mut ui, mut listing, thread) = qa_route_ui();
    let effect = ui.preview_route().unwrap();
    ui.finish(effect.ticket, Ok(qa_preview_reply(&listing, thread, 1)));
    assert!(
        ui.route().unwrap().preview.is_some(),
        "valid preview fixture"
    );
    listing.view_revision = SplitViewRevision(2);
    ui.refresh(listing);
    assert!(
        ui.submit_route().is_none(),
        "U04: a known newer membership view requires a fresh broad-rule count"
    );
}

#[test]
fn split_qa_g1_u04_late_older_preview_cannot_authorize_broad_route() {
    let (mut ui, mut listing, thread) = qa_route_ui();
    let effect = ui.preview_route().unwrap();
    let older = qa_preview_reply(&listing, thread, 1);
    listing.view_revision = SplitViewRevision(2);
    ui.refresh(listing);
    ui.finish(effect.ticket, Ok(older));
    assert!(
        ui.submit_route().is_none(),
        "U04: an in-flight preview older than the latest known view is stale"
    );
}

#[test]
fn split_qa_g1_u04_newer_preview_can_authorize_unchanged_rule_selection() {
    let (mut ui, mut listing, thread) = qa_route_ui();
    let effect = ui.preview_route().unwrap();
    listing.view_revision = SplitViewRevision(2);
    ui.refresh(listing.clone());
    ui.finish(effect.ticket, Ok(qa_preview_reply(&listing, thread, 3)));
    assert!(
        ui.submit_route().is_some(),
        "U04: newer consistent preview is valid without a manual-rule change"
    );
}

fn qa_setup_settings() -> SplitSetupSettings {
    serde_json::from_value(serde_json::json!({
        "enabled":false,"accounts":[],
        "daily_request_limit":100,"setup":null,"default_backend":"file",
        "credential_state":"missing",
        "available_accounts":[{"account_id":1,"address":"reader@example.test"}]
    }))
    .unwrap()
}

fn qa_setup_review_screen() -> JevSetupScreen {
    let mut screen = JevSetupScreen::for_test(SetupWizard::new(
        SplitSetupMode::Initial,
        ConfigRevision::from_bytes(b"qa-resize-fixture"),
    ));
    let begin = screen.start().remove(0);
    screen.apply(SetupEvent::Response {
        id: begin.id,
        reply: SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: qa_setup_settings(),
        }),
    });
    assert_eq!(screen.focus, Focus::Account(0));
    screen.handle_key(key(KeyCode::Char(' ')));
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    screen.focus = Focus::Key;
    screen.paste("qa-synthetic-key");
    let verify = screen.handle_key(key(KeyCode::Enter)).remove(0);
    screen.apply(SetupEvent::Response {
        id: verify.id,
        reply: SetupReply::Verified(SplitSetupVerifyResponse {
            key_ready: true,
            auth_status: SplitAuthStatus::Authenticated,
        }),
    });
    screen.focus = Focus::Primary;
    screen.handle_key(key(KeyCode::Enter));
    assert_eq!(screen.model().step(), SetupStep::Review);
    screen
}

#[test]
fn split_qa_g1_u07_expanding_setup_restores_visible_review_fields() {
    use rail_core::config::Icons;

    for icons in [Icons::Ascii, Icons::Unicode] {
        let screen = qa_setup_review_screen();
        let draw = |width, height| {
            render_lines(width, height, |frame| {
                screen.render(frame, &Theme::default(), icons);
            })
            .join("\n")
        };
        let initial = draw(150, 40);
        let _compact = draw(40, 10);
        let expanded = draw(150, 40);
        for required in [
            "SELECTED ACCOUNTS",
            "reader@example.test",
            "api.typesafe.ai",
            "REQUEST LIMIT PER UTC DAY",
            "Enable split inboxes",
        ] {
            assert!(initial.contains(required), "valid initial review fixture");
            assert!(
                expanded.contains(required),
                "U07: expanding must reveal {required} when the form fits: {expanded}"
            );
        }
    }
}

#[test]
fn split_qa_g1_u02_reopened_setup_rejects_retired_wizard_reply() {
    let wizard = || {
        SetupWizard::new(
            SplitSetupMode::Initial,
            ConfigRevision::from_bytes(b"qa-instance-fixture"),
        )
    };
    let mut retired = wizard();
    let older = retired.handle(SetupInput::Start).remove(0);
    retired.handle(SetupInput::Cancel);
    let mut current = wizard();
    let pending = current.handle(SetupInput::Start).remove(0);
    let begun = |id| SetupEvent::Response {
        id,
        reply: SetupReply::Begun(SplitSetupBeginResponse {
            session_id: SetupSessionId::new(),
            current_nonsecret_settings: qa_setup_settings(),
        }),
    };
    current.apply(begun(older.id));
    assert_eq!(
        current.step(),
        SetupStep::Loading,
        "U02: a retired wizard response cannot install its session in a reopened flow"
    );
    assert!(current.busy().is_some(), "current request stays pending");
    current.apply(begun(pending.id));
    assert_eq!(
        current.step(),
        SetupStep::Consent,
        "current reply is accepted"
    );
}
