//! Real IPC and writer evidence; these are not built-binary or parent MailScreen tests.

use std::time::Duration;

use super::*;
use crate::tui::screens::mail::splits::UiOutcome;

#[path = "splits_ipc_controls.rs"]
mod controls;
#[path = "splits_ipc_fixture.rs"]
mod fixture;

use fixture::Fixture;

async fn route(
    fixture: &Fixture,
    thread_id: i64,
    source: Option<SplitId>,
    destination: Option<SplitId>,
) -> UiOutcome {
    let mut ui = fixture.ui().await;
    let threads = vec![fixture.thread(thread_id)];
    let rules = Some(fixture.rules(thread_id).await);
    let opened = if let (Some(source), None) = (source, destination) {
        ui.open_remove(threads, source, rules)
    } else {
        ui.open_route(threads, source, rules)
    };
    assert!(opened);
    ui.route_mut().unwrap().destination = destination;
    let effect = ui.submit_route().unwrap();
    fixture.finish(&mut ui, effect).await
}

async fn broad_ui(fixture: &Fixture, thread_id: i64) -> SplitUi {
    let mut ui = fixture.ui().await;
    assert!(ui.open_route(
        vec![fixture.thread(thread_id)],
        Some(id(1)),
        Some(fixture.rules(thread_id).await)
    ));
    let draft = ui.route_mut().unwrap();
    draft.destination = Some(id(2));
    assert!(draft.set_scope(SplitScope::Sender));
    ui
}

async fn domain_preview(fixture: &Fixture) -> SplitUi {
    let mut ui = fixture.ui().await;
    assert!(ui.open_route(vec![fixture.thread(1)], None, Some(fixture.rules(1).await)));
    for code in [
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Enter,
        KeyCode::BackTab,
        KeyCode::BackTab,
    ] {
        assert!(ui.key(key(code)).effect.is_none());
    }
    let before = fixture.manual_state();
    let effect = ui.key(key(KeyCode::Left)).effect.unwrap();
    let SplitCommand::Preview(request) = &effect.command else {
        panic!("domain key requests a preview, never a mutation")
    };
    assert_eq!(request.scope, SplitScope::Domain);
    assert_eq!(request.source_split_id, None);
    assert_eq!(request.destination_split_id, Some(id(2)));
    let outcome = fixture.finish(&mut ui, effect).await;
    assert!(outcome.notice.is_none());
    assert_eq!(fixture.manual_state(), before);
    let drawn = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(drawn.contains("Apply to: Always for example.test"));
    ui
}

async fn commit_from_scope(fixture: &Fixture, ui: &mut SplitUi) -> UiOutcome {
    for _ in 0..2 {
        assert!(ui.key(key(KeyCode::Tab)).effect.is_none());
    }
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    assert!(matches!(effect.command, SplitCommand::Route(_)));
    fixture.finish(ui, effect).await
}

async fn assert_resolution(fixture: &Fixture, kind: ResolutionKind, source: ResolutionSource) {
    for thread_id in [1, 2] {
        let rules = fixture.rules(thread_id).await;
        assert_eq!(rules.resolutions[&id(2)].kind, kind);
        assert_eq!(rules.resolutions[&id(2)].source, source);
    }
    assert!(fixture.rules(3).await.applicable_rules.is_empty());
}

#[tokio::test]
async fn split_g3_u04_domain_keys_preview_commit_reset_and_undo_are_account_scoped() {
    let mut fixture = Fixture::new().await;
    let mut ui = domain_preview(&fixture).await;
    let (_, preview) = ui.route().unwrap().preview.as_ref().unwrap();
    assert_eq!(preview.affected_conversations, 2);
    assert!(preview.selected_outcomes[0].requested_effect_applied);
    let notice = commit_from_scope(&fixture, &mut ui).await.notice.unwrap();
    assert_eq!(notice.text, "Added to Needs reply. Undo");
    assert!(notice.undo_token.is_some());
    assert_resolution(&fixture, ResolutionKind::Included, ResolutionSource::Domain).await;
    let rules = fixture.rules(1).await;
    assert_eq!(rules.applicable_rules.len(), 1);
    assert_eq!(rules.applicable_rules[0].scope, SplitScope::Domain);
    assert_eq!(rules.applicable_rules[0].subject, "example.test");
    ui.open_rules(fixture.thread(1), rules);
    ui.key(key(KeyCode::Tab));
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Reset(request) = &effect.command else {
        panic!("named domain reset")
    };
    assert_eq!(request.scope, SplitScope::Domain);
    assert_eq!(request.split_id, Some(id(2)));
    let reset = fixture.finish(&mut ui, effect).await.notice.unwrap();
    for thread_id in [1, 2, 3] {
        assert!(fixture.rules(thread_id).await.applicable_rules.is_empty());
    }
    let effect = ui.undo(reset.undo_token.unwrap()).unwrap();
    assert!(fixture.finish(&mut ui, effect).await.notice.is_some());
    assert_resolution(&fixture, ResolutionKind::Included, ResolutionSource::Domain).await;
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_s12_domain_rule_preserves_sender_priority_and_named_reset_restores_it() {
    let mut fixture = Fixture::new().await;
    let mut sender = fixture.ui().await;
    assert!(sender.open_remove(vec![fixture.thread(1)], id(2), Some(fixture.rules(1).await)));
    let effect = sender.key(key(KeyCode::Right)).effect.unwrap();
    fixture.finish(&mut sender, effect).await;
    assert!(
        commit_from_scope(&fixture, &mut sender)
            .await
            .notice
            .is_some()
    );
    let mut ui = domain_preview(&fixture).await;
    let (_, preview) = ui.route().unwrap().preview.as_ref().unwrap();
    assert_eq!(preview.affected_conversations, 0);
    assert!(!preview.selected_outcomes[0].requested_effect_applied);
    let notice = commit_from_scope(&fixture, &mut ui).await.notice.unwrap();
    assert_eq!(notice.text, "Rule saved. A sender choice takes priority.");
    assert_resolution(&fixture, ResolutionKind::Excluded, ResolutionSource::Sender).await;
    ui.open_rules(fixture.thread(1), fixture.rules(1).await);
    let drawn = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(drawn.contains("Domain rule for example.test"));
    let effect = ui.reset_rules(Some(id(2)), SplitScope::Sender).unwrap();
    let reset = fixture.finish(&mut ui, effect).await.notice.unwrap();
    assert_resolution(&fixture, ResolutionKind::Included, ResolutionSource::Domain).await;
    let effect = ui.undo(reset.undo_token.unwrap()).unwrap();
    assert!(fixture.finish(&mut ui, effect).await.notice.is_some());
    assert_resolution(&fixture, ResolutionKind::Excluded, ResolutionSource::Sender).await;
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_u03_crud_reorder_toggle_and_delete_use_real_ipc() {
    let mut fixture = Fixture::new().await;
    let mut ui = fixture.ui().await;
    ui.manage(ManageAction::New);
    let editor = ui.editor_mut().unwrap();
    editor.set(EditorField::Name, "Receipts");
    editor.set(EditorField::Question, "Invoices and receipts");
    let created = editor.id;
    let effect = ui.save_editor().unwrap();
    assert!(fixture.finish(&mut ui, effect).await.notice.is_some());
    ui.refresh(fixture.list().await);
    assert_eq!(ui.selected_id(), Some(created));
    let effect = ui.manage(ManageAction::Up).unwrap();
    fixture.finish(&mut ui, effect).await;
    let list = fixture.list().await;
    assert_eq!(list.definitions[1].id, created);
    for enabled in [false, true] {
        ui.refresh(fixture.list().await);
        let effect = ui.manage(ManageAction::Toggle).unwrap();
        let outcome = fixture.finish(&mut ui, effect).await;
        assert_eq!(outcome.unavailable_split, (!enabled).then_some(created));
        assert_eq!(fixture.list().await.definitions[1].enabled, enabled);
    }
    ui.manage(ManageAction::Delete);
    ui.key(key(KeyCode::Tab));
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    assert_eq!(
        fixture.finish(&mut ui, effect).await.unavailable_split,
        Some(created)
    );
    assert_eq!(ui.selected_id(), Some(id(2)));
    assert!(
        fixture
            .list()
            .await
            .definitions
            .iter()
            .all(|split| split.id != created)
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_u03_real_config_conflict_preserves_draft_and_requires_refresh() {
    let mut fixture = Fixture::new().await;
    let mut local = fixture.ui().await;
    let mut remote = fixture.ui().await;
    local.manage(ManageAction::Edit);
    local
        .editor_mut()
        .unwrap()
        .set(EditorField::Name, "Local draft");
    remote.manage(ManageAction::Edit);
    remote
        .editor_mut()
        .unwrap()
        .set(EditorField::Name, "Remote edit");
    remote
        .editor_mut()
        .unwrap()
        .set(EditorField::Question, "Keep the newer criterion");
    let effect = remote.save_editor().unwrap();
    fixture.finish(&mut remote, effect).await;
    local.refresh_view();
    let effect = local.save_editor().unwrap();
    let failed = fixture.finish(&mut local, effect).await;
    assert!(failed.notice.is_none() && failed.refresh);
    assert_eq!(local.editor().unwrap().name.value(), "Local draft");
    assert!(local.save_editor().is_none());
    assert_eq!(fixture.list().await.definitions[0].name, "Remote edit");
    local.refresh(fixture.list().await);
    let effect = local.save_editor().unwrap();
    assert!(fixture.finish(&mut local, effect).await.notice.is_some());
    let list = fixture.list().await;
    assert_eq!(list.definitions[0].id, id(1));
    assert_eq!(list.definitions[0].name, "Local draft");
    assert_eq!(list.definitions[0].question, "Keep the newer criterion");
    assert_eq!(list.definitions[1].name, "Needs reply");
    fixture.stop().await;
}

#[tokio::test]
async fn split_editor_reviews_a_peer_change_before_saving_the_retained_draft() {
    let mut fixture = Fixture::new().await;
    let mut local = fixture.ui().await;
    let mut remote = fixture.ui().await;
    for editor in [&mut local, &mut remote] {
        editor.manage(ManageAction::Edit);
    }
    let draft = local.editor_mut().unwrap();
    draft.set(EditorField::Name, "Local rename");
    draft.focus = EditorField::Save;
    let criterion = "Does this conversation contain a paid invoice?";
    remote
        .editor_mut()
        .unwrap()
        .set(EditorField::Question, criterion);
    let effect = remote.save_editor().unwrap();
    assert!(fixture.finish(&mut remote, effect).await.notice.is_some());
    let saved = fixture.list().await;

    local.refresh(saved.clone());
    assert!(local.key(key(KeyCode::Enter)).effect.is_none());
    assert_eq!(fixture.list().await.revision, saved.revision);
    assert_eq!(local.page(), Page::Editor);
    assert!(local.error().unwrap().contains("changed elsewhere"));
    let draft = local.editor().unwrap();
    assert_eq!(draft.name.value(), "Local rename");
    assert_eq!(draft.question.value(), criterion);
    assert_ne!(draft.focus, EditorField::Save);

    for _ in 0..local.editor().unwrap().fields().len() {
        if local.editor().unwrap().focus == EditorField::Save {
            break;
        }
        assert!(local.key(key(KeyCode::Tab)).effect.is_none());
    }
    assert_eq!(local.editor().unwrap().focus, EditorField::Save);
    let effect = local.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Put(request) = &effect.command else {
        panic!("reviewed Save updates the same split");
    };
    assert_eq!(request.expected_revision, saved.revision);
    assert_eq!(request.definition.id, id(1));
    assert!(fixture.finish(&mut local, effect).await.notice.is_some());
    let final_list = fixture.list().await;
    assert_eq!(final_list.definitions[0].name, "Local rename");
    assert_eq!(final_list.definitions[0].question, criterion);
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_u04_real_atomic_move_and_undo_preserve_overlapping_membership() {
    let mut fixture = Fixture::new().await;
    route(&fixture, 1, None, Some(id(1))).await;
    route(&fixture, 1, None, Some(id(2))).await;
    let moved = route(&fixture, 1, Some(id(1)), Some(id(2))).await;
    let notice = moved.notice.unwrap();
    assert_eq!(notice.text, "Moved to Needs reply. Undo");
    let rules = fixture.rules(1).await;
    assert_eq!(rules.resolutions[&id(1)].kind, ResolutionKind::Excluded);
    assert_eq!(rules.resolutions[&id(2)].kind, ResolutionKind::Included);
    assert!(fixture.rules(3).await.applicable_rules.is_empty());
    let mut ui = fixture.ui().await;
    let effect = ui.undo(notice.undo_token.unwrap()).unwrap();
    assert_eq!(
        fixture.finish(&mut ui, effect).await.notice.unwrap().text,
        "Split choices restored."
    );
    let rules = fixture.rules(1).await;
    assert_eq!(rules.resolutions[&id(1)].kind, ResolutionKind::Included);
    assert_eq!(rules.resolutions[&id(2)].kind, ResolutionKind::Included);
    let removed = route(&fixture, 1, Some(id(2)), None).await;
    assert_eq!(
        removed.notice.unwrap().text,
        "Removed from this split. Undo"
    );
    assert_eq!(
        fixture.rules(1).await.resolutions[&id(2)].kind,
        ResolutionKind::Excluded
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_s12_real_broad_preview_is_read_only_and_specific_rule_copy_is_truthful() {
    let mut fixture = Fixture::new().await;
    route(&fixture, 1, Some(id(2)), None).await;
    let mut ui = broad_ui(&fixture, 1).await;
    assert!(ui.submit_route().is_none());
    let before = fixture.manual_state();
    let effect = ui.preview_route().unwrap();
    fixture.finish(&mut ui, effect).await;
    assert_eq!(fixture.manual_state(), before);
    let (_, preview) = ui.route().unwrap().preview.as_ref().unwrap();
    assert_eq!(preview.affected_conversations, 1);
    assert!(!preview.selected_outcomes[0].requested_effect_applied);
    assert_eq!(
        preview.selected_outcomes[0]
            .destination_resolution
            .as_ref()
            .unwrap()
            .source,
        ResolutionSource::Conversation
    );
    let effect = ui.submit_route().unwrap();
    let result = fixture.finish(&mut ui, effect).await;
    assert_eq!(
        result.notice.unwrap().text,
        "Rule saved. A conversation choice takes priority."
    );
    assert_eq!(
        fixture.rules(1).await.resolutions[&id(2)].kind,
        ResolutionKind::Excluded
    );
    assert_eq!(
        fixture.rules(2).await.resolutions[&id(2)].source,
        ResolutionSource::Sender
    );
    assert!(fixture.rules(3).await.applicable_rules.is_empty());
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_u05_real_pending_evaluator_cannot_override_manual_move_in_either_order() {
    for answer_first in [false, true] {
        let mut fixture = Fixture::new().await;
        let evaluation = fixture.evaluation().await;
        let thread_id = evaluation.thread_id();
        let mut ui = fixture.ui().await;
        assert!(ui.open_route(
            vec![fixture.thread(thread_id)],
            Some(id(1)),
            Some(fixture.rules(thread_id).await)
        ));
        ui.route_mut().unwrap().destination = Some(id(2));
        let effect = ui.submit_route().unwrap();
        let rules_before = ui.snapshot.rules_revision;
        let after = if answer_first {
            evaluation.succeed(0.9);
            fixture.predictions(thread_id).await;
            assert_eq!(fixture.list().await.rules_revision, rules_before);
            None
        } else {
            Some(evaluation)
        };
        assert!(fixture.finish(&mut ui, effect).await.notice.is_some());
        let committed_revision = ui.snapshot.rules_revision;
        if let Some(evaluation) = after {
            evaluation.succeed(0.9);
            fixture.predictions(thread_id).await;
        }
        let rules = fixture.rules(thread_id).await;
        assert_eq!(rules.rules_revision, committed_revision);
        assert_eq!(rules.resolutions[&id(1)].kind, ResolutionKind::Excluded);
        assert_eq!(rules.resolutions[&id(2)].kind, ResolutionKind::Included);
        assert_eq!(
            rules.resolutions[&id(1)].source,
            ResolutionSource::Conversation
        );
        assert_eq!(
            rules.resolutions[&id(2)].source,
            ResolutionSource::Conversation
        );
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_g3_u04_real_reset_undo_and_conflict_preserve_later_choices() {
    let mut fixture = Fixture::new().await;
    let first = route(&fixture, 1, None, Some(id(1)))
        .await
        .notice
        .unwrap()
        .undo_token
        .unwrap();
    route(&fixture, 1, Some(id(1)), None).await;
    let mut ui = fixture.ui().await;
    let effect = ui.undo(first).unwrap();
    assert!(fixture.finish(&mut ui, effect).await.notice.is_none());
    assert!(ui.error().unwrap().contains("these choices changed"));
    assert_eq!(
        fixture.rules(1).await.resolutions[&id(1)].kind,
        ResolutionKind::Excluded
    );
    ui.open_rules(fixture.thread(1), fixture.rules(1).await);
    let effect = ui.reset_rules(None, SplitScope::Conversation).unwrap();
    let token = fixture
        .finish(&mut ui, effect)
        .await
        .notice
        .unwrap()
        .undo_token
        .unwrap();
    assert!(fixture.rules(1).await.applicable_rules.is_empty());
    let effect = ui.undo(token).unwrap();
    assert!(fixture.finish(&mut ui, effect).await.notice.is_some());
    assert_eq!(
        fixture.rules(1).await.resolutions[&id(1)].kind,
        ResolutionKind::Excluded
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_u04_real_reset_conflict_reads_current_rules_before_reviewed_retry() {
    let mut fixture = Fixture::new().await;
    route(&fixture, 1, None, Some(id(1))).await;
    let mut ui = fixture.ui().await;
    ui.open_rules(fixture.thread(1), fixture.rules(1).await);
    route(&fixture, 1, None, Some(id(2))).await;
    let before = fixture.manual_state();
    let stale = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let failed = fixture.finish(&mut ui, stale).await;
    assert!(failed.refresh && failed.notice.is_none());
    assert_eq!(ui.page(), Page::Rules);
    assert_eq!(fixture.manual_state(), before);
    ui.refresh(fixture.list().await);
    let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Rules(request) = &read.command else {
        panic!("a conflict retry must read changed rules before resetting anything")
    };
    assert_eq!(request.thread, fixture.thread(1));
    let reviewed = fixture.finish(&mut ui, read).await;
    assert!(reviewed.effect.is_none() && reviewed.notice.is_none());
    assert_eq!(ui.page(), Page::Rules);
    assert_eq!(fixture.manual_state(), before);
    assert!(ui.error().is_some_and(|text| text.contains("Review")));
    let reset = ui
        .reset_rules(Some(id(1)), SplitScope::Conversation)
        .unwrap();
    let notice = fixture.finish(&mut ui, reset).await.notice.unwrap();
    assert!(notice.undo_token.is_some());
    let current = fixture.rules(1).await;
    assert_eq!(current.applicable_rules.len(), 1);
    assert_eq!(current.applicable_rules[0].split_id, id(2));
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_s12_real_changed_notice_retires_an_older_preview_response() {
    let mut fixture = Fixture::new().await;
    let mut ui = broad_ui(&fixture, 1).await;
    let client = fixture.connector().client().await.unwrap();
    let mut notices = client.notifications();
    let preview = ui.preview_route().unwrap();
    let (ticket, reply) = preview.execute(fixture.connector()).await;
    let old_revision = ui.snapshot.view_revision;
    route(&fixture, 2, None, Some(id(1))).await;
    let changed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let notice = notices.recv().await.unwrap();
            if notice.method == "split.changed" {
                let changed: SplitChangedNotice = serde_json::from_value(notice.params).unwrap();
                if changed.view_revision.0 > old_revision.0 {
                    break changed;
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(ui.observe_changed(changed.view_revision).refresh);
    ui.finish(ticket, Ok(reply.unwrap()));
    assert!(ui.route().unwrap().preview.is_none());
    assert!(ui.submit_route().is_none());
    ui.refresh(fixture.list().await);
    let effect = ui.preview_route().unwrap();
    fixture.finish(&mut ui, effect).await;
    assert!(ui.submit_route().is_some());
    drop(client);
    fixture.stop().await;
}

#[tokio::test]
async fn split_g3_q04_real_restart_refreshes_retained_draft_and_account_scoped_counts() {
    let mut fixture = Fixture::new().await;
    let mut ui = fixture.ui().await;
    ui.manage(ManageAction::Edit);
    ui.editor_mut()
        .unwrap()
        .set(EditorField::Name, "Kept across reconnect");
    let retired = ui.save_editor().unwrap();
    assert!(ui.connection_lost().refresh);
    fixture.restart().await;
    assert!(ui.save_editor().is_none());
    ui.refresh(fixture.list().await);
    let effect = ui.save_editor().unwrap();
    assert_ne!(effect.ticket, retired.ticket);
    assert!(fixture.finish(&mut ui, effect).await.notice.is_some());
    assert_eq!(
        fixture.list().await.definitions[0].name,
        "Kept across reconnect"
    );
    fixture.ready().await;
    let SplitReply::List(empty) = fixture
        .call(SplitCommand::List(SplitListRequest {
            accounts: Some(vec![]),
        }))
        .await
    else {
        panic!()
    };
    assert_eq!(empty.counts.unsorted, Some(0));
    assert_eq!(empty.counts.splits[&id(1)], Some(0));
    let SplitReply::List(selected) = fixture
        .call(SplitCommand::List(SplitListRequest {
            accounts: Some(vec![2]),
        }))
        .await
    else {
        panic!()
    };
    assert_eq!(selected.counts.unsorted, Some(1));
    fixture.stop().await;
}
