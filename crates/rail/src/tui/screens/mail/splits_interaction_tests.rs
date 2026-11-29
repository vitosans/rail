//! Focused asynchronous interaction regressions using the parent synthetic fixtures.

use super::*;
use crate::tui::screens::mail::splits::RouteFocus;

#[test]
fn split_u05_previous_dialog_reply_cannot_complete_the_reopened_dialog() {
    let mut old = ui();
    let old_effect = old.manage(ManageAction::Toggle).unwrap();
    assert!(old.key(key(KeyCode::Esc)).close);
    let mut new = ui();
    let current = new.manage(ManageAction::Toggle).unwrap();
    assert_ne!(old_effect.ticket, current.ticket);
    let stale = new.finish(old_effect.ticket, Err(SplitErrorCode::StorageFailed));
    assert!(stale.notice.is_none());
    assert!(new.error().is_none());
    assert!(
        new.manage(ManageAction::Toggle).is_none(),
        "new request remains busy"
    );
    new.finish(current.ticket, Err(SplitErrorCode::StorageFailed));
    assert!(new.manage(ManageAction::Toggle).is_some());
}

#[test]
fn split_u04_failed_preview_can_retry_without_changing_scope_or_destination() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(1));
    ui.route_mut().unwrap().set_scope(SplitScope::Sender);
    let preview = ui.preview_route().unwrap();
    ui.finish(preview.ticket, Err(SplitErrorCode::StorageFailed));
    ui.route_mut().unwrap().focus = RouteFocus::Submit;
    let rendered = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(rendered.contains("> Preview"));
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Preview(request) = effect.command else {
        panic!("retry preview")
    };
    assert_eq!(request.scope, SplitScope::Sender);
    assert_eq!(request.destination_split_id, Some(id(1)));
}

#[test]
fn split_u04_late_commit_does_not_regress_observed_revisions() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(1));
    let effect = ui.submit_route().unwrap();
    let mut newer = listing();
    newer.rules_revision = RulesRevision(5);
    newer.view_revision = SplitViewRevision(9);
    ui.refresh(newer);
    let answer = ui.finish(
        effect.ticket,
        Ok(SplitReply::Route(SplitRouteResponse {
            view_revision: SplitViewRevision(2),
            rules_revision: RulesRevision(2),
            undo_token: UndoToken::new(),
            affected_conversations: 1,
            selected_outcomes: vec![included_outcome()],
        })),
    );
    assert_eq!(ui.snapshot.rules_revision, RulesRevision(5));
    assert_eq!(ui.snapshot.view_revision, SplitViewRevision(9));
    let notice = answer.notice.unwrap();
    assert!(notice.undo_token.is_some());
    assert_eq!(
        notice.text,
        "Split choices saved. Refreshing the current result."
    );
}

#[test]
fn split_u04_preview_wire_boundary_is_read_only_and_decode_is_typed() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(1));
    let effect = ui.preview_route().unwrap();
    assert_eq!(effect.command.method(), "split.route.preview");
    let value = effect.command.params().unwrap();
    assert_eq!(
        value["destination_split_id"],
        serde_json::to_value(id(1)).unwrap()
    );
    assert!(value.get("undo_token").is_none());
    assert!(
        effect
            .command
            .decode(serde_json::json!({"undo_token":"bad"}))
            .is_err()
    );
    let reply = effect
        .command
        .decode(
            serde_json::to_value(SplitRoutePreviewResponse {
                revision: listing().revision,
                view_revision: SplitViewRevision(1),
                rules_revision: RulesRevision(1),
                affected_conversations: 1,
                selected_outcomes: vec![included_outcome()],
            })
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(reply, SplitReply::Preview(_)));
}

#[test]
fn split_u03_disable_reports_exact_identity_for_sidebar_fallback() {
    let mut ui = ui();
    let effect = ui.manage(ManageAction::Toggle).unwrap();
    ui.select(id(2));
    let mut disabled = definition(1, "Billing");
    disabled.enabled = false;
    let result = ui.finish(
        effect.ticket,
        Ok(SplitReply::Put(SplitPutResponse {
            revision: ConfigRevision::from_bytes(b"disabled"),
            definition: disabled,
            state: SplitApplyState::Applied,
        })),
    );
    assert_eq!(result.unavailable_split, Some(id(1)));
    assert_eq!(ui.selected_id(), Some(id(2)));
    assert!(result.refresh);
}

#[test]
fn split_u04_list_enable_rules_and_retry_have_distinct_typed_wire_boundaries() {
    let revision = listing().revision;
    let cases = [
        (
            SplitCommand::List(SplitListRequest::default()),
            "split.list",
            serde_json::to_value(listing()).unwrap(),
        ),
        (
            SplitCommand::Enable(SplitEnableRequest {
                enabled: false,
                expected_revision: revision.clone(),
            }),
            "split.enable",
            serde_json::to_value(SplitEnableResponse {
                revision,
                state: SplitApplyState::Applied,
            })
            .unwrap(),
        ),
        (
            SplitCommand::Rules(SplitRulesListRequest {
                thread: thread(1),
                include_question_versions: true,
            }),
            "split.rules.list",
            serde_json::to_value(rules()).unwrap(),
        ),
        (
            SplitCommand::Retry(SplitRetryRequest {
                thread: Some(thread(1)),
            }),
            "split.retry",
            serde_json::to_value(SplitRetryResponse {
                queued: 0,
                paused_reason: Some(SplitPauseReason::BudgetPaused),
            })
            .unwrap(),
        ),
    ];
    for (command, method, reply) in cases {
        assert_eq!(command.method(), method);
        assert!(command.params().unwrap().is_object());
        assert_typed_reply(method, command.decode(reply).unwrap());
    }
}

fn assert_typed_reply(method: &str, reply: SplitReply) {
    match (method, reply) {
        ("split.list", SplitReply::List(answer)) => assert_eq!(answer.definitions.len(), 2),
        ("split.enable", SplitReply::Enable(answer)) => {
            assert_eq!(answer.state, SplitApplyState::Applied)
        }
        ("split.rules.list", SplitReply::Rules(answer)) => {
            assert!(answer.routing_sender.is_some())
        }
        ("split.retry", SplitReply::Retry(answer)) => {
            assert_eq!(answer.queued, 0);
            assert_eq!(answer.paused_reason, Some(SplitPauseReason::BudgetPaused));
        }
        _ => panic!("typed reply must match the requested operation"),
    }
}
