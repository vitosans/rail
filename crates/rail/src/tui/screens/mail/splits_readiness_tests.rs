//! Visible route readiness must agree with the existing send fences.

use super::*;
use crate::tui::data::splits_link::SplitEffect;
use crate::tui::screens::mail::splits::RouteFocus;

fn route_ui() -> SplitUi {
    let mut ui = ui();
    assert!(ui.open_route(vec![thread(1)], Some(id(1)), Some(rules())));
    let route = ui.route_mut().unwrap();
    route.destination = Some(id(2));
    assert!(route.set_scope(SplitScope::Sender));
    route.focus = RouteFocus::Submit;
    ui
}

fn rendered(ui: &SplitUi, width: u16, height: u16, icons: Icons) -> String {
    snapshot(width, height, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), icons)
    })
}

fn assert_readiness(ui: &SplitUi, pending: bool, refreshing: bool, action: &str) {
    let unavailable = pending || refreshing;
    let suffix = if unavailable { " (unavailable)" } else { "" };
    let expected = format!("> {action}{suffix}");
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (width, height) in [(90, 24), (150, 40), (40, 10)] {
            let drawn = rendered(ui, width, height, icons);
            assert_eq!(drawn.contains("Saving or loading"), pending, "{drawn}");
            assert_eq!(
                drawn.contains("Refreshing split choices"),
                refreshing,
                "{drawn}"
            );
            assert!(drawn.contains(&expected), "{drawn}");
            if !unavailable {
                assert!(
                    !drawn.contains(&format!("{action} (unavailable)")),
                    "{drawn}"
                );
            }
        }
        for (width, height) in [(0, 0), (1, 1), (40, 3), (2, 2)] {
            let _ = rendered(ui, width, height, icons);
        }
    }
}

fn assert_preview(effect: SplitEffect) -> u64 {
    let SplitCommand::Preview(request) = effect.command else {
        panic!("an intentional Preview must not mutate routing")
    };
    assert_eq!(request.threads, vec![thread(1)]);
    assert_eq!(request.source_split_id, Some(id(1)));
    assert_eq!(request.destination_split_id, Some(id(2)));
    assert_eq!(request.scope, SplitScope::Sender);
    assert_eq!(request.expected_revision, listing().revision);
    assert_eq!(request.expected_rules_revision, RulesRevision(1));
    effect.ticket
}

fn preview_reply() -> SplitReply {
    let mut outcome = included_outcome();
    outcome.source_resolution = Some(SplitResolution {
        kind: ResolutionKind::Excluded,
        source: ResolutionSource::Sender,
        probability: None,
        removal_safe: true,
    });
    SplitReply::Preview(SplitRoutePreviewResponse {
        revision: listing().revision,
        view_revision: SplitViewRevision(1),
        rules_revision: RulesRevision(1),
        affected_conversations: 2,
        selected_outcomes: vec![outcome],
    })
}

fn assert_current_preview(ui: &SplitUi) {
    assert_readiness(ui, false, false, "Move");
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (width, height) in [(90, 24), (150, 40), (40, 10)] {
            let drawn = rendered(ui, width, height, icons);
            assert!(
                drawn.contains("Preview: 2 conversations affected."),
                "{drawn}"
            );
            assert!(!drawn.contains("Preview required"), "{drawn}");
        }
    }
}

#[test]
fn split_readiness_pending_preview_is_visible_and_submit_unavailable() {
    let mut ui = route_ui();
    let ticket = assert_preview(ui.preview_route().unwrap());
    assert_readiness(&ui, true, false, "Preview");
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(ui.key(key(KeyCode::Tab)).effect.is_none());
    assert_eq!(ui.route().unwrap().focus, RouteFocus::Submit);
    ui.refresh_view();
    assert_readiness(&ui, true, true, "Preview");
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    ui.require_snapshot();
    assert_readiness(&ui, false, true, "Preview");
    ui.finish(ticket, Ok(preview_reply()));
    assert_readiness(&ui, false, true, "Preview");
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    ui.key(key(KeyCode::Esc));
    assert_eq!(ui.page(), Page::Manage);
}

#[test]
fn split_readiness_refresh_fence_is_visible_and_submit_unavailable() {
    let mut ui = route_ui();
    ui.require_snapshot();
    assert_readiness(&ui, false, true, "Preview");
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(ui.key(key(KeyCode::Tab)).effect.is_none());
    assert_eq!(ui.route().unwrap().focus, RouteFocus::Destination);
    assert!(ui.key(key(KeyCode::BackTab)).effect.is_none());
    assert_eq!(ui.route().unwrap().focus, RouteFocus::Submit);
    let escape = ui.key(key(KeyCode::Esc));
    assert!(escape.effect.is_none());
    assert_eq!(ui.page(), Page::Manage);
}

#[test]
fn split_readiness_current_snapshot_restores_explicit_preview() {
    let mut ui = route_ui();
    ui.require_snapshot();
    assert_readiness(&ui, false, true, "Preview");
    ui.refresh(listing());
    assert_readiness(&ui, false, false, "Preview");
    let ticket = assert_preview(ui.key(key(KeyCode::Enter)).effect.unwrap());
    let result = ui.finish(ticket, Ok(preview_reply()));
    assert!(result.notice.is_none());
    assert_current_preview(&ui);
}

#[test]
fn split_readiness_automatic_preview_shows_ready_commit() {
    let mut ui = route_ui();
    let route = ui.route_mut().unwrap();
    assert!(route.set_scope(SplitScope::Conversation));
    route.focus = RouteFocus::Scope;
    let ticket = assert_preview(ui.key(key(KeyCode::Right)).effect.unwrap());
    assert!(ui.finish(ticket, Ok(preview_reply())).notice.is_none());
    assert!(ui.key(key(KeyCode::Tab)).effect.is_none());
    assert!(ui.key(key(KeyCode::Tab)).effect.is_none());
    assert_current_preview(&ui);
    assert!(matches!(
        ui.key(key(KeyCode::Enter)).effect.unwrap().command,
        SplitCommand::Route(_)
    ));
}

#[test]
fn split_readiness_explicit_preview_required_keeps_exact_request() {
    let mut ui = route_ui();
    assert_readiness(&ui, false, false, "Preview");
    let drawn = rendered(&ui, 90, 24, Icons::Ascii);
    assert!(drawn.contains("[selected] Needs reply"));
    assert!(drawn.contains("Always for billing@example.test"));
    assert!(drawn.contains("Preview required before applying this rule."));
    let ticket = assert_preview(ui.key(key(KeyCode::Enter)).effect.unwrap());
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(ui.finish(ticket, Ok(preview_reply())).notice.is_none());
    assert_current_preview(&ui);
}

fn save_ui() -> SplitUi {
    let mut ui = ui();
    ui.manage(ManageAction::Edit);
    let editor = ui.editor_mut().unwrap();
    editor.set(EditorField::Name, "Receipts");
    editor.focus = EditorField::Save;
    ui
}

fn assert_save_readiness(ui: &SplitUi, unavailable: bool) {
    let expected = if unavailable {
        "> Save (unavailable)"
    } else {
        "> Save"
    };
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (width, height) in [(90, 24), (150, 40), (40, 10)] {
            let drawn = rendered(ui, width, height, icons);
            assert!(drawn.contains(expected), "{drawn}");
            assert_eq!(drawn.contains("Save (unavailable)"), unavailable, "{drawn}");
        }
    }
}

#[test]
fn split_readiness_editor_refresh_requires_a_new_explicit_save() {
    let mut ui = save_ui();
    ui.require_snapshot();
    assert_save_readiness(&ui, true);
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(!ui.is_busy());

    let mut current = listing();
    current.revision = ConfigRevision::from_bytes(b"current editor snapshot");
    ui.refresh(current.clone());
    assert_eq!(ui.page(), Page::Editor);
    assert_eq!(ui.editor().unwrap().name.value(), "Receipts");
    assert_eq!(ui.editor().unwrap().focus, EditorField::Save);
    assert!(!ui.is_busy(), "refresh must not submit the retained draft");
    assert_save_readiness(&ui, false);

    let SplitCommand::Put(request) = ui.key(key(KeyCode::Enter)).effect.unwrap().command else {
        panic!("a new explicit Save submits the retained draft")
    };
    assert!(!request.create);
    assert_eq!(request.definition.name, "Receipts");
    assert_eq!(request.expected_revision, current.revision);
}

#[test]
fn split_readiness_editor_saves_once_during_a_count_refresh() {
    let mut ui = save_ui();
    let revision = ui.snapshot.revision.clone();
    ui.refresh_view();
    assert_save_readiness(&ui, false);
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Put(request) = effect.command else {
        panic!("expected an edit to the selected split");
    };
    assert!(!request.create);
    assert_eq!(request.expected_revision, revision);
    assert_eq!(request.definition.name, "Receipts");
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
}

#[test]
fn split_readiness_editor_pending_save_is_unavailable_and_escape_still_closes() {
    let mut ui = save_ui();
    assert!(matches!(
        ui.key(key(KeyCode::Enter)).effect.unwrap().command,
        SplitCommand::Put(_)
    ));
    assert_save_readiness(&ui, true);
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    ui.require_snapshot();
    assert_save_readiness(&ui, true);
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(ui.key(key(KeyCode::Esc)).close);
}

#[test]
fn split_create_during_sorting_keeps_conflict_and_connection_fences() {
    let mut ui = ui();
    ui.manage(ManageAction::New);
    let editor = ui.editor_mut().unwrap();
    editor.set(EditorField::Name, "Invoices");
    editor.set(EditorField::Question, "Is this an invoice?");
    editor.focus = EditorField::Save;
    ui.refresh_view();
    assert_save_readiness(&ui, false);
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Put(put) = effect.command else {
        panic!("expected a definition save");
    };
    assert!(put.create);
    assert_eq!(put.expected_revision, listing().revision);
    assert!(
        ui.finish(effect.ticket, Err(SplitErrorCode::Conflict))
            .refresh
    );
    ui.refresh_view();
    assert_save_readiness(&ui, true);
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    let mut latest = listing();
    latest.revision = ConfigRevision::from_bytes(b"changed configuration");
    ui.refresh(latest.clone());
    assert!(!ui.is_busy(), "receiving a list never replays a write");
    let retry = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::Put(put) = retry.command else {
        panic!("expected an explicit retry");
    };
    assert_eq!(put.expected_revision, latest.revision);
    ui.connection_lost();
    ui.refresh_view();
    assert_save_readiness(&ui, true);
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    ui.snapshot_failed();
    ui.snapshot_refreshing();
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
}
