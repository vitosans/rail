//! Actual management keys and config CAS while a classification advances the view.

use super::*;
use crate::tui::screens::mail::splits::{EditorField, Page};
use rail_core::splits::SplitViewRevision;

#[tokio::test]
async fn split_create_remains_available_during_sorting() {
    create_while_sorting(Action::SplitCreate).await;
    create_while_sorting(Action::SplitManage).await;
}

async fn cold_manager() -> (Fixture, SplitListResponse) {
    let mut f = Fixture::new().await;
    f.screen.ctx.split_setup_recorded = true;
    let read = f.screen.split_action(Action::SplitManage).unwrap();
    let mut replies = execute(read).await;
    let [TaskResult::Mail(MailEvent::Split(split))] = replies.as_mut_slice() else {
        panic!("expected initial split snapshot");
    };
    let SplitEvent::Command {
        result: Ok(SplitReply::List(list)),
        ..
    } = split.as_mut()
    else {
        panic!("expected a successful split.list");
    };
    let config_revision = list.revision.clone();
    *list = preview_tests::listing(list.clone());
    list.revision = config_revision;
    let mut updated = list.clone();
    let newer = SplitViewRevision(list.view_revision.0 + 1);
    drop(f.screen.split_changed(SplitChangedNotice {
        view_revision: newer,
    }));
    drop(f.screen.split_status_changed(SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count: 4,
        error_count: 0,
        next_retry_at: None,
    }));
    drop(deliver(&mut f.screen, replies));
    assert!(!f.screen.split.snapshot_current);
    assert_eq!(f.screen.split.known_revision, newer.0);
    let (_, manager) = f
        .screen
        .split
        .manager
        .as_ref()
        .expect("open from current-epoch definitions");
    assert_eq!(manager.page(), Page::Manage);
    updated.view_revision = newer;
    (f, updated)
}

#[tokio::test]
async fn split_create_cold_manager_accepts_definitions_while_view_moves() {
    let (mut f, mut updated) = cold_manager().await;
    drop(f.screen.update(Msg::Key(key(KeyCode::Enter))));
    assert_eq!(
        f.screen.split.manager.as_ref().unwrap().1.page(),
        Page::Manage,
        "the existing definition cannot be edited from the stale list"
    );
    updated.definitions[0].question = "New external criterion".into();
    drop(f.screen.refresh_split_snapshot());
    drop(
        f.screen
            .split_answer(f.screen.split.latest_list, Ok(SplitReply::List(updated))),
    );
    drop(f.screen.update(Msg::Key(key(KeyCode::Enter))));
    let editor = f.screen.split.manager.as_ref().unwrap().1.editor().unwrap();
    assert_eq!(editor.question.value(), "New external criterion");
    f.stop().await;
}

async fn hold_background_list(f: &mut Fixture) -> (SplitViewRevision, Vec<TaskResult>) {
    let read = f.screen.read_split_snapshot();
    settle(&mut f.screen, read).await;
    let mut listing = f.screen.split.snapshot.clone().unwrap();
    listing.feature_state = SplitFeatureState::Ready;
    let revision = listing.view_revision;
    drop(f.screen.split_listed(listing));
    drop(f.screen.split_changed(SplitChangedNotice {
        view_revision: SplitViewRevision(revision.0 + 1),
    }));
    let jobs = f.screen.refresh_split_snapshot();
    assert_eq!(jobs.len(), 1, "hold the background split.list reply");
    (revision, execute(jobs).await)
}

async fn create_while_sorting(action: Action) {
    let mut f = Fixture::new().await;
    let (revision, held_list) = hold_background_list(&mut f).await;
    drop(f.screen.split_action(action));
    if action == Action::SplitManage {
        // An empty manager focuses New.
        drop(f.screen.update(Msg::Key(key(KeyCode::Enter))));
    }
    let (_, ui) = f.screen.split.manager.as_mut().expect("open the draft now");
    assert_eq!(ui.page(), Page::Editor);
    fill_draft(ui);
    drop(f.screen.split_status_changed(SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count: 4,
        error_count: 0,
        next_retry_at: None,
    }));
    drop(f.screen.split_changed(SplitChangedNotice {
        view_revision: SplitViewRevision(revision.0 + 2),
    }));
    let save = f.screen.update(Msg::Key(key(KeyCode::Enter)));
    assert_eq!(save.len(), 1, "one Save dispatches one guarded split.put");
    assert!(f.screen.update(Msg::Key(key(KeyCode::Enter))).is_empty());
    drop(f.layer(save).await);
    assert_created_split_is_navigable(&mut f, held_list);
    f.stop().await;
}

fn assert_created_split_is_navigable(f: &mut Fixture, held_list: Vec<TaskResult>) {
    assert_eq!(
        f.screen.split.manager.as_ref().unwrap().1.page(),
        Page::Manage
    );
    assert!(
        std::fs::read_to_string(f.paths.config_file())
            .unwrap()
            .contains("Invoices")
    );
    let id = f
        .screen
        .split
        .manager
        .as_ref()
        .unwrap()
        .1
        .selected_id()
        .unwrap();
    drop(deliver(&mut f.screen, held_list));
    drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
    drop(f.screen.act(Action::SplitPrevious));
    assert_eq!(
        f.screen.scope,
        ScopeChoice::Split {
            id,
            name: "Invoices".into()
        },
        "an acknowledged creation is navigable while its follow-up list is held"
    );
}

fn fill_draft(ui: &mut SplitUi) {
    let editor = ui.editor_mut().unwrap();
    editor.set(EditorField::Name, "Invoices");
    editor.set(EditorField::Question, "Is this an invoice?");
    editor.focus = EditorField::Save;
}

#[tokio::test]
async fn split_create_cold_confirmation_is_navigable_before_first_current_view() {
    let (mut f, _) = cold_manager().await;
    drop(f.screen.update(Msg::Key(key(KeyCode::Tab))));
    drop(f.screen.update(Msg::Key(key(KeyCode::Enter))));
    let ui = &mut f.screen.split.manager.as_mut().unwrap().1;
    fill_draft(ui);
    let id = ui.editor().unwrap().id;
    let save = f.screen.update(Msg::Key(key(KeyCode::Enter)));
    drop(f.layer(save).await);
    drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
    assert!(f.screen.split_action_available(Action::SplitPrevious));
    drop(f.screen.act(Action::SplitPrevious));
    assert_eq!(
        f.screen.scope,
        ScopeChoice::Split {
            id,
            name: "Invoices".into()
        }
    );
    assert!(
        !f.screen.split.snapshot_current,
        "membership still needs a current List"
    );
    assert_eq!(
        f.screen.split.snapshot.as_ref().unwrap().counts.unsorted,
        None
    );
    f.stop().await;
}

#[tokio::test]
async fn split_create_cold_draft_stays_available_across_coalesced_progress() {
    let (mut f, updated) = cold_manager().await;
    drop(f.screen.update(Msg::Key(key(KeyCode::Tab))));
    drop(f.screen.update(Msg::Key(key(KeyCode::Enter))));
    fill_draft(&mut f.screen.split.manager.as_mut().unwrap().1);
    drop(f.screen.refresh_split_snapshot());
    drop(f.screen.split_status_changed(SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count: 3,
        error_count: 0,
        next_retry_at: None,
    }));
    drop(
        f.screen
            .split_answer(f.screen.split.latest_list, Ok(SplitReply::List(updated))),
    );
    assert!(!f.screen.split.snapshot_current);
    assert_eq!(
        f.screen.update(Msg::Key(key(KeyCode::Enter))).len(),
        1,
        "progress cannot invalidate the guarded creation revision"
    );
    f.stop().await;
}
