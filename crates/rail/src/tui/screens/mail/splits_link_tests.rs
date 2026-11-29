//! Frozen wire contracts and client preflight failures, not connected daemon acceptance.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rail_core::daemon::Connector;
use rail_core::error::ErrorClass;
use rail_core::ops::{ErrorCode, OpError};
use rail_core::paths::Paths;
use serde_json::{Value, json};

use super::*;
use crate::tui::data::splits_link::{SplitEffect, split_error_code};

fn config_commands() -> Vec<SplitCommand> {
    let revision = listing().revision;
    vec![
        SplitCommand::Enable(SplitEnableRequest {
            enabled: false,
            expected_revision: revision.clone(),
        }),
        SplitCommand::Put(SplitPutRequest {
            create: true,
            definition: definition(3, "Receipts"),
            expected_revision: revision.clone(),
        }),
        SplitCommand::Delete(SplitDeleteRequest {
            split_id: id(1),
            expected_revision: revision.clone(),
        }),
        SplitCommand::Reorder(SplitReorderRequest {
            split_ids: vec![id(2), id(1)],
            expected_revision: revision,
        }),
    ]
}

fn route_request(source: Option<SplitId>, destination: Option<SplitId>) -> SplitRouteRequest {
    SplitRouteRequest {
        threads: vec![thread(1)],
        source_split_id: source,
        destination_split_id: destination,
        scope: SplitScope::Conversation,
        expected_rules_revision: RulesRevision(1),
        expected_revision: listing().revision,
    }
}

fn other_commands() -> Vec<SplitCommand> {
    let route = route_request(Some(id(1)), Some(id(2)));
    vec![
        SplitCommand::List(SplitListRequest::default()),
        SplitCommand::Preview(route.clone()),
        SplitCommand::Route(route),
        SplitCommand::Rules(SplitRulesListRequest {
            thread: thread(1),
            include_question_versions: true,
        }),
        SplitCommand::Reset(SplitRulesResetRequest {
            thread: thread(1),
            split_id: Some(id(1)),
            scope: SplitScope::Sender,
            expected_rules_revision: RulesRevision(1),
            expected_revision: listing().revision,
        }),
        SplitCommand::Undo(SplitUndoRequest {
            undo_token: UndoToken::new(),
        }),
        SplitCommand::Retry(SplitRetryRequest {
            thread: Some(thread(1)),
        }),
    ]
}

#[test]
fn split_prep_config_wire_calls_preserve_ids_revisions_and_full_order() {
    let commands = config_commands();
    for command in &commands {
        assert_eq!(
            command.params().unwrap()["expected_revision"],
            json!(listing().revision)
        );
    }
    let [enable, put, delete, reorder] = commands.as_slice() else {
        panic!("four config operations")
    };
    assert_eq!(enable.method(), "split.enable");
    assert_eq!(put.method(), "split.put");
    assert_eq!(delete.method(), "split.delete");
    assert_eq!(reorder.method(), "split.reorder");
    assert_eq!(enable.params().unwrap()["enabled"], false);
    let create = put.params().unwrap();
    assert_eq!(create["create"], true);
    assert_eq!(
        create["definition"],
        json!({
            "id": id(3),
            "name": "Receipts",
            "question": "Invoices and receipts",
            "filter": "",
            "enabled": true,
            "hide_empty": false,
            "remove_from_unsorted": true,
        })
    );
    assert_eq!(delete.params().unwrap()["split_id"], json!(id(1)));
    assert_eq!(
        reorder.params().unwrap()["split_ids"],
        json!([id(2), id(1)])
    );
}

#[test]
fn split_prep_config_wire_replies_retain_commit_state_and_identity() {
    let revision = ConfigRevision::from_bytes(b"committed config");
    let answer = json!({"revision": revision, "state": "saved_pending_reconcile"});
    let commands = config_commands();
    for command in [&commands[0], &commands[2], &commands[3]] {
        let (actual_revision, state) = match command.decode(answer.clone()).unwrap() {
            SplitReply::Enable(reply) => (reply.revision, reply.state),
            SplitReply::Delete(reply) => (reply.revision, reply.state),
            SplitReply::Reorder(reply) => (reply.revision, reply.state),
            _ => panic!("config reply"),
        };
        assert_eq!(actual_revision, revision);
        assert_eq!(state, SplitApplyState::SavedPendingReconcile);
    }
    let put = commands[1]
        .decode(json!({"revision": revision, "state": "applied", "definition": definition(3, "Receipts")}))
        .unwrap();
    let SplitReply::Put(reply) = put else {
        panic!("put reply")
    };
    assert_eq!(reply.definition.id, id(3));
    assert_eq!(reply.revision, revision);
    assert_eq!(reply.state, SplitApplyState::Applied);
}

#[test]
fn split_prep_add_move_remove_are_single_requests_without_a_mutable_unsorted_id() {
    for (source, destination) in [
        (None, Some(id(2))),
        (Some(id(1)), Some(id(2))),
        (Some(id(1)), None),
    ] {
        let command = SplitCommand::Route(route_request(source, destination));
        assert_eq!(command.method(), "split.route");
        let params = command.params().unwrap();
        assert_eq!(params["source_split_id"], json!(source));
        assert_eq!(params["destination_split_id"], json!(destination));
        assert_eq!(params["threads"], json!([thread(1)]));
        assert_eq!(params["scope"], "conversation");
        assert_eq!(params["expected_rules_revision"], 1);
        assert_eq!(params["expected_revision"], json!(listing().revision));
        assert_eq!(params.as_object().unwrap().len(), 6);
    }
}

#[test]
fn split_prep_route_reply_carries_exact_undo_token_and_current_outcomes() {
    let command = SplitCommand::Route(route_request(None, Some(id(1))));
    let token = UndoToken::new();
    let decoded = command
        .decode(json!({
            "view_revision": 42, "rules_revision": 7, "undo_token": token,
            "affected_conversations": 1, "selected_outcomes": [included_outcome()]
        }))
        .unwrap();
    let SplitReply::Route(reply) = decoded else {
        panic!("route reply")
    };
    assert_eq!(reply.undo_token, token);
    assert_eq!(reply.view_revision, SplitViewRevision(42));
    assert_eq!(reply.rules_revision, RulesRevision(7));
    assert_eq!(reply.selected_outcomes[0].thread, thread(1));
    assert!(reply.selected_outcomes[0].requested_effect_applied);
}

#[test]
fn split_prep_list_account_scope_distinguishes_all_empty_and_selected() {
    for accounts in [None, Some(vec![]), Some(vec![7, 2])] {
        let command = SplitCommand::List(SplitListRequest {
            accounts: accounts.clone(),
        });
        assert_eq!(command.params().unwrap(), json!({"accounts": accounts}));
        let SplitReply::List(reply) = command.decode(json!(listing())).unwrap() else {
            panic!("list reply")
        };
        assert_eq!(reply.counts.splits[&id(1)], Some(1));
        assert_eq!(reply.counts.splits[&id(2)], None);
    }
}

#[test]
fn split_prep_rules_reset_and_undo_preserve_subject_scope_and_token() {
    let reset = other_commands().remove(4);
    assert_eq!(reset.method(), "split.rules.reset");
    assert_eq!(
        reset.params().unwrap(),
        json!({
            "thread": thread(1), "split_id": id(1), "scope": "sender",
            "expected_rules_revision": 1, "expected_revision": listing().revision
        })
    );
    let token = UndoToken::new();
    let SplitReply::Reset(reply) = reset
        .decode(json!({
            "view_revision": 8, "rules_revision": 4, "undo_token": token
        }))
        .unwrap()
    else {
        panic!("reset reply")
    };
    assert_eq!(reply.undo_token, token);
    let undo = SplitCommand::Undo(SplitUndoRequest {
        undo_token: reply.undo_token,
    });
    assert_eq!(undo.method(), "split.undo");
    assert_eq!(undo.params().unwrap(), json!({"undo_token": token}));
    let SplitReply::Undo(reply) = undo
        .decode(json!({
            "view_revision": 9, "rules_revision": 5
        }))
        .unwrap()
    else {
        panic!("undo reply")
    };
    assert_eq!(reply.view_revision, SplitViewRevision(9));
    assert_eq!(reply.rules_revision, RulesRevision(5));
}

#[test]
fn split_prep_all_reply_decoders_reject_missing_or_unexpected_payloads() {
    for command in config_commands().into_iter().chain(other_commands()) {
        for payload in [
            Value::Null,
            json!({}),
            json!({"error": "private synthetic marker"}),
        ] {
            assert!(command.decode(payload).is_err(), "{}", command.method());
        }
    }
    let route = SplitCommand::Route(route_request(None, Some(id(1))));
    let preview = SplitCommand::Preview(route_request(None, Some(id(1))));
    let answer = json!({
        "view_revision": 2, "rules_revision": 2, "undo_token": UndoToken::new(),
        "affected_conversations": 1, "selected_outcomes": [included_outcome()]
    });
    assert!(route.decode(answer.clone()).is_ok());
    assert!(preview.decode(answer).is_err(), "a commit is not a preview");
}

#[test]
fn split_prep_only_exact_stable_error_details_reach_the_ui() {
    for code in [
        SplitErrorCode::InvalidDefinition,
        SplitErrorCode::Conflict,
        SplitErrorCode::NotFound,
        SplitErrorCode::SetupRequired,
        SplitErrorCode::CredentialUnavailable,
        SplitErrorCode::AuthFailed,
        SplitErrorCode::RateLimited,
        SplitErrorCode::BudgetPaused,
        SplitErrorCode::InvalidResponse,
        SplitErrorCode::InputLimited,
        SplitErrorCode::UndoConflict,
        SplitErrorCode::UndoExpired,
        SplitErrorCode::StorageFailed,
        SplitErrorCode::SchemaTooNew,
        SplitErrorCode::DamagedSchema,
        SplitErrorCode::SchemaInUse,
    ] {
        let detail = serde_json::to_value(code)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        let error = OpError::invalid_input("private synthetic message").with_detail(&detail);
        assert_eq!(split_error_code(&error), Some(code));
        for invalid in [
            format!("{detail} private marker"),
            format!(" {detail}"),
            format!("\"{detail}\""),
        ] {
            assert_eq!(split_error_code(&error.clone().with_detail(invalid)), None);
        }
    }
    let raw = OpError::new(ErrorCode::Daemon, ErrorClass::Transient, "conflict")
        .with_hint("undo_expired");
    assert_eq!(split_error_code(&raw), None);
    for code in [
        ErrorCode::Daemon,
        ErrorCode::Internal,
        ErrorCode::Network,
        ErrorCode::Timeout,
    ] {
        let uncertain = OpError::new(code, ErrorClass::Transient, "connection outcome unknown")
            .with_detail("conflict");
        assert_eq!(split_error_code(&uncertain), None, "{code:?}");
    }
}

#[tokio::test]
async fn split_prep_executor_preserves_ticket_and_returns_each_preflight_failure_once() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(temporary.path());
    let starts = Arc::new(AtomicUsize::new(0));
    let attempts = starts.clone();
    let expected = OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Transient,
        "synthetic start refused",
    );
    let failure = expected.clone();
    let connector = Connector::new(
        paths,
        Arc::new(move || {
            attempts.fetch_add(1, Ordering::SeqCst);
            Err(failure.clone())
        }),
    );
    for (index, command) in config_commands()
        .into_iter()
        .chain(other_commands())
        .enumerate()
    {
        let ticket = u64::try_from(index).unwrap() + 100;
        let effect = SplitEffect { ticket, command };
        let (actual_ticket, result) = effect.execute(&connector).await;
        assert_eq!(actual_ticket, ticket);
        assert_eq!(result.unwrap_err(), expected);
        assert_eq!(starts.load(Ordering::SeqCst), index + 1);
    }
}
