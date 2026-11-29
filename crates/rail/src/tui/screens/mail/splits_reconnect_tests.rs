//! Preparation coverage of UI correlation only; real daemon/event wiring is separate.

use super::*;

fn preview(view: i64) -> SplitReply {
    SplitReply::Preview(SplitRoutePreviewResponse {
        revision: listing().revision,
        view_revision: SplitViewRevision(view),
        rules_revision: RulesRevision(1),
        affected_conversations: 1,
        selected_outcomes: vec![included_outcome()],
    })
}

fn broad_route() -> SplitUi {
    let mut ui = ui();
    assert!(ui.open_route(vec![thread(1)], None, Some(rules())));
    ui.route_mut().unwrap().destination = Some(id(1));
    ui.route_mut().unwrap().set_scope(SplitScope::Sender);
    ui
}

#[test]
fn split_prep_changed_notice_retires_preview_before_list_refresh() {
    let mut ui = broad_route();
    let first = ui.preview_route().unwrap();
    ui.finish(first.ticket, Ok(preview(1)));
    assert!(ui.route().unwrap().preview.is_some());
    let changed = ui.observe_changed(SplitViewRevision(2));
    assert!(changed.refresh);
    assert!(changed.effect.is_none());
    assert!(changed.notice.is_none());
    assert!(ui.route().unwrap().preview.is_none());
    assert!(ui.submit_route().is_none());
    assert!(!ui.observe_changed(SplitViewRevision(1)).refresh);
    assert!(!ui.observe_changed(SplitViewRevision(2)).refresh);
}

#[test]
fn split_prep_changed_notice_rejects_older_inflight_preview() {
    let mut ui = broad_route();
    let pending = ui.preview_route().unwrap();
    assert!(ui.observe_changed(SplitViewRevision(9)).refresh);
    ui.finish(pending.ticket, Ok(preview(8)));
    assert!(ui.route().unwrap().preview.is_none());
    assert!(ui.submit_route().is_none());
    let fresh = ui.preview_route().unwrap();
    ui.finish(fresh.ticket, Ok(preview(9)));
    assert!(ui.submit_route().is_some());
}

#[test]
fn split_prep_disconnect_retires_save_and_preserves_draft_until_fresh_list() {
    let mut ui = ui();
    ui.manage(ManageAction::Edit);
    ui.editor_mut().unwrap().set(EditorField::Name, "Receipts");
    let pending = ui.save_editor().unwrap();
    let lost = ui.connection_lost();
    assert!(lost.refresh);
    assert!(lost.notice.is_none());
    assert!(lost.effect.is_none());
    assert_eq!(ui.editor().unwrap().name.value(), "Receipts");
    assert!(ui.save_editor().is_none());
    let late = ui.finish(
        pending.ticket,
        Ok(SplitReply::Put(SplitPutResponse {
            revision: ConfigRevision::from_bytes(b"unobserved commit"),
            definition: definition(1, "Receipts"),
            state: SplitApplyState::Applied,
        })),
    );
    assert!(late.notice.is_none());
    assert_eq!(ui.page(), Page::Editor);
    let mut fresh = listing();
    fresh.revision = ConfigRevision::from_bytes(b"reconnected");
    ui.refresh(fresh.clone());
    let retry = ui.save_editor().unwrap();
    assert_ne!(retry.ticket, pending.ticket);
    let SplitCommand::Put(request) = retry.command else {
        panic!("editor save")
    };
    assert_eq!(request.definition.id, id(1));
    assert_eq!(request.definition.name, "Receipts");
    assert_eq!(request.expected_revision, fresh.revision);
}

#[test]
fn split_prep_disconnect_keeps_route_but_requires_new_preview() {
    let mut ui = broad_route();
    let old = ui.preview_route().unwrap();
    ui.finish(old.ticket, Ok(preview(1)));
    let lost = ui.connection_lost();
    assert!(lost.refresh);
    assert_eq!(ui.page(), Page::Route);
    assert_eq!(ui.route().unwrap().destination, Some(id(1)));
    assert_eq!(ui.route().unwrap().scope, SplitScope::Sender);
    assert!(ui.route().unwrap().preview.is_none());
    assert!(ui.preview_route().is_none());
    ui.refresh(listing());
    assert!(ui.submit_route().is_none());
    let fresh = ui.preview_route().unwrap();
    assert_ne!(fresh.ticket, old.ticket);
    ui.finish(fresh.ticket, Ok(preview(1)));
    assert!(ui.submit_route().is_some());
}

#[test]
fn split_prep_failed_route_keeps_selection_and_never_emits_undo() {
    for error in [
        SplitErrorCode::Conflict,
        SplitErrorCode::NotFound,
        SplitErrorCode::StorageFailed,
        SplitErrorCode::InvalidResponse,
    ] {
        let mut ui = ui();
        assert!(ui.open_route(vec![thread(1)], Some(id(1)), Some(rules())));
        ui.route_mut().unwrap().destination = Some(id(2));
        let effect = ui.submit_route().unwrap();
        let result = ui.finish(effect.ticket, Err(error));
        assert!(result.notice.is_none(), "{error:?}");
        assert!(result.effect.is_none());
        assert_eq!(ui.page(), Page::Route);
        assert_eq!(ui.route().unwrap().destination, Some(id(2)));
        assert_eq!(ui.selected_id(), Some(id(1)));
        assert_eq!(ui.snapshot.rules_revision, RulesRevision(1));
    }
}

#[test]
fn split_prep_wrong_reply_kind_cannot_finish_a_save_or_lose_draft() {
    let mut ui = ui();
    ui.manage(ManageAction::Edit);
    ui.editor_mut().unwrap().set(EditorField::Name, "Receipts");
    let effect = ui.save_editor().unwrap();
    let result = ui.finish(
        effect.ticket,
        Ok(SplitReply::Undo(SplitUndoResponse {
            view_revision: SplitViewRevision(999),
            rules_revision: RulesRevision(999),
        })),
    );
    assert!(result.notice.is_none());
    assert_eq!(ui.snapshot.rules_revision, RulesRevision(1));
    assert_eq!(ui.page(), Page::Editor);
    assert_eq!(ui.editor().unwrap().name.value(), "Receipts");
    assert!(ui.error().is_some());
}

#[test]
fn split_prep_late_disable_reply_cannot_invalidate_a_reenabled_current_split() {
    let mut ui = ui();
    let pending = ui.manage(ManageAction::Toggle).unwrap();
    let mut newer = listing();
    newer.revision = ConfigRevision::from_bytes(b"re-enabled after the disable committed");
    newer.definitions[0].name = "Current name".into();
    ui.refresh(newer.clone());
    let mut disabled = definition(1, "Billing");
    disabled.enabled = false;
    let outcome = ui.finish(
        pending.ticket,
        Ok(SplitReply::Put(SplitPutResponse {
            revision: ConfigRevision::from_bytes(b"earlier disabled state"),
            definition: disabled,
            state: SplitApplyState::Applied,
        })),
    );
    assert_eq!(ui.snapshot.revision, newer.revision);
    assert!(ui.snapshot.definitions[0].enabled);
    assert_eq!(ui.snapshot.definitions[0].name, "Current name");
    assert_eq!(ui.selected_id(), Some(id(1)));
    assert_eq!(outcome.unavailable_split, None);
    assert!(outcome.refresh);
}

#[test]
fn split_prep_delete_reply_uses_current_availability_after_config_restore() {
    for restored in [false, true] {
        let mut ui = ui();
        ui.manage(ManageAction::Delete);
        ui.key(key(KeyCode::Tab));
        let pending = ui.key(key(KeyCode::Enter)).effect.unwrap();
        let restored_revision = ConfigRevision::from_bytes(b"config restored after delete");
        if restored {
            let mut newer = listing();
            newer.revision = restored_revision.clone();
            newer.definitions[0].name = "Restored split".into();
            ui.refresh(newer);
        }
        let outcome = ui.finish(
            pending.ticket,
            Ok(SplitReply::Delete(SplitDeleteResponse {
                revision: ConfigRevision::from_bytes(b"earlier delete commit"),
                state: SplitApplyState::Applied,
            })),
        );
        if restored {
            assert_eq!(ui.snapshot.revision, restored_revision);
            assert_eq!(ui.snapshot.definitions[0].name, "Restored split");
            assert!(ui.snapshot.definitions[0].enabled);
            assert_eq!(ui.selected_id(), Some(id(1)));
            assert_eq!(outcome.unavailable_split, None);
        } else {
            assert!(
                !ui.snapshot
                    .definitions
                    .iter()
                    .any(|split| split.id == id(1))
            );
            assert_eq!(ui.selected_id(), Some(id(2)));
            assert_eq!(outcome.unavailable_split, Some(id(1)));
        }
        assert!(outcome.refresh);
    }
}

#[test]
fn split_g3_u04_reset_revision_drift_reads_rules_before_another_explicit_reset() {
    for config_changed in [false, true] {
        let mut ui = ui();
        ui.open_rules(thread(1), rules());
        let mut current = listing();
        if config_changed {
            current.revision = ConfigRevision::from_bytes(b"changed definitions");
        } else {
            current.rules_revision = RulesRevision(2);
        }
        ui.refresh(current.clone());
        let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
        let SplitCommand::Rules(request) = &read.command else {
            panic!("stale rules require a read, never an automatically rebased reset")
        };
        assert_eq!(request.thread, thread(1));
        assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
        let mut reviewed = rules();
        reviewed.revision = current.revision.clone();
        reviewed.rules_revision = current.rules_revision;
        let outcome = ui.finish(read.ticket, Ok(SplitReply::Rules(reviewed)));
        assert!(outcome.effect.is_none());
        assert!(outcome.notice.is_none());
        assert_eq!(ui.page(), Page::Rules);
        assert!(ui.error().is_some_and(|text| text.contains("Review")));
        let reset = ui.key(key(KeyCode::Enter)).effect.unwrap();
        let SplitCommand::Reset(request) = reset.command else {
            panic!("another explicit action resets the freshly reviewed rules")
        };
        assert_eq!(request.thread, thread(1));
        assert_eq!(request.expected_revision, current.revision);
        assert_eq!(request.expected_rules_revision, current.rules_revision);
    }
}

#[test]
fn split_g3_u04_failed_rules_refresh_stays_read_only_on_retry() {
    let mut ui = ui();
    ui.open_rules(thread(1), rules());
    let mut current = listing();
    current.rules_revision = RulesRevision(2);
    ui.refresh(current);
    let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
    assert!(matches!(read.command, SplitCommand::Rules(_)));
    let outcome = ui.finish(read.ticket, Err(SplitErrorCode::StorageFailed));
    assert!(outcome.notice.is_none());
    assert_eq!(ui.page(), Page::Rules);
    assert!(ui.error().is_some());
    let retry = ui.key(key(KeyCode::Enter)).effect.unwrap();
    assert!(matches!(retry.command, SplitCommand::Rules(_)));
    assert_ne!(retry.ticket, read.ticket);
}

#[test]
fn split_g3_u04_rules_refresh_preserves_named_identity_or_focuses_close() {
    for removed in [false, true] {
        let mut shown = rules();
        shown.applicable_rules = [id(1), id(2)]
            .map(|split_id| ApplicableRule {
                split_id,
                scope: SplitScope::Conversation,
                subject: "thread-1".into(),
                decision: RuleDecision::Include,
                revision: RuleRevision(1),
            })
            .to_vec();
        let mut ui = ui();
        ui.open_rules(thread(1), shown.clone());
        ui.key(key(KeyCode::Down));
        ui.key(key(KeyCode::Down));
        let mut current = listing();
        current.rules_revision = RulesRevision(2);
        ui.refresh(current);
        let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
        assert!(matches!(read.command, SplitCommand::Rules(_)));
        shown.rules_revision = RulesRevision(2);
        shown.applicable_rules.reverse();
        if removed {
            shown.applicable_rules.retain(|rule| rule.split_id != id(2));
        }
        let reviewed = ui.finish(read.ticket, Ok(SplitReply::Rules(shown)));
        assert!(reviewed.effect.is_none() && reviewed.notice.is_none());
        let next = ui.key(key(KeyCode::Enter));
        if removed {
            assert!(next.effect.is_none());
            assert_eq!(ui.page(), Page::Manage);
        } else {
            let SplitCommand::Reset(request) = next.effect.unwrap().command else {
                panic!("the same named rule stays selected after a reorder")
            };
            assert_eq!(request.split_id, Some(id(2)));
            assert_eq!(request.scope, SplitScope::Conversation);
        }
    }
}

#[test]
fn split_g3_u05_snapshot_fence_retires_preview_without_inventing_a_revision() {
    let mut ui = broad_route();
    let first = ui.preview_route().unwrap();
    ui.finish(first.ticket, Ok(preview(1)));
    ui.require_snapshot();
    assert_eq!(ui.snapshot.view_revision, SplitViewRevision(1));
    assert!(ui.route().unwrap().preview.is_none());
    assert_eq!(ui.route().unwrap().destination, Some(id(1)));
    assert_eq!(ui.route().unwrap().scope, SplitScope::Sender);
    assert!(ui.preview_route().is_none());
    assert!(ui.submit_route().is_none());
    ui.refresh(listing());
    let fresh = ui.preview_route().unwrap();
    ui.finish(fresh.ticket, Ok(preview(1)));
    assert!(ui.submit_route().is_some());
}

#[test]
fn split_g3_u05_snapshot_fence_keeps_a_late_preview_blocked_until_refresh() {
    let mut ui = broad_route();
    let pending = ui.preview_route().unwrap();
    ui.require_snapshot();
    ui.finish(pending.ticket, Ok(preview(1)));
    assert!(ui.route().unwrap().preview.is_none());
    assert!(ui.submit_route().is_none());
    let mut current = listing();
    current.view_revision = SplitViewRevision(2);
    ui.refresh(current);
    assert!(ui.route().unwrap().preview.is_none());
    assert!(ui.submit_route().is_none());
    let fresh = ui.preview_route().unwrap();
    ui.finish(fresh.ticket, Ok(preview(2)));
    assert!(ui.submit_route().is_some());
}

#[test]
fn split_g3_u05_snapshot_fence_keeps_the_commit_reply_and_undo_token() {
    let mut ui = ui();
    assert!(ui.open_route(vec![thread(1)], None, None));
    ui.route_mut().unwrap().destination = Some(id(1));
    let pending = ui.submit_route().unwrap();
    let token = UndoToken::new();
    ui.require_snapshot();
    assert!(ui.submit_route().is_none());
    let result = ui.finish(
        pending.ticket,
        Ok(SplitReply::Route(SplitRouteResponse {
            view_revision: SplitViewRevision(2),
            rules_revision: RulesRevision(2),
            undo_token: token,
            affected_conversations: 1,
            selected_outcomes: vec![included_outcome()],
        })),
    );
    assert!(result.refresh);
    assert!(result.effect.is_none());
    let notice = result.notice.unwrap();
    assert_eq!(notice.undo_token, Some(token));
    assert_eq!(
        notice.text,
        "Split choices saved. Refreshing the current result."
    );
    assert!(ui.manage(ManageAction::Toggle).is_none());
    let mut current = listing();
    current.view_revision = SplitViewRevision(2);
    current.rules_revision = RulesRevision(2);
    ui.refresh(current);
    assert!(ui.manage(ManageAction::Toggle).is_some());
}

#[test]
fn split_g3_u05_snapshot_fence_keeps_the_draft_editable_before_refresh() {
    let mut ui = ui();
    ui.manage(ManageAction::Edit);
    ui.editor_mut().unwrap().set(EditorField::Name, "Receipts");
    ui.require_snapshot();
    assert!(ui.save_editor().is_none());
    ui.paste(" updated");
    assert_eq!(ui.editor().unwrap().name.value(), "Receipts updated");
    let mut current = listing();
    current.revision = ConfigRevision::from_bytes(b"fresh config");
    ui.refresh(current.clone());
    let SplitCommand::Put(request) = ui.save_editor().unwrap().command else {
        panic!("retained draft uses the freshly read config")
    };
    assert_eq!(request.definition.name, "Receipts updated");
    assert_eq!(request.expected_revision, current.revision);
}

#[test]
fn split_g3_u05_snapshot_fence_survives_a_late_nonconflict_error() {
    let mut ui = ui();
    assert!(ui.open_route(vec![thread(1)], Some(id(1)), None));
    ui.route_mut().unwrap().destination = Some(id(2));
    let pending = ui.submit_route().unwrap();
    ui.require_snapshot();
    let outcome = ui.finish(pending.ticket, Err(SplitErrorCode::StorageFailed));
    assert_eq!(
        ui.error(),
        Some("Could not save these choices. Your draft is kept. Try again.")
    );
    assert!(outcome.notice.is_none() && outcome.effect.is_none());
    assert!(
        outcome.refresh,
        "the failure cannot satisfy the required snapshot"
    );
    assert_eq!(ui.route().unwrap().source, Some(id(1)));
    assert_eq!(ui.route().unwrap().destination, Some(id(2)));
    assert!(ui.submit_route().is_none());
    assert!(ui.error().is_some());
    let mut current = listing();
    current.revision = ConfigRevision::from_bytes(b"authoritative config after failure");
    ui.refresh(current.clone());
    let retry = ui.submit_route().unwrap();
    let SplitCommand::Route(request) = retry.command else {
        panic!("explicit retry after the authoritative snapshot")
    };
    assert_ne!(retry.ticket, pending.ticket);
    assert_eq!(request.expected_revision, current.revision);
    assert_eq!(request.source_split_id, Some(id(1)));
    assert_eq!(request.destination_split_id, Some(id(2)));
}

#[test]
fn split_g3_u05_snapshot_fence_survives_a_late_delete_reply() {
    let mut ui = ui();
    ui.manage(ManageAction::Delete);
    ui.key(key(KeyCode::Tab));
    let pending = ui.key(key(KeyCode::Enter)).effect.unwrap();
    ui.require_snapshot();
    let revision = ConfigRevision::from_bytes(b"delete committed before the snapshot");
    let outcome = ui.finish(
        pending.ticket,
        Ok(SplitReply::Delete(SplitDeleteResponse {
            revision: revision.clone(),
            state: SplitApplyState::Applied,
        })),
    );
    assert!(outcome.refresh);
    assert!(outcome.effect.is_none());
    assert!(outcome.notice.is_some());
    assert_eq!(ui.selected_id(), Some(id(2)));
    assert!(
        ui.manage(ManageAction::Toggle).is_none(),
        "the local delete projection cannot satisfy the required snapshot"
    );
    let mut current = listing();
    current.revision = revision.clone();
    current.definitions.retain(|split| split.id != id(1));
    ui.refresh(current);
    let SplitCommand::Put(request) = ui.manage(ManageAction::Toggle).unwrap().command else {
        panic!("explicit toggle after the authoritative snapshot")
    };
    assert_eq!(request.definition.id, id(2));
    assert_eq!(request.expected_revision, revision);
}
