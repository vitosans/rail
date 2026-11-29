//! Public adapter contracts; parent selection eligibility and IPC execution are separate.

use std::collections::BTreeMap;

use crossterm::event::KeyCode;
use rail_core::config::FieldKeys;
use rail_core::ops::splits::*;
use rail_core::splits::*;

use super::{PublicSplitAction, prepare_public_split_action};
use crate::tui::data::splits_link::{SplitCommand, SplitReply};
use crate::tui::screens::mail::splits::{Page, SplitUi, UiOutcome};
use crate::tui::test_util::key;

fn id(n: u8) -> SplitId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

fn listing() -> SplitListResponse {
    SplitListResponse {
        hosted_accounts: Vec::new(),
        revision: ConfigRevision::from_bytes(b"public adapter"),
        view_revision: SplitViewRevision(7),
        rules_revision: RulesRevision(3),
        feature_state: SplitFeatureState::Ready,
        definitions: [(1, "Billing"), (2, "Needs reply")]
            .map(|(n, name)| SplitDefinition {
                id: id(n),
                name: name.into(),
                question: "Conversations that need attention".into(),
                filter: String::new(),
                enabled: true,
                hide_empty: false,
                remove_from_unsorted: true,
                lower: 0.3,
                upper: 0.7,
            })
            .to_vec(),
        counts: SplitCounts {
            unsorted: Some(2),
            splits: BTreeMap::from([(id(1), Some(1)), (id(2), None)]),
        },
        service_status: SplitServiceStatus {
            pause_reason: None,
            model: "jev-1.14.0".into(),
            pending_count: 2,
            error_count: 0,
            requests_started_today: 1,
            daily_request_limit: 100,
            next_retry_at: None,
            budget_reset_at: 1_800_000_000,
        },
    }
}

fn thread(n: i64) -> ThreadRef {
    serde_json::from_value(serde_json::json!({
        "account_id": 1,
        "account_address": "reader@example.test",
        "thread_id": n,
        "remote_thread_id": format!("thread-{n}"),
        "incarnation": "00000000-0000-4000-8000-000000000099"
    }))
    .unwrap()
}

fn rules() -> SplitRulesListResponse {
    SplitRulesListResponse {
        revision: listing().revision,
        view_revision: SplitViewRevision(7),
        rules_revision: RulesRevision(3),
        routing_sender: Some(RoutingSender {
            address: "billing@example.test".into(),
            domain: "example.test".into(),
        }),
        applicable_rules: vec![],
        question_versions: Default::default(),
        resolutions: BTreeMap::new(),
    }
}

fn prepare(
    action: PublicSplitAction,
    threads: Vec<ThreadRef>,
    source: Option<SplitId>,
    rules: Option<SplitRulesListResponse>,
) -> Result<(Option<SplitUi>, UiOutcome), &'static str> {
    prepare_public_split_action(
        action,
        listing(),
        threads,
        source,
        rules,
        FieldKeys::Readline,
    )
}

fn dialog(result: Result<(Option<SplitUi>, UiOutcome), &'static str>) -> SplitUi {
    let (ui, outcome) = result.unwrap();
    assert!(outcome.effect.is_none());
    assert!(outcome.notice.is_none());
    assert!(!outcome.close && !outcome.refresh);
    assert_eq!(outcome.unavailable_split, None);
    ui.expect("action opens the existing dialog")
}

#[test]
fn split_public_move_preserves_exact_source_threads_and_default_scope() {
    for source in [None, Some(id(1))] {
        let selected = vec![thread(1)];
        let mut ui = dialog(prepare(
            PublicSplitAction::Move,
            selected.clone(),
            source,
            Some(rules()),
        ));
        assert_eq!(ui.page(), Page::Route);
        let route = ui.route_mut().unwrap();
        assert_eq!(route.source, source);
        assert_eq!(route.scope, SplitScope::Conversation);
        assert!(!route.remove_only);
        route.destination = Some(id(2));
        let SplitCommand::Route(request) = ui.submit_route().unwrap().command else {
            panic!("one atomic route request")
        };
        assert_eq!(request.threads, selected);
        assert_eq!(request.source_split_id, source);
        assert_eq!(request.destination_split_id, Some(id(2)));
        assert_eq!(request.scope, SplitScope::Conversation);
        assert_eq!(request.expected_revision, listing().revision);
        assert_eq!(request.expected_rules_revision, RulesRevision(3));
    }
}

#[test]
fn split_public_remove_is_an_exclude_only_for_the_named_source() {
    let mut ui = dialog(prepare(
        PublicSplitAction::Remove,
        vec![thread(1)],
        Some(id(1)),
        Some(rules()),
    ));
    let draft = ui.route().unwrap();
    assert!(draft.remove_only);
    assert_eq!(draft.scope, SplitScope::Conversation);
    assert_eq!(draft.destination, None);
    let SplitCommand::Route(request) = ui.submit_route().unwrap().command else {
        panic!("single remove route")
    };
    assert_eq!(request.source_split_id, Some(id(1)));
    assert_eq!(request.destination_split_id, None);
    assert_eq!(request.threads, vec![thread(1)]);
}

#[test]
fn split_public_bulk_keeps_all_hundred_threads_and_disables_broad_scope() {
    let selected = (1..=100).map(thread).collect::<Vec<_>>();
    for action in [PublicSplitAction::Move, PublicSplitAction::Remove] {
        let mut ui = dialog(prepare(
            action,
            selected.clone(),
            Some(id(1)),
            Some(rules()),
        ));
        let draft = ui.route_mut().unwrap();
        assert!(!draft.set_scope(SplitScope::Sender));
        assert!(!draft.set_scope(SplitScope::Domain));
        assert_eq!(draft.scope, SplitScope::Conversation);
        if action == PublicSplitAction::Move {
            draft.destination = Some(id(2));
        }
        let SplitCommand::Route(request) = ui.submit_route().unwrap().command else {
            panic!("one bulk operation")
        };
        assert_eq!(request.threads, selected);
    }
}

#[test]
fn split_public_selection_bounds_and_duplicates_are_rejected_without_an_effect() {
    for selected in [
        Vec::new(),
        (1..=101).map(thread).collect(),
        vec![thread(1), thread(1)],
    ] {
        for action in [PublicSplitAction::Move, PublicSplitAction::Remove] {
            assert!(prepare(action, selected.clone(), Some(id(1)), None).is_err());
        }
    }
    let mut conflicting = thread(1);
    conflicting.remote_thread_id = "another-remote-identity".into();
    assert!(
        prepare(
            PublicSplitAction::Move,
            vec![thread(1), conflicting],
            None,
            None,
        )
        .is_err()
    );
}

#[test]
fn split_public_actions_are_unavailable_when_disabled_or_setup_is_incomplete() {
    for state in [
        SplitFeatureState::Disabled,
        SplitFeatureState::SetupRequired,
    ] {
        for action in [
            PublicSplitAction::Move,
            PublicSplitAction::Remove,
            PublicSplitAction::Explain,
            PublicSplitAction::Reset,
            PublicSplitAction::Retry,
        ] {
            let mut snapshot = listing();
            snapshot.feature_state = state;
            assert!(
                prepare_public_split_action(
                    action,
                    snapshot,
                    vec![thread(1)],
                    Some(id(1)),
                    Some(rules()),
                    FieldKeys::Basic,
                )
                .is_err()
            );
        }
    }
}

#[test]
fn split_public_paused_snapshot_rejects_routing_writes() {
    for action in [
        PublicSplitAction::Move,
        PublicSplitAction::Remove,
        PublicSplitAction::Reset,
    ] {
        let mut snapshot = listing();
        snapshot.feature_state = SplitFeatureState::Paused;
        assert!(
            prepare_public_split_action(
                action,
                snapshot,
                vec![thread(1)],
                Some(id(1)),
                Some(rules()),
                FieldKeys::Basic,
            )
            .is_err()
        );
    }
}

#[test]
fn split_public_paused_explain_is_read_only_and_focuses_a_safe_action() {
    let mut snapshot = listing();
    snapshot.feature_state = SplitFeatureState::Paused;
    let mut ui = dialog(prepare_public_split_action(
        PublicSplitAction::Explain,
        snapshot,
        vec![thread(1)],
        None,
        Some(rules()),
        FieldKeys::Basic,
    ));
    assert_eq!(ui.page(), Page::Teach);
    assert!(ui.reset_rules(None, SplitScope::Conversation).is_none());
    let outcome = ui.key(key(KeyCode::Char('i')));
    assert!(outcome.effect.is_none() && outcome.notice.is_none());
    assert!(ui.key(key(KeyCode::Esc)).close);
}

#[test]
fn split_public_paused_retry_defers_truth_to_the_typed_daemon_reply() {
    let mut snapshot = listing();
    snapshot.feature_state = SplitFeatureState::Paused;
    let (ui, outcome) = prepare_public_split_action(
        PublicSplitAction::Retry,
        snapshot,
        vec![thread(1)],
        None,
        None,
        FieldKeys::Basic,
    )
    .unwrap();
    assert!(ui.is_none());
    assert!(outcome.notice.is_none());
    assert!(!outcome.refresh && !outcome.close);
    let SplitCommand::Retry(request) = outcome.effect.unwrap().command else {
        panic!("paused retry only requests the authoritative daemon result")
    };
    assert_eq!(request.thread, Some(thread(1)));
}

#[test]
fn split_public_rejects_missing_disabled_source_and_absent_destination() {
    assert!(prepare(PublicSplitAction::Remove, vec![thread(1)], None, None).is_err());
    for action in [PublicSplitAction::Move, PublicSplitAction::Remove] {
        assert!(prepare(action, vec![thread(1)], Some(id(9)), None).is_err());
        let mut snapshot = listing();
        snapshot.definitions[0].enabled = false;
        assert!(
            prepare_public_split_action(
                action,
                snapshot,
                vec![thread(1)],
                Some(id(1)),
                None,
                FieldKeys::Basic,
            )
            .is_err()
        );
    }
    let mut snapshot = listing();
    snapshot.definitions[1].enabled = false;
    assert!(
        prepare_public_split_action(
            PublicSplitAction::Move,
            snapshot,
            vec![thread(1)],
            Some(id(1)),
            None,
            FieldKeys::Basic,
        )
        .is_err()
    );
}

#[test]
fn split_public_rename_and_reorder_do_not_retarget_a_move() {
    let mut snapshot = listing();
    snapshot.definitions.reverse();
    snapshot.definitions[0].name = "Renamed destination".into();
    snapshot.revision = ConfigRevision::from_bytes(b"reordered renamed");
    let mut ui = dialog(prepare_public_split_action(
        PublicSplitAction::Move,
        snapshot.clone(),
        vec![thread(1)],
        Some(id(1)),
        None,
        FieldKeys::Vi,
    ));
    ui.route_mut().unwrap().destination = Some(id(2));
    let SplitCommand::Route(request) = ui.submit_route().unwrap().command else {
        panic!("stable identity route")
    };
    assert_eq!(request.source_split_id, Some(id(1)));
    assert_eq!(request.destination_split_id, Some(id(2)));
    assert_eq!(request.expected_revision, snapshot.revision);
}

#[test]
fn split_public_explain_and_reset_open_review_without_issuing_a_reset() {
    for action in [PublicSplitAction::Explain, PublicSplitAction::Reset] {
        let mut ui = dialog(prepare(action, vec![thread(1)], None, Some(rules())));
        if action == PublicSplitAction::Explain {
            assert_eq!(ui.page(), Page::Teach);
            assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
            assert!(ui.key(key(KeyCode::Char('r'))).effect.is_none());
        }
        assert_eq!(ui.page(), Page::Rules);
        let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
        let SplitCommand::Reset(request) = effect.command else {
            panic!("reset requires another deliberate action")
        };
        assert_eq!(request.thread, thread(1));
        assert_eq!(request.split_id, None);
        assert_eq!(request.scope, SplitScope::Conversation);
        assert_eq!(request.expected_revision, listing().revision);
        assert_eq!(request.expected_rules_revision, RulesRevision(3));
        assert!(prepare(action, vec![thread(1)], None, None).is_err());
    }
}

#[test]
fn split_public_rules_must_match_the_current_config_rules_and_known_view() {
    let mut stale = [rules(), rules(), rules()];
    stale[0].revision = ConfigRevision::from_bytes(b"old config");
    stale[1].rules_revision = RulesRevision(2);
    stale[2].view_revision = SplitViewRevision(6);
    for response in stale {
        for action in [
            PublicSplitAction::Move,
            PublicSplitAction::Remove,
            PublicSplitAction::Explain,
            PublicSplitAction::Reset,
        ] {
            assert!(prepare(action, vec![thread(1)], Some(id(1)), Some(response.clone())).is_err());
        }
    }
}

#[test]
fn split_public_missing_anchor_keeps_corrections_conversation_only() {
    let mut no_anchor = rules();
    no_anchor.routing_sender = None;
    for response in [None, Some(no_anchor)] {
        let mut ui = dialog(prepare(
            PublicSplitAction::Move,
            vec![thread(1)],
            None,
            response,
        ));
        let route = ui.route_mut().unwrap();
        assert_eq!(route.scope, SplitScope::Conversation);
        assert!(!route.set_scope(SplitScope::Sender));
        assert!(!route.set_scope(SplitScope::Domain));
    }
}

#[test]
fn split_public_explain_reset_and_retry_reject_bulk_selections() {
    for action in [
        PublicSplitAction::Explain,
        PublicSplitAction::Reset,
        PublicSplitAction::Retry,
    ] {
        assert!(prepare(action, vec![thread(1), thread(2)], None, Some(rules())).is_err());
    }
}

#[test]
fn split_public_retry_returns_one_selected_effect_without_a_dialog_or_success_notice() {
    let mut tickets = Vec::new();
    for _ in 0..2 {
        let (ui, outcome) = prepare(PublicSplitAction::Retry, vec![thread(1)], None, None).unwrap();
        assert!(ui.is_none());
        assert!(outcome.notice.is_none());
        assert!(!outcome.refresh && !outcome.close);
        assert_eq!(outcome.unavailable_split, None);
        let effect = outcome.effect.unwrap();
        tickets.push(effect.ticket);
        let SplitCommand::Retry(request) = effect.command else {
            panic!("typed selected-conversation retry")
        };
        assert_eq!(request.thread, Some(thread(1)));
    }
    assert_ne!(tickets[0], tickets[1]);
}

#[test]
fn split_public_dialog_keeps_the_authoritative_undo_token_and_refresh_outcome() {
    let mut ui = dialog(prepare(
        PublicSplitAction::Move,
        vec![thread(1)],
        None,
        None,
    ));
    ui.route_mut().unwrap().destination = Some(id(2));
    let effect = ui.submit_route().unwrap();
    let token = UndoToken::new();
    let outcome = ui.finish(
        effect.ticket,
        Ok(SplitReply::Route(SplitRouteResponse {
            view_revision: SplitViewRevision(8),
            rules_revision: RulesRevision(4),
            undo_token: token,
            affected_conversations: 1,
            selected_outcomes: vec![RouteOutcome {
                thread: thread(1),
                source_resolution: None,
                destination_resolution: Some(SplitResolution {
                    kind: ResolutionKind::Included,
                    source: ResolutionSource::Conversation,
                    probability: None,
                    removal_safe: true,
                }),
                requested_effect_applied: true,
            }],
        })),
    );
    assert!(outcome.refresh);
    assert!(outcome.effect.is_none());
    assert_eq!(outcome.notice.unwrap().undo_token, Some(token));
}
