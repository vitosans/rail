//! Shared MailScreen rendering qualifications; these do not replace connected scope reads.

use crossterm::event::KeyCode;
use ratatui::backend::TestBackend;
use ratatui::widgets::Paragraph;

use super::*;

use rail_core::ops::splits::{
    SplitCounts, SplitFeatureState, SplitListResponse, SplitServiceStatus,
};
use rail_core::splits::{
    ConfigRevision, RulesRevision, SplitDefinition, SplitId, SplitViewRevision,
};

fn split_id(n: u8) -> SplitId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

fn split_snapshot(state: SplitFeatureState) -> SplitListResponse {
    let definitions = [
        "Empty split",
        "Unknown split",
        "Busy split",
        "Disabled split",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, name)| SplitDefinition {
        id: split_id(u8::try_from(index + 1).unwrap()),
        name: name.into(),
        question: "Synthetic question".into(),
        filter: String::new(),
        enabled: index != 3,
        hide_empty: true,
        remove_from_unsorted: true,
        lower: 0.3,
        upper: 0.7,
    })
    .collect();
    SplitListResponse {
        hosted_accounts: Vec::new(),
        revision: ConfigRevision::from_bytes(b"sidebar fixture"),
        view_revision: SplitViewRevision(1),
        rules_revision: RulesRevision(1),
        feature_state: state,
        definitions,
        counts: SplitCounts {
            unsorted: Some(3),
            splits: std::collections::BTreeMap::from([
                (split_id(1), Some(0)),
                (split_id(2), None),
                (split_id(3), Some(2)),
                (split_id(4), Some(1)),
            ]),
        },
        service_status: SplitServiceStatus {
            pause_reason: None,
            model: "jev-1.14.0".into(),
            pending_count: 0,
            error_count: 0,
            requests_started_today: 0,
            daily_request_limit: 100,
            next_retry_at: None,
            budget_reset_at: 1_800_000_000,
        },
    }
}

fn sidebar_text(screen: &MailScreen, icons: Icons) -> String {
    let mut terminal = ratatui::Terminal::new(TestBackend::new(36, 40)).unwrap();
    terminal
        .draw(|frame| {
            screen.render_sidebar(
                frame,
                frame.area(),
                true,
                &Theme::default(),
                &Glyphs::of(icons),
            )
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn split_rows(screen: &MailScreen) -> Vec<SplitId> {
    screen
        .sidebar
        .rows()
        .iter()
        .filter_map(|row| match row.key {
            sidebar_tree::RowKey::Split(Some(id)) => Some(id),
            _ => None,
        })
        .collect()
}

fn publish_split_view(screen: &mut MailScreen, snapshot: SplitListResponse) -> Vec<Effect> {
    screen.split.snapshot = Some(snapshot);
    screen.split.snapshot_current = true;
    screen.refresh_split_rows()
}

#[tokio::test]
async fn split_view_unsorted_uses_only_current_conversation_totals() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    let mut snapshot = split_snapshot(SplitFeatureState::Ready);
    let scope = ScopeChoice::Account(1);
    let effects = screen.set_scope(scope.clone());
    settle(&mut screen, effects).await;
    let reads = screen.ctx.store.queries();
    for (count, indexing, expected) in [
        (Some(0), false, None),
        (None, false, Some(None)),
        (Some(0), true, Some(None)),
        (Some(1), false, Some(Some(1))),
    ] {
        snapshot.counts.unsorted = count;
        snapshot.feature_state = if indexing {
            SplitFeatureState::Paused
        } else {
            SplitFeatureState::Ready
        };
        snapshot.service_status.pause_reason =
            indexing.then_some(rail_core::ops::splits::SplitPauseReason::ReconcilePending);
        assert!(publish_split_view(&mut screen, snapshot.clone()).is_empty());
        let row = screen
            .sidebar
            .split_rows()
            .find(|row| row.key == sidebar_tree::RowKey::Split(None));
        assert_eq!(row.map(|row| row.count), expected);
        assert_unsorted_visibility(&screen, expected.is_some());
        assert_eq!(screen.scope, scope);
    }
    assert_eq!(screen.ctx.store.queries(), reads);
}

fn assert_unsorted_visibility(screen: &MailScreen, visible: bool) {
    assert_eq!(
        sidebar_text(screen, Icons::Ascii).contains("Unsorted"),
        visible
    );
    assert_eq!(screen.sidebar.unread(&ScopeChoice::Unsorted), 0);
    assert_eq!(
        screen
            .sidebar
            .split_scopes()
            .contains(&ScopeChoice::Unsorted),
        visible
    );
    assert_eq!(
        screen
            .palette_entries()
            .iter()
            .any(|entry| entry.text == "Split: Unsorted"),
        visible
    );
}

#[tokio::test]
async fn split_view_empty_unsorted_repairs_the_list_and_keeps_the_open_reader() {
    let (_tree, mut screen) = screen(Icons::Unicode).await;
    let mut snapshot = split_snapshot(SplitFeatureState::Ready);
    assert!(publish_split_view(&mut screen, snapshot.clone()).is_empty());
    let effects = screen.set_scope(ScopeChoice::Unsorted);
    settle(&mut screen, effects).await;
    press(&mut screen, KeyCode::Enter).await;
    let reader = screen.reader().unwrap();
    let identity = (reader.account_id(), reader.thread_id());
    snapshot.counts.unsorted = Some(0);
    let effects = publish_split_view(&mut screen, snapshot);
    assert_eq!(effects.len(), 1);
    settle(&mut screen, effects).await;
    assert_eq!(screen.scope, ScopeChoice::Unified);
    assert_eq!(
        screen
            .sidebar
            .selected()
            .and_then(sidebar_tree::SidebarRow::scope),
        Some(ScopeChoice::Unified)
    );
    let reader = screen.reader().unwrap();
    assert_eq!((reader.account_id(), reader.thread_id()), identity);
    assert_eq!(screen.focus, Focus::Reader);
    assert!(
        !screen
            .sidebar
            .split_scopes()
            .contains(&ScopeChoice::Unsorted)
    );
}

#[tokio::test]
async fn split_view_stale_zero_reappears_and_empty_cycles_keep_the_account() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    let mut snapshot = split_snapshot(SplitFeatureState::Ready);
    snapshot.definitions.clear();
    snapshot.counts.splits.clear();
    snapshot.counts.unsorted = Some(0);
    let effects = screen.set_scope(ScopeChoice::Account(1));
    settle(&mut screen, effects).await;
    assert!(publish_split_view(&mut screen, snapshot.clone()).is_empty());
    for action in [Action::SplitNext, Action::SplitPrevious] {
        assert!(!screen.split_action_available(action));
        assert!(screen.act(action).is_empty());
        assert_eq!(screen.scope, ScopeChoice::Account(1));
    }
    let reads = screen.ctx.store.queries();
    screen.split_disconnected();
    assert_eq!(screen.ctx.store.queries(), reads);
    assert_eq!(
        screen.sidebar.split_rows().next().map(|row| row.count),
        Some(None)
    );
    assert_eq!(screen.sidebar.split_scopes(), [ScopeChoice::Unsorted]);
    assert!(screen.split_action_available(Action::SplitNext));
    let effects = screen.act(Action::SplitNext);
    settle(&mut screen, effects).await;
    assert_eq!(screen.scope, ScopeChoice::Unsorted);
    let effects = publish_split_view(&mut screen, snapshot.clone());
    settle(&mut screen, effects).await;
    assert_eq!(screen.scope, ScopeChoice::Unified);
    let effects = screen.set_scope(ScopeChoice::Unsorted);
    settle(&mut screen, effects).await;
    assert_eq!(screen.scope, ScopeChoice::Unified);
    snapshot.counts.unsorted = Some(2);
    assert!(publish_split_view(&mut screen, snapshot).is_empty());
    let effects = screen.act(Action::SplitPrevious);
    settle(&mut screen, effects).await;
    assert_eq!(screen.scope, ScopeChoice::Unsorted);
}

fn open_palette_matches(screen: &MailScreen) -> Vec<&str> {
    let Some(Modal::Palette(palette)) = screen.modal.as_ref() else {
        panic!("expected an open command palette");
    };
    palette
        .shown()
        .into_iter()
        .map(|entry| entry.text.as_str())
        .collect()
}

#[tokio::test]
async fn split_view_open_palette_hides_and_restores_its_selected_unsorted_target() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    let mut snapshot = split_snapshot(SplitFeatureState::Ready);
    snapshot.definitions[1].name = "Unsorted receipts".into();
    assert!(publish_split_view(&mut screen, snapshot.clone()).is_empty());
    let effects = screen.set_scope(ScopeChoice::Account(1));
    settle(&mut screen, effects).await;
    press(&mut screen, KeyCode::F(2)).await;
    for ch in "Split: Unsorted".chars() {
        press(&mut screen, KeyCode::Char(ch)).await;
    }
    assert_eq!(
        open_palette_matches(&screen),
        ["Split: Unsorted", "Split: Unsorted receipts"]
    );
    let reads = screen.ctx.store.queries();
    snapshot.counts.unsorted = Some(0);
    assert!(publish_split_view(&mut screen, snapshot.clone()).is_empty());
    assert_eq!(open_palette_matches(&screen), ["Split: Unsorted receipts"]);
    assert!(draw(&screen, 90, 24).contains(":Split: Unsorted"));
    press(&mut screen, KeyCode::Enter).await;
    assert_eq!(screen.scope, ScopeChoice::Account(1));
    assert_eq!(open_palette_matches(&screen), ["Split: Unsorted receipts"]);
    snapshot.counts.unsorted = Some(1);
    assert!(publish_split_view(&mut screen, snapshot).is_empty());
    assert_eq!(
        open_palette_matches(&screen),
        ["Split: Unsorted", "Split: Unsorted receipts"]
    );
    assert_eq!(screen.ctx.store.queries(), reads);
    press(&mut screen, KeyCode::Enter).await;
    assert_eq!(screen.scope, ScopeChoice::Unsorted);
}

#[tokio::test]
async fn split_view_palette_opened_while_empty_keeps_another_target_on_disconnect() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    let mut snapshot = split_snapshot(SplitFeatureState::Ready);
    snapshot.definitions[1].name = "Unsorted receipts".into();
    snapshot.counts.unsorted = Some(0);
    assert!(publish_split_view(&mut screen, snapshot).is_empty());
    press(&mut screen, KeyCode::F(2)).await;
    for ch in "Split: Unsorted".chars() {
        press(&mut screen, KeyCode::Char(ch)).await;
    }
    assert_eq!(open_palette_matches(&screen), ["Split: Unsorted receipts"]);
    let reads = screen.ctx.store.queries();
    screen.split_disconnected();
    assert_eq!(
        open_palette_matches(&screen),
        ["Split: Unsorted", "Split: Unsorted receipts"]
    );
    assert_eq!(screen.ctx.store.queries(), reads);
    press(&mut screen, KeyCode::Enter).await;
    assert!(matches!(screen.scope, ScopeChoice::Split { id, .. } if id == split_id(2)));
}

#[tokio::test]
async fn enabling_splits_preserves_the_mail_layout_with_the_sidebar_hidden() {
    let sizes = [(0, 3), (1, 1), (2, 2), (28, 8), (90, 24), (150, 40)];
    for icons in [Icons::Ascii, Icons::Unicode] {
        let (_tree, mut screen) = screen(icons).await;
        screen.sidebar_shown = Some(false);
        let inbox = sizes.map(|(w, h)| draw(&screen, w, h));
        screen.split.snapshot = Some(split_snapshot(SplitFeatureState::Ready));
        screen.refresh_split_rows();
        for ((w, h), expected) in sizes.into_iter().zip(inbox) {
            assert_eq!(draw(&screen, w, h), expected, "{icons:?} {w}x{h}");
        }
    }
}

#[tokio::test]
async fn split_palette_opens_the_selected_view_before_folders_arrive() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    screen.sidebar = Sidebar::default();
    screen.split.snapshot = Some(split_snapshot(SplitFeatureState::Ready));
    screen.refresh_split_rows();
    assert!(screen.sidebar.rows().is_empty());
    press(&mut screen, KeyCode::F(2)).await;
    for ch in "Busy split".chars() {
        press(&mut screen, KeyCode::Char(ch)).await;
    }
    press(&mut screen, KeyCode::Enter).await;
    assert!(matches!(screen.scope, ScopeChoice::Split { id, .. } if id == split_id(3)));
    let frame = draw(&screen, 90, 24);
    assert!(frame.lines().next().unwrap().contains("Busy split"));
    assert!(!frame.contains("Unknown split"));
}

#[tokio::test]
async fn configured_split_keys_cycle_and_reject_a_retired_palette_entry() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    let text = "[keys]\nsplit_previous = 'f8'\nsplit_next = 'f9'\n";
    let path = std::path::Path::new("/test/config.toml");
    let config = rail_core::config::parse(text, path).unwrap();
    screen.ctx.keymap =
        Arc::new(Keymap::from_config(&config.keys, config.general.keymap, text, path).unwrap());
    screen.split.snapshot = Some(split_snapshot(SplitFeatureState::Ready));
    screen.refresh_split_rows();
    press(&mut screen, KeyCode::F(8)).await;
    assert!(matches!(screen.scope, ScopeChoice::Split { id, .. } if id == split_id(3)));
    press(&mut screen, KeyCode::F(9)).await;
    assert_eq!(screen.scope, ScopeChoice::Unsorted);
    press(&mut screen, KeyCode::Char(':')).await;
    for ch in "Split: Busy split".chars() {
        press(&mut screen, KeyCode::Char(ch)).await;
    }
    let mut snapshot = split_snapshot(SplitFeatureState::Ready);
    snapshot.definitions.retain(|d| d.id != split_id(3));
    screen.split.snapshot = Some(snapshot);
    screen.refresh_split_rows();
    press(&mut screen, KeyCode::Enter).await;
    assert_eq!(screen.scope, ScopeChoice::Unsorted);
    assert!(draw(&screen, 90, 24).contains("This split is no longer visible."));
}

#[tokio::test]
async fn split_sidebar_actual_rows_follow_ready_paused_and_disabled_visibility() {
    for icons in [Icons::Ascii, Icons::Unicode] {
        let (_tree, mut screen) = screen(icons).await;
        for (state, expected) in [
            (SplitFeatureState::Ready, vec![split_id(2), split_id(3)]),
            (
                SplitFeatureState::Paused,
                vec![split_id(1), split_id(2), split_id(3)],
            ),
            (SplitFeatureState::Disabled, vec![]),
        ] {
            screen.split.snapshot = Some(split_snapshot(state));
            assert!(screen.refresh_split_rows().is_empty());
            assert_eq!(split_rows(&screen), expected, "state {state:?}");
            let text = sidebar_text(&screen, icons);
            for (id, name) in [(1, "Empty split"), (2, "Unknown split"), (3, "Busy split")] {
                assert_eq!(
                    text.contains(name),
                    expected.contains(&split_id(id)),
                    "{state:?}: {name}"
                );
            }
            assert!(!text.contains("Disabled split"));
            assert_eq!(
                text.contains("SPLITS"),
                state != SplitFeatureState::Disabled
            );
        }
    }
}

#[tokio::test]
async fn split_previous_navigates_before_sidebar_counts_arrive() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    screen.sidebar = Sidebar::default();
    screen.split.snapshot = Some(split_snapshot(SplitFeatureState::Paused));
    screen.refresh_split_rows();
    assert!(screen.sidebar.rows().is_empty());
    assert!(screen.split_action_available(Action::SplitPrevious));
    let focus = screen.focus;
    let mut effects = screen.act(Action::SplitPrevious);
    assert_eq!(
        screen.scope,
        ScopeChoice::Split {
            id: split_id(3),
            name: "Busy split".into()
        }
    );
    assert_eq!(screen.focus, focus);
    effects.push(screen.read_sidebar());
    settle(&mut screen, effects).await;
    assert_eq!(
        screen.sidebar.rows()[screen.sidebar.cursor()].scope(),
        Some(screen.scope.clone())
    );
    drop(screen.act(Action::SplitNext));
    assert_eq!(screen.scope, ScopeChoice::Unsorted);
}

#[tokio::test]
async fn split_sidebar_actual_renderer_explains_paused_state() {
    for icons in [Icons::Ascii, Icons::Unicode] {
        let (_tree, mut screen) = screen(icons).await;
        let mut ready = split_snapshot(SplitFeatureState::Ready);
        ready.hosted_accounts.push("work@example.test".into());
        screen.split.snapshot = Some(ready);
        screen.refresh_split_rows();
        assert!(sidebar_text(&screen, icons).contains("SPLITS · hosted"));
        let mut paused = split_snapshot(SplitFeatureState::Paused);
        screen.split.snapshot = Some(paused.clone());
        screen.refresh_split_rows();
        assert!(sidebar_text(&screen, icons).contains("paused"));
        paused.service_status.pause_reason =
            Some(rail_core::ops::splits::SplitPauseReason::BudgetPaused);
        screen.split.snapshot = Some(paused.clone());
        screen.refresh_split_rows();
        assert!(sidebar_text(&screen, icons).contains("SPLITS · daily limit"));
        paused.service_status.pause_reason =
            Some(rail_core::ops::splits::SplitPauseReason::ProviderUnavailable);
        screen.split.snapshot = Some(paused.clone());
        screen.refresh_split_rows();
        assert!(sidebar_text(&screen, icons).contains("Jev unavailable"));
        paused.service_status.pause_reason =
            Some(rail_core::ops::splits::SplitPauseReason::ReconcilePending);
        screen.split.snapshot = Some(paused);
        screen.refresh_split_rows();
        assert!(sidebar_text(&screen, icons).contains("SPLITS · indexing"));
    }
}

#[tokio::test]
async fn split_sidebar_selected_empty_row_keeps_identity_and_focus_across_rename() {
    let (_tree, mut screen) = screen(Icons::Ascii).await;
    screen.scope = ScopeChoice::Split {
        id: split_id(1),
        name: "Empty split".into(),
    };
    screen.focus = Focus::Sidebar;
    screen.split.snapshot = Some(split_snapshot(SplitFeatureState::Ready));
    assert!(screen.refresh_split_rows().is_empty());
    screen.sidebar.point_at(&screen.scope);
    let selected = sidebar_tree::RowKey::Split(Some(split_id(1)));
    assert_eq!(screen.sidebar.rows()[screen.sidebar.cursor()].key, selected);
    for state in [SplitFeatureState::Paused, SplitFeatureState::Ready] {
        let mut snapshot = split_snapshot(state);
        snapshot.definitions[0].name = "Renamed empty".into();
        snapshot.definitions.reverse();
        screen.split.snapshot = Some(snapshot);
        assert!(screen.refresh_split_rows().is_empty());
        assert!(split_rows(&screen).contains(&split_id(1)));
        assert_eq!(screen.sidebar.rows()[screen.sidebar.cursor()].key, selected);
        assert!(
            matches!(&screen.scope, ScopeChoice::Split { id, name } if *id == split_id(1) && name == "Renamed empty")
        );
        assert!(sidebar_text(&screen, Icons::Ascii).contains("Renamed empty"));
    }
    screen.split.snapshot = Some(split_snapshot(SplitFeatureState::Disabled));
    assert!(!screen.refresh_split_rows().is_empty());
    assert_eq!(screen.scope, ScopeChoice::Unified);
    assert!(split_rows(&screen).is_empty());
}

#[tokio::test]
async fn split_view_custom_scope_retains_each_accounts_badge() {
    for icons in [Icons::Ascii, Icons::Unicode] {
        let (_tree, mut screen) = screen(icons).await;
        screen.scope = crate::tui::data::ScopeChoice::Split {
            id: "10000000-0000-4000-8000-000000000001".parse().unwrap(),
            name: "Two accounts".into(),
        };
        screen.focus = Focus::Sidebar;
        for (account, badge) in [(1, "W"), (2, "H")] {
            let index = screen
                .list
                .rows()
                .iter()
                .position(|row| row.account_id == account)
                .unwrap();
            for width in [90, 150] {
                let row = screen.thread_row(
                    index,
                    crate::tui::clock::Group::Today,
                    width,
                    &Theme::default(),
                    &Glyphs::of(icons),
                );
                let mut terminal = ratatui::Terminal::new(TestBackend::new(width, 1)).unwrap();
                terminal
                    .draw(|frame| frame.render_widget(Paragraph::new(row), frame.area()))
                    .unwrap();
                assert_eq!(
                    terminal.backend().buffer()[(3, 0)].symbol(),
                    badge,
                    "custom split keeps the account identity at width {width}"
                );
            }
        }
    }
}
