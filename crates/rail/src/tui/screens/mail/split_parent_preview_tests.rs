//! Real MailScreen key/reply dispatch with controlled typed answers at the job boundary.
//! The unchanged E01 journey remains the built-binary/daemon acceptance gate.

use rail_core::config::FieldKeys;
use rail_core::splits::{
    ConfigRevision, ResolutionKind, ResolutionSource, RouteOutcome, RoutingSender, RulesRevision,
    SplitDefinition, SplitId, SplitResolution, SplitScope, SplitViewRevision, ThreadRef, UndoToken,
};

use super::*;
use crate::tui::data::DaemonEvent;
use crate::tui::screens::mail::splits::RouteFocus;
use crate::tui::test_util::snapshot;
use crate::tui::theme::Theme;

#[path = "split_parent_refresh_failure_tests.rs"]
mod refresh_failure_tests;

fn id(n: u8) -> SplitId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

fn thread() -> ThreadRef {
    serde_json::from_value(serde_json::json!({
        "account_id": 1, "account_address": "w@example.com",
        "thread_id": 71, "remote_thread_id": "synthetic-71",
        "incarnation": "00000000-0000-4000-8000-000000000071"
    }))
    .unwrap()
}

pub(super) fn listing(mut value: SplitListResponse) -> SplitListResponse {
    value.revision = ConfigRevision::from_bytes(b"parent-preview");
    value.rules_revision = RulesRevision(1);
    value.view_revision = SplitViewRevision(1);
    value.feature_state = SplitFeatureState::Ready;
    value.definitions = [(1, "Billing"), (2, "Needs reply")]
        .map(|(n, name)| SplitDefinition {
            id: id(n),
            name: name.into(),
            question: "Synthetic routing question".into(),
            filter: String::new(),
            enabled: true,
            hide_empty: false,
            remove_from_unsorted: true,
            lower: 0.3,
            upper: 0.7,
        })
        .to_vec();
    value
}

fn rules(value: &SplitListResponse) -> SplitRulesListResponse {
    SplitRulesListResponse {
        revision: value.revision.clone(),
        view_revision: value.view_revision,
        rules_revision: value.rules_revision,
        routing_sender: Some(RoutingSender {
            address: "sender@example.test".into(),
            domain: "example.test".into(),
        }),
        applicable_rules: vec![],
        question_versions: Default::default(),
        resolutions: Default::default(),
    }
}

async fn mounted(scope: SplitScope) -> Fixture {
    let mut fixture = Fixture::new().await;
    let read = fixture.screen.read_split_snapshot();
    settle(&mut fixture.screen, read).await;
    let value = listing(fixture.screen.split.snapshot.clone().unwrap());
    fixture.screen.split.snapshot = Some(value.clone());
    fixture.screen.split.snapshot_current = true;
    fixture.screen.split.snapshot_due = false;
    fixture.screen.split.known_revision = value.view_revision.0;
    let mut ui = SplitUi::new(value.clone(), FieldKeys::Basic);
    assert!(ui.open_route(vec![thread()], Some(id(1)), Some(rules(&value))));
    let route = ui.route_mut().unwrap();
    route.destination = Some(id(2));
    assert!(route.set_scope(scope));
    route.focus = RouteFocus::Submit;
    fixture.screen.split.manager = Some((17, ui));
    fixture
}

fn manager_seq(screen: &MailScreen, write: bool) -> u64 {
    let pending: Vec<_> = screen
        .split
        .pending
        .iter()
        .filter_map(|(seq, pending)| match pending {
            Pending::Manage { action_seq, .. } => {
                assert_eq!(action_seq.is_some(), write, "only a commit reserves Undo");
                Some(*seq)
            }
            _ => None,
        })
        .collect();
    assert_eq!(pending.len(), 1, "one parent-dispatched manager request");
    pending[0]
}

fn start_preview(screen: &mut MailScreen, automatic: bool) -> u64 {
    let code = if automatic {
        let ui = &mut screen.split.manager.as_mut().unwrap().1;
        ui.route_mut().unwrap().focus = RouteFocus::Scope;
        KeyCode::Right
    } else {
        KeyCode::Enter
    };
    let effects = screen.update(Msg::Key(key(code)));
    assert_eq!(
        effects.len(),
        1,
        "the public key dispatches one Preview job"
    );
    drop(effects); // Hold transport execution; deliver the typed answer through the parent below.
    manager_seq(screen, false)
}

fn outcome(scope: SplitScope) -> RouteOutcome {
    let source = match scope {
        SplitScope::Conversation => ResolutionSource::Conversation,
        SplitScope::Sender => ResolutionSource::Sender,
        SplitScope::Domain => ResolutionSource::Domain,
    };
    RouteOutcome {
        thread: thread(),
        source_resolution: Some(SplitResolution {
            kind: ResolutionKind::Excluded,
            source,
            probability: None,
            removal_safe: true,
        }),
        destination_resolution: Some(SplitResolution {
            kind: ResolutionKind::Included,
            source,
            probability: None,
            removal_safe: true,
        }),
        requested_effect_applied: true,
    }
}

fn count(scope: SplitScope) -> u64 {
    if scope == SplitScope::Domain { 4 } else { 2 }
}

fn preview(scope: SplitScope) -> SplitRoutePreviewResponse {
    SplitRoutePreviewResponse {
        revision: ConfigRevision::from_bytes(b"parent-preview"),
        view_revision: SplitViewRevision(1),
        rules_revision: RulesRevision(1),
        affected_conversations: count(scope),
        selected_outcomes: vec![outcome(scope)],
    }
}

fn reply(screen: &mut MailScreen, seq: u64, result: Result<SplitReply, OpError>) -> Vec<Effect> {
    deliver(
        screen,
        vec![TaskResult::Mail(MailEvent::Split(Box::new(
            SplitEvent::Command { seq, result },
        )))],
    )
}

fn frame(screen: &MailScreen) -> String {
    snapshot(120, 40, |frame| screen.view(frame, &Theme::default()))
}

fn assert_ready(screen: &MailScreen, scope: SplitScope) {
    let ui = &screen.split.manager.as_ref().unwrap().1;
    let route = ui.route().unwrap();
    assert!(
        route.preview.is_some(),
        "parent must retain the accepted preview"
    );
    let (request, answer) = route.preview.as_ref().unwrap();
    assert_eq!(request.threads, vec![thread()]);
    assert_eq!(request.source_split_id, Some(id(1)));
    assert_eq!(request.destination_split_id, Some(id(2)));
    assert_eq!(request.scope, scope);
    assert_eq!(
        request.expected_revision,
        ConfigRevision::from_bytes(b"parent-preview")
    );
    assert_eq!(request.expected_rules_revision, RulesRevision(1));
    assert_eq!(answer.affected_conversations, count(scope));
    let drawn = frame(screen);
    assert!(
        drawn.contains(&format!(
            "Preview: {} conversations affected.",
            count(scope)
        )),
        "{drawn}"
    );
    assert!(!drawn.contains("Preview required"), "{drawn}");
    assert!(!drawn.contains("Saving or loading"), "{drawn}");
    assert!(!drawn.contains("Refreshing split choices"), "{drawn}");
    assert!(!drawn.contains("Move (unavailable)"), "{drawn}");
}

fn focus_submit(screen: &mut MailScreen) {
    for _ in 0..4 {
        let ui = &screen.split.manager.as_ref().unwrap().1;
        if ui.route().unwrap().focus == RouteFocus::Submit {
            return;
        }
        assert!(screen.update(Msg::Key(key(KeyCode::Tab))).is_empty());
    }
    panic!("public parent key path reaches Submit");
}

fn list_pending(screen: &MailScreen) -> bool {
    screen
        .split
        .pending
        .values()
        .any(|pending| matches!(pending, Pending::List { .. }))
}

async fn accepted_preview(scope: SplitScope, automatic: bool) {
    let initial = match (scope, automatic) {
        (SplitScope::Sender, true) => SplitScope::Conversation,
        (SplitScope::Domain, true) => SplitScope::Sender,
        _ => scope,
    };
    let mut fixture = mounted(initial).await;
    let seq = start_preview(&mut fixture.screen, automatic);
    let effects = reply(
        &mut fixture.screen,
        seq,
        Ok(SplitReply::Preview(preview(scope))),
    );
    assert_ready(&fixture.screen, scope);
    assert!(
        effects.is_empty(),
        "read-only Preview schedules no store refresh"
    );
    assert!(
        !list_pending(&fixture.screen),
        "Preview must not dispatch SplitList"
    );
    assert!(fixture.screen.split.snapshot_current);
    assert!(
        !fixture.screen.requery_pending,
        "Preview must not dirty store reads"
    );
    focus_submit(&mut fixture.screen);
    assert!(frame(&fixture.screen).contains("> Move"));
    let commit = fixture.screen.update(Msg::Key(key(KeyCode::Enter)));
    assert_eq!(
        commit.len(),
        1,
        "current preview permits exactly one commit"
    );
    drop(commit);
    manager_seq(&fixture.screen, true);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_automatic_sender_survives_reply() {
    accepted_preview(SplitScope::Sender, true).await;
}

#[tokio::test]
async fn split_parent_preview_explicit_sender_survives_reply() {
    accepted_preview(SplitScope::Sender, false).await;
}

#[tokio::test]
async fn split_parent_preview_automatic_domain_survives_reply() {
    accepted_preview(SplitScope::Domain, true).await;
}

#[tokio::test]
async fn split_parent_preview_explicit_domain_survives_reply() {
    accepted_preview(SplitScope::Domain, false).await;
}

#[tokio::test]
async fn split_parent_preview_changed_notice_rejects_held_answer() {
    let mut fixture = mounted(SplitScope::Sender).await;
    let seq = start_preview(&mut fixture.screen, false);
    drop(
        fixture
            .screen
            .on_daemon(DaemonEvent::SplitChanged(SplitChangedNotice {
                view_revision: SplitViewRevision(2),
            })),
    );
    drop(reply(
        &mut fixture.screen,
        seq,
        Ok(SplitReply::Preview(preview(SplitScope::Sender))),
    ));
    let ui = &mut fixture.screen.split.manager.as_mut().unwrap().1;
    assert!(ui.route().unwrap().preview.is_none());
    assert!(
        ui.submit_route().is_none(),
        "changed view still forbids stale commit"
    );
    assert!(!fixture.screen.split.snapshot_current);
    assert!(frame(&fixture.screen).contains("Refreshing split choices"));
    fixture.stop().await;
}

fn invalidate_reply(screen: &mut MailScreen, seq: u64, case: u8) -> SplitRoutePreviewResponse {
    let mut answer = preview(SplitScope::Sender);
    match case {
        0 | 1 => {
            let Pending::Manage {
                instance, ticket, ..
            } = screen.split.pending.get_mut(&seq).unwrap()
            else {
                panic!("parent owns the held Preview");
            };
            if case == 0 {
                *instance += 1;
            } else {
                *ticket += 1;
            }
        }
        2 => {
            let ui = &mut screen.split.manager.as_mut().unwrap().1;
            assert!(ui.route_mut().unwrap().set_scope(SplitScope::Domain));
        }
        3 => answer.revision = ConfigRevision::from_bytes(b"other-definition"),
        4 => answer.rules_revision = RulesRevision(2),
        5 => answer.view_revision = SplitViewRevision(0),
        6 => answer.selected_outcomes.clear(),
        _ => unreachable!(),
    }
    answer
}

#[tokio::test]
async fn split_parent_preview_rejects_mismatched_identity_request_and_revisions() {
    for case in 0..7 {
        let mut fixture = mounted(SplitScope::Sender).await;
        let seq = start_preview(&mut fixture.screen, false);
        let answer = invalidate_reply(&mut fixture.screen, seq, case);
        drop(reply(
            &mut fixture.screen,
            seq,
            Ok(SplitReply::Preview(answer)),
        ));
        let ui = &mut fixture.screen.split.manager.as_mut().unwrap().1;
        assert!(
            ui.route().unwrap().preview.is_none(),
            "invalid response case {case}"
        );
        assert!(
            ui.submit_route().is_none(),
            "invalid response case {case} cannot commit"
        );
        fixture.stop().await;
    }
}

fn undo_seq(screen: &MailScreen, expected: UndoToken) -> u64 {
    let requests: Vec<_> = screen
        .split
        .pending
        .iter()
        .filter_map(|(seq, pending)| {
            if let Pending::Undo { request, .. } = pending {
                assert_eq!(
                    request.token(),
                    expected,
                    "Undo uses the authoritative returned token"
                );
                Some(*seq)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(requests.len(), 1, "one exact Undo request");
    requests[0]
}

fn committed(token: UndoToken) -> SplitReply {
    SplitReply::Route(SplitRouteResponse {
        view_revision: SplitViewRevision(2),
        rules_revision: RulesRevision(2),
        undo_token: token,
        affected_conversations: 1,
        selected_outcomes: vec![outcome(SplitScope::Conversation)],
    })
}

fn finish_route_refresh(screen: &mut MailScreen) {
    for _ in 0..3 {
        drop(screen.refresh_split_snapshot());
        let seq = screen
            .split
            .pending
            .iter()
            .find_map(|(seq, pending)| matches!(pending, Pending::List { .. }).then_some(*seq));
        let Some(seq) = seq else {
            break;
        };
        let mut value = screen.split.snapshot.clone().unwrap();
        value.view_revision = SplitViewRevision(2);
        value.rules_revision = RulesRevision(2);
        drop(reply(screen, seq, Ok(SplitReply::List(value))));
    }
    assert!(
        !list_pending(screen),
        "preceding Route refresh is fully answered"
    );
    assert!(
        !screen.split.snapshot_due,
        "no coalesced Route refresh remains"
    );
    assert!(
        screen.split.snapshot_current,
        "Route snapshot is authoritative before Undo"
    );
}

#[tokio::test]
async fn split_parent_preview_fix_preserves_commit_refresh_and_authoritative_undo() {
    let mut fixture = mounted(SplitScope::Conversation).await;
    let commit = fixture.screen.update(Msg::Key(key(KeyCode::Enter)));
    assert_eq!(commit.len(), 1);
    drop(commit);
    let seq = manager_seq(&fixture.screen, true);
    let token = UndoToken::new();
    drop(reply(&mut fixture.screen, seq, Ok(committed(token))));
    assert!(
        list_pending(&fixture.screen),
        "committed write still refreshes SplitList"
    );
    assert!(!fixture.screen.split.snapshot_current);
    assert!(fixture.screen.status.notice().unwrap().contains("Undo"));
    finish_route_refresh(&mut fixture.screen);
    assert_undo_refreshes_committed_route(&mut fixture.screen, token);
    fixture.stop().await;
}

fn assert_undo_refreshes_committed_route(screen: &mut MailScreen, token: UndoToken) {
    let previous_list = screen.split.latest_list;
    let undo = screen.mail_action(Action::GlobalUndo).unwrap();
    assert_eq!(undo.len(), 1);
    drop(undo);
    let seq = undo_seq(screen, token);
    assert!(screen.mail_action(Action::GlobalUndo).unwrap().is_empty());
    let restored = SplitReply::Undo(SplitUndoResponse {
        view_revision: SplitViewRevision(3),
        rules_revision: RulesRevision(3),
    });
    drop(reply(screen, seq, Ok(restored)));
    assert!(
        list_pending(screen),
        "authoritative Undo still refreshes SplitList"
    );
    assert!(
        !screen.split.snapshot_current,
        "Undo invalidates the settled snapshot"
    );
    assert_ne!(
        screen.split.latest_list, previous_list,
        "Undo requests a new List"
    );
    assert_eq!(screen.status.notice(), Some("Split choices restored."));
    assert!(
        screen
            .split
            .pending
            .values()
            .all(|pending| !matches!(pending, Pending::Undo { .. }))
    );
}

#[tokio::test]
async fn split_parent_preview_conflict_still_requires_snapshot() {
    let mut fixture = mounted(SplitScope::Sender).await;
    let seq = start_preview(&mut fixture.screen, false);
    let error = OpError::invalid_input("synthetic conflict").with_detail("conflict");
    drop(reply(&mut fixture.screen, seq, Err(error)));
    assert!(
        list_pending(&fixture.screen),
        "conflict still dispatches a fresh SplitList"
    );
    assert!(!fixture.screen.split.snapshot_current);
    assert!(frame(&fixture.screen).contains("Refreshing split choices"));
    let ui = &mut fixture.screen.split.manager.as_mut().unwrap().1;
    assert!(ui.submit_route().is_none());
    fixture.stop().await;
}

async fn invalidated_preview(event: DaemonEvent) {
    let mut fixture = mounted(SplitScope::Sender).await;
    let seq = start_preview(&mut fixture.screen, false);
    drop(fixture.screen.on_daemon(event));
    drop(reply(
        &mut fixture.screen,
        seq,
        Ok(SplitReply::Preview(preview(SplitScope::Sender))),
    ));
    let ui = &mut fixture.screen.split.manager.as_mut().unwrap().1;
    assert!(ui.route().unwrap().preview.is_none());
    assert!(
        ui.submit_route().is_none(),
        "invalidated snapshots still fence commit"
    );
    assert!(!fixture.screen.split.snapshot_current);
    assert!(frame(&fixture.screen).contains("Refreshing split choices"));
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_ready_status_notice_still_requires_snapshot() {
    invalidated_preview(DaemonEvent::SplitStatus(SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count: 1,
        error_count: 0,
        next_retry_at: None,
    }))
    .await;
}

fn accept_status_listing(screen: &mut MailScreen) -> SplitStatusNotice {
    let mut value = screen.split.snapshot.clone().unwrap();
    value.service_status.pending_count = 2;
    value.service_status.error_count = 0;
    value.service_status.next_retry_at = Some(90);
    let effects = screen.read_split_snapshot();
    assert_eq!(effects.len(), 1, "the parent dispatches a fresh List");
    drop(effects);
    let seq = screen.split.latest_list;
    drop(reply(screen, seq, Ok(SplitReply::List(value))));
    assert!(screen.split.snapshot_current);
    assert!(!screen.split.snapshot_due);
    assert!(!list_pending(screen));
    SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count: 2,
        error_count: 0,
        next_retry_at: Some(90),
    }
}

async fn matching_snapshot_status(after_preview: bool) {
    let mut fixture = mounted(SplitScope::Domain).await;
    let old = SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count: 3,
        error_count: 0,
        next_retry_at: Some(80),
    };
    drop(fixture.screen.on_daemon(DaemonEvent::SplitStatus(old)));
    let notice = accept_status_listing(&mut fixture.screen);
    let seq = start_preview(&mut fixture.screen, false);
    if after_preview {
        drop(reply(
            &mut fixture.screen,
            seq,
            Ok(SplitReply::Preview(preview(SplitScope::Domain))),
        ));
        assert_ready(&fixture.screen, SplitScope::Domain);
        focus_submit(&mut fixture.screen);
    }
    assert!(
        fixture
            .screen
            .on_daemon(DaemonEvent::SplitStatus(notice))
            .is_empty()
    );
    assert!(fixture.screen.split.snapshot_current);
    assert!(!fixture.screen.split.snapshot_due);
    assert!(!list_pending(&fixture.screen));
    if !after_preview {
        drop(reply(
            &mut fixture.screen,
            seq,
            Ok(SplitReply::Preview(preview(SplitScope::Domain))),
        ));
    }
    assert_ready(&fixture.screen, SplitScope::Domain);
    assert_status_surfaces(&fixture.screen);
    focus_submit(&mut fixture.screen);
    commit_status_preview_once(&mut fixture.screen);
    fixture.stop().await;
}

fn commit_status_preview_once(screen: &mut MailScreen) {
    let effects = screen.update(Msg::Key(key(KeyCode::Enter)));
    assert_eq!(effects.len(), 1, "one explicit Enter dispatches one Route");
    drop(effects);
    manager_seq(screen, true);
    assert!(screen.update(Msg::Key(key(KeyCode::Enter))).is_empty());
}

fn assert_status_surfaces(screen: &MailScreen) {
    use rail_core::config::Icons;

    let ui = &screen.split.manager.as_ref().unwrap().1;
    for icons in [Icons::Unicode, Icons::Ascii] {
        for (width, height) in [
            (90, 24),
            (150, 40),
            (120, 40),
            (40, 10),
            (0, 3),
            (1, 3),
            (3, 3),
            (1, 1),
        ] {
            let drawn = snapshot(width, height, |frame| {
                ui.view(frame, frame.area(), &Theme::default(), icons);
            });
            if width >= 40 {
                assert!(
                    drawn.contains("Preview: 4 conversations affected."),
                    "{drawn}"
                );
                assert!(!drawn.contains("Preview required"), "{drawn}");
                assert!(!drawn.contains("Move (unavailable)"), "{drawn}");
            }
        }
    }
}

#[tokio::test]
async fn split_parent_preview_snapshot_status_preserves_pending_preview() {
    matching_snapshot_status(false).await;
}

#[tokio::test]
async fn split_parent_preview_snapshot_status_preserves_confirmable_preview() {
    matching_snapshot_status(true).await;
}

#[tokio::test]
async fn split_parent_preview_snapshot_status_rejects_changed_fields() {
    for field in 0..4 {
        let mut fixture = mounted(SplitScope::Domain).await;
        let mut notice = accept_status_listing(&mut fixture.screen);
        let seq = start_preview(&mut fixture.screen, false);
        drop(reply(
            &mut fixture.screen,
            seq,
            Ok(SplitReply::Preview(preview(SplitScope::Domain))),
        ));
        match field {
            0 => notice.state = SplitFeatureState::Paused,
            1 => notice.pending_count += 1,
            2 => notice.error_count += 1,
            _ => notice.next_retry_at = Some(91),
        }
        drop(fixture.screen.on_daemon(DaemonEvent::SplitStatus(notice)));
        assert!(!fixture.screen.split.snapshot_current);
        assert!(fixture.screen.split.snapshot_due);
        let ui = &mut fixture.screen.split.manager.as_mut().unwrap().1;
        assert!(ui.route().unwrap().preview.is_none());
        assert!(
            ui.submit_route().is_none(),
            "changed status still fences Route"
        );
        assert!(
            fixture
                .screen
                .update(Msg::Key(key(KeyCode::Enter)))
                .is_empty()
        );
        assert!(fixture.screen.split.pending.is_empty());
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_parent_preview_snapshot_status_ignores_rejected_list() {
    let mut fixture = mounted(SplitScope::Domain).await;
    let notice = accept_status_listing(&mut fixture.screen);
    let mut stale = fixture.screen.split.snapshot.clone().unwrap();
    stale.view_revision = SplitViewRevision(0);
    stale.service_status.pending_count = 99;
    drop(fixture.screen.read_split_snapshot());
    let seq = fixture.screen.split.latest_list;
    drop(reply(&mut fixture.screen, seq, Ok(SplitReply::List(stale))));
    assert_eq!(
        fixture.screen.split.last_status,
        Some((
            notice.state,
            notice.pending_count,
            notice.error_count,
            notice.next_retry_at,
        )),
        "an older List cannot replace the accepted status"
    );
    assert!(!fixture.screen.split.snapshot_current);
    assert!(fixture.screen.split.snapshot_due);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_disconnect_retires_held_answer() {
    invalidated_preview(DaemonEvent::Lost(OpError::internal("synthetic disconnect"))).await;
}

#[tokio::test]
async fn split_parent_preview_delayed_notice_uses_the_authoritative_view_revision() {
    delayed_notice(2).await;
    delayed_notice(3).await;
}

async fn delayed_notice(notice_revision: i64) {
    let mut fixture = mounted(SplitScope::Domain).await;
    let screen = &mut fixture.screen;
    accept_status_listing(screen);
    let seq = start_preview(screen, false);
    let mut answer = preview(SplitScope::Domain);
    answer.view_revision = SplitViewRevision(2);
    drop(reply(screen, seq, Ok(SplitReply::Preview(answer))));
    assert_ready(screen, SplitScope::Domain);
    assert_eq!(screen.split.known_revision, 1);
    assert!(screen.update(Msg::Key(key(KeyCode::Tab))).is_empty());
    let notice = SplitChangedNotice {
        view_revision: SplitViewRevision(notice_revision),
    };
    drop(screen.on_daemon(DaemonEvent::SplitChanged(notice)));
    assert_eq!(screen.split.known_revision, notice_revision);
    assert!(!screen.split.snapshot_current && screen.split.snapshot_due);
    let ui = &mut screen.split.manager.as_mut().unwrap().1;
    assert_eq!(ui.route().unwrap().preview.is_some(), notice_revision == 2);
    assert!(ui.submit_route().is_none());
    assert!(screen.split.pending.is_empty(), "no Route is dispatched");
    let read = screen.read_split_snapshot();
    assert_eq!(read.len(), 1, "delayed notice still requires the full List");
    drop(read);
    assert!(list_pending(screen));
    let mut value = screen.split.snapshot.clone().unwrap();
    value.view_revision = SplitViewRevision(notice_revision);
    let seq = screen.split.latest_list;
    drop(reply(screen, seq, Ok(SplitReply::List(value))));
    assert!(screen.split.snapshot_current && !screen.split.snapshot_due);
    focus_submit(screen);
    if notice_revision > 2 {
        assert!(frame(screen).contains("> Preview"));
        let seq = start_preview(screen, false);
        let mut answer = preview(SplitScope::Domain);
        answer.view_revision = SplitViewRevision(notice_revision);
        drop(reply(screen, seq, Ok(SplitReply::Preview(answer))));
    }
    assert_ready(screen, SplitScope::Domain);
    commit_status_preview_once(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_fix_preserves_reset_refresh_and_authoritative_undo() {
    let mut fixture = mounted(SplitScope::Conversation).await;
    let value = fixture.screen.split.snapshot.clone().unwrap();
    let ui = &mut fixture.screen.split.manager.as_mut().unwrap().1;
    ui.open_rules(thread(), rules(&value));
    let effect = ui
        .reset_rules(Some(id(2)), SplitScope::Conversation)
        .unwrap();
    let jobs = fixture.screen.split_manager_outcome(
        17,
        UiOutcome {
            effect: Some(effect),
            ..UiOutcome::default()
        },
    );
    assert_eq!(jobs.len(), 1);
    drop(jobs);
    let seq = manager_seq(&fixture.screen, true);
    let token = UndoToken::new();
    let answer = SplitReply::Reset(SplitRulesResetResponse {
        view_revision: SplitViewRevision(2),
        rules_revision: RulesRevision(2),
        undo_token: token,
    });
    drop(reply(&mut fixture.screen, seq, Ok(answer)));
    assert!(
        list_pending(&fixture.screen),
        "committed Reset still refreshes SplitList"
    );
    assert!(!fixture.screen.split.snapshot_current);
    let undo = fixture.screen.mail_action(Action::GlobalUndo).unwrap();
    assert_eq!(undo.len(), 1);
    drop(undo);
    undo_seq(&fixture.screen, token);
    fixture.stop().await;
}
