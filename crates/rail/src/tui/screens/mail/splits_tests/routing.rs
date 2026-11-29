//! Route previews, scope, resets, and outcomes in the split dialog.

use super::*;
use crate::tui::screens::mail::splits::RouteFocus;

#[test]
fn split_u04_route_is_one_atomic_request_and_defaults_to_conversation() {
    let mut ui = ui();
    assert!(ui.open_route(vec![thread(1)], Some(id(1)), Some(rules())));
    ui.route_mut().unwrap().destination = Some(id(2));
    let effect = ui.submit_route().unwrap();
    let SplitCommand::Route(request) = effect.command else {
        panic!("route required")
    };
    assert_eq!(request.source_split_id, Some(id(1)));
    assert_eq!(request.destination_split_id, Some(id(2)));
    assert_eq!(request.scope, SplitScope::Conversation);
    assert_eq!(request.threads, vec![thread(1)]);
}

#[test]
fn split_u04_unsorted_add_has_no_synthetic_source_and_remove_has_no_destination() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(2));
    let SplitCommand::Route(add) = ui.submit_route().unwrap().command else {
        panic!()
    };
    assert!(add.source_split_id.is_none());
    let mut ui = self::ui();
    ui.open_remove(vec![thread(1)], id(1), Some(rules()));
    let SplitCommand::Route(remove) = ui.submit_route().unwrap().command else {
        panic!()
    };
    assert!(remove.destination_split_id.is_none());
}

#[test]
fn split_u04_bulk_and_missing_anchor_cannot_widen_scope() {
    let mut ui = ui();
    ui.open_route(vec![thread(1), thread(2)], None, Some(rules()));
    assert!(!ui.route_mut().unwrap().set_scope(SplitScope::Sender));
    assert_eq!(ui.route().unwrap().scope, SplitScope::Conversation);
    let mut ui = self::ui();
    ui.open_route(vec![thread(1)], None, None);
    assert!(!ui.route_mut().unwrap().set_scope(SplitScope::Domain));
}

#[test]
fn split_u04_broad_scope_requires_matching_preview_and_truthful_outcome() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], Some(id(1)), Some(rules()));
    let route = ui.route_mut().unwrap();
    route.destination = Some(id(2));
    assert!(route.set_scope(SplitScope::Sender));
    assert!(ui.submit_route().is_none());
    let preview = ui.preview_route().unwrap();
    let outcome = RouteOutcome {
        thread: thread(1),
        source_resolution: None,
        destination_resolution: Some(SplitResolution {
            kind: ResolutionKind::Excluded,
            source: ResolutionSource::Conversation,
            probability: None,
            removal_safe: false,
        }),
        requested_effect_applied: false,
    };
    ui.finish(
        preview.ticket,
        Ok(SplitReply::Preview(SplitRoutePreviewResponse {
            revision: listing().revision,
            view_revision: SplitViewRevision(2),
            rules_revision: RulesRevision(1),
            affected_conversations: 7,
            selected_outcomes: vec![outcome.clone()],
        })),
    );
    let effect = ui.submit_route().unwrap();
    let result = ui.finish(
        effect.ticket,
        Ok(SplitReply::Route(SplitRouteResponse {
            view_revision: SplitViewRevision(3),
            rules_revision: RulesRevision(2),
            undo_token: UndoToken::new(),
            affected_conversations: 7,
            selected_outcomes: vec![outcome],
        })),
    );
    let notice = result.notice.unwrap();
    assert_eq!(
        notice.text,
        "Rule saved. A conversation choice takes priority."
    );
    assert!(notice.undo_token.is_some());
    assert!(!notice.text.starts_with("Moved"));
}

#[test]
fn split_u04_changed_destination_invalidates_preview() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(1));
    ui.route_mut().unwrap().set_scope(SplitScope::Domain);
    let effect = ui.preview_route().unwrap();
    ui.route_mut().unwrap().destination = Some(id(2));
    ui.finish(
        effect.ticket,
        Ok(SplitReply::Preview(SplitRoutePreviewResponse {
            revision: listing().revision,
            view_revision: SplitViewRevision(1),
            rules_revision: RulesRevision(1),
            affected_conversations: 4,
            selected_outcomes: vec![included_outcome()],
        })),
    );
    assert!(ui.submit_route().is_none());
}

#[test]
fn split_u04_reset_names_scope_and_undo_is_an_effect_not_a_second_stack() {
    let mut ui = ui();
    ui.open_rules(thread(1), rules());
    let effect = ui.reset_rules(None, SplitScope::Conversation).unwrap();
    let SplitCommand::Reset(request) = effect.command else {
        panic!()
    };
    assert!(request.split_id.is_none());
    assert_eq!(request.scope, SplitScope::Conversation);
    ui.finish(effect.ticket, Err(SplitErrorCode::StorageFailed));
    let token = UndoToken::new();
    let effect = ui.undo(token).unwrap();
    let SplitCommand::Undo(request) = effect.command else {
        panic!()
    };
    assert_eq!(request.undo_token, token);
    let outcome = ui.finish(effect.ticket, Err(SplitErrorCode::UndoConflict));
    assert!(outcome.notice.is_none());
    assert!(ui.error().unwrap().contains("choices changed"));
}

#[test]
fn split_u04_error_keeps_route_selection_and_stale_ticket_cannot_clear_busy() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(2));
    let effect = ui.submit_route().unwrap();
    assert!(
        ui.finish(effect.ticket + 1, Err(SplitErrorCode::StorageFailed))
            .notice
            .is_none()
    );
    assert!(
        ui.submit_route().is_none(),
        "unrelated reply must not release busy"
    );
    ui.finish(effect.ticket, Err(SplitErrorCode::StorageFailed));
    assert_eq!(ui.route().unwrap().destination, Some(id(2)));
    assert_eq!(ui.route().unwrap().threads, vec![thread(1)]);
    assert!(ui.submit_route().is_some());
}

#[test]
fn split_u04_revision_refresh_invalidates_broad_preview() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], None, Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(1));
    ui.route_mut().unwrap().set_scope(SplitScope::Sender);
    let effect = ui.preview_route().unwrap();
    ui.finish(
        effect.ticket,
        Ok(SplitReply::Preview(SplitRoutePreviewResponse {
            revision: listing().revision,
            view_revision: SplitViewRevision(1),
            rules_revision: RulesRevision(1),
            affected_conversations: 2,
            selected_outcomes: vec![included_outcome()],
        })),
    );
    assert!(ui.route().unwrap().preview.is_some());
    let mut refreshed = listing();
    refreshed.rules_revision = RulesRevision(2);
    ui.refresh(refreshed);
    assert!(ui.submit_route().is_none());
}

#[test]
fn split_u04_rule_resets_suppress_broad_scopes_without_anchor() {
    let mut rules = rules();
    rules.routing_sender = None;
    rules.applicable_rules.push(ApplicableRule {
        split_id: id(1),
        scope: SplitScope::Sender,
        subject: "billing@example.test".into(),
        decision: RuleDecision::Include,
        revision: RuleRevision(1),
    });
    let mut ui = ui();
    ui.open_rules(thread(1), rules);
    let rendered = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(!rendered.contains("Clear sender choice"));
    ui.key(key(KeyCode::Tab));
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(matches!(ui.page(), Page::Manage));
}

#[test]
fn split_u04_preview_is_unsaved_and_names_the_actual_blocking_rule() {
    let mut ui = ui();
    ui.open_route(vec![thread(1)], Some(id(1)), Some(rules()));
    ui.route_mut().unwrap().destination = Some(id(2));
    ui.route_mut().unwrap().set_scope(SplitScope::Domain);
    let preview = ui.preview_route().unwrap();
    let mut outcome = included_outcome();
    outcome.requested_effect_applied = false;
    let excluded = |source| SplitResolution {
        kind: ResolutionKind::Excluded,
        source,
        probability: None,
        removal_safe: false,
    };
    outcome.source_resolution = Some(excluded(ResolutionSource::Conversation));
    outcome.destination_resolution = Some(excluded(ResolutionSource::Sender));
    ui.finish(
        preview.ticket,
        Ok(SplitReply::Preview(SplitRoutePreviewResponse {
            revision: listing().revision,
            view_revision: SplitViewRevision(1),
            rules_revision: RulesRevision(1),
            affected_conversations: 4,
            selected_outcomes: vec![outcome.clone()],
        })),
    );
    ui.route_mut().unwrap().focus = RouteFocus::Submit;
    let drawn = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(drawn.contains("A sender choice takes priority."));
    assert!(!drawn.contains("Rule saved"));
    let effect = ui.submit_route().unwrap();
    let result = ui.finish(
        effect.ticket,
        Ok(SplitReply::Route(SplitRouteResponse {
            view_revision: SplitViewRevision(2),
            rules_revision: RulesRevision(2),
            undo_token: UndoToken::new(),
            affected_conversations: 4,
            selected_outcomes: vec![outcome],
        })),
    );
    assert_eq!(
        result.notice.unwrap().text,
        "Rule saved. A sender choice takes priority."
    );
}

#[test]
fn split_u04_unready_feature_allows_explanation_but_no_rule_reset() {
    for state in [
        SplitFeatureState::Disabled,
        SplitFeatureState::Paused,
        SplitFeatureState::SetupRequired,
    ] {
        let mut listing = listing();
        listing.feature_state = state;
        let mut ui = SplitUi::new(listing, FieldKeys::Basic);
        ui.open_rules(thread(1), rules());
        assert!(ui.reset_rules(None, SplitScope::Conversation).is_none());
        let rendered = snapshot(90, 24, |frame| {
            ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
        });
        assert!(rendered.contains("Reset conversation choices (unavailable)"));
        assert!(rendered.contains("> Close"));
        ui.key(key(KeyCode::Tab));
        assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
        assert!(matches!(ui.page(), Page::Manage));
    }
}
