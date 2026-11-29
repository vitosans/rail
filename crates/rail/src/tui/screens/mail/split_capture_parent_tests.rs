//! Parent correlation over actual StoreReader jobs. Rules replies are held/injected here;
//! real daemon mutations and public terminal actions are covered by the E01 journey.

use rail_core::splits::{
    ConfigRevision, RulesRevision, SplitDefinition, SplitViewRevision, ThreadRef,
};
use rail_core::store::Store;

use super::*;
use crate::tui::screens::mail::selection::Picked;
use crate::tui::test_util::inbox_threads;

#[path = "split_bulk_teach_parent_tests.rs"]
mod bulk_teach;
#[path = "split_capture_parent_tests/palette.rs"]
mod palette;
#[path = "split_capture_parent_tests/teach.rs"]
mod teach;

fn listing() -> SplitListResponse {
    SplitListResponse {
        hosted_accounts: Vec::new(),
        revision: ConfigRevision::from_bytes(b"capture-parent"),
        view_revision: SplitViewRevision(0),
        rules_revision: RulesRevision(0),
        feature_state: SplitFeatureState::Ready,
        definitions: [1, 2]
            .map(|n| SplitDefinition {
                id: format!("00000000-0000-4000-8000-{n:012}").parse().unwrap(),
                name: format!("Split {n}"),
                question: "Needs attention".into(),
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
            splits: Default::default(),
        },
        service_status: SplitServiceStatus {
            pause_reason: None,
            model: "jev-1.14.0".into(),
            pending_count: 0,
            error_count: 0,
            requests_started_today: 0,
            daily_request_limit: 2,
            next_retry_at: None,
            budget_reset_at: 1_800_000_000,
        },
    }
}

fn rules() -> SplitReply {
    let snapshot = listing();
    SplitReply::Rules(SplitRulesListResponse {
        revision: snapshot.revision,
        view_revision: snapshot.view_revision,
        rules_revision: snapshot.rules_revision,
        routing_sender: None,
        applicable_rules: vec![],
        question_versions: Default::default(),
        resolutions: Default::default(),
    })
}

fn selected_rules(thread: &ThreadRef) -> SplitReply {
    use rail_core::splits::{ResolutionKind, ResolutionSource, SplitResolution};
    let SplitReply::Rules(mut rules) = rules() else {
        unreachable!()
    };
    for split in listing().definitions {
        rules.resolutions.insert(
            split.id,
            SplitResolution {
                kind: ResolutionKind::Pending,
                source: ResolutionSource::None,
                probability: None,
                removal_safe: false,
            },
        );
    }
    crate::tui::screens::mail::splits::test_teach_reply(thread.clone(), rules)
}

struct CaptureFixture {
    _dir: tempfile::TempDir,
    store: Store,
    screen: MailScreen,
    targets: Vec<ThreadRef>,
}

fn type_move_query(screen: &mut MailScreen) {
    for letter in ":Move to split".chars() {
        assert!(
            screen
                .update(Msg::Key(key(KeyCode::Char(letter))))
                .is_empty()
        );
    }
}

fn seed_capture_store(paths: &Paths) -> Store {
    let envelopes: Vec<_> = inbox_threads("w", 2)
        .into_iter()
        .map(|envelope| (0, envelope))
        .collect();
    let mut store = seed_store(
        paths,
        &[("work", "w@example.com"), ("home", "h@example.com")],
        &envelopes,
    );
    store.install_split_schema_for_test().unwrap();
    store.conn().execute(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,model,daily_request_limit)
         VALUES(1,?1,'synthetic',1,1,'jev-1.14.0',2)",
        [listing().revision.to_string()],
    ).unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO split_accounts(account_id) VALUES(1);
         INSERT INTO split_thread_state(thread_id,incarnation) VALUES
         (1,'00000000-0000-4000-8000-000000000001'),
         (2,'00000000-0000-4000-8000-000000000002')
         ON CONFLICT(thread_id) DO UPDATE SET incarnation=excluded.incarnation;",
        )
        .unwrap();
    store
}

impl CaptureFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        let store = seed_capture_store(&paths);
        let targets = [1, 2]
            .map(|id| {
                rail_core::store::splits::thread_ref(store.conn(), id)
                    .unwrap()
                    .unwrap()
            })
            .to_vec();
        let connector = Connector::new(
            paths.clone(),
            Arc::new(|| {
                Err(OpError::internal(
                    "unit fixture never executes held Rules jobs",
                ))
            }),
        );
        let context = super::super::super::MailContext {
            link: DaemonLink::new(connector),
            ..mail_ctx(&paths, Arc::new(FakeDaemon::default()))
        };
        let mut screen = MailScreen::new(context, work_and_home());
        drop(screen.split_listed(listing()));
        let mut fixture = Self {
            _dir: dir,
            store,
            screen,
            targets,
        };
        fixture.select(0);
        fixture
    }

    fn select(&mut self, index: usize) {
        let reference = self.targets[index].clone();
        self.screen.actions.selection.clear();
        self.screen.actions.selection.add(&[(
            reference.thread_id,
            Picked {
                account_id: reference.account_id,
                starred: false,
                unread: true,
                split_ref: Some(reference),
            },
        )]);
    }

    async fn capture(&mut self, action: Action) -> Vec<TaskResult> {
        execute(self.screen.split_action(action).unwrap()).await
    }

    fn rules_seq(&self) -> u64 {
        self.screen
            .split
            .pending
            .iter()
            .find_map(|(seq, pending)| matches!(pending, Pending::Rules { .. }).then_some(*seq))
            .expect("held typed Rules request")
    }

    async fn awaiting_rules(&mut self) -> u64 {
        let reply = self.capture(Action::SplitMove).await;
        let jobs = deliver(&mut self.screen, reply);
        assert_eq!(jobs.len(), 1);
        drop(jobs);
        self.rules_seq()
    }
}

#[test]
fn split_capture_public_entries_obey_focus_and_paused_action_policy() {
    let mut f = CaptureFixture::new();
    for label in [
        "Move to split",
        "Teach me",
        "Reset conversation split choices",
        "Retry split evaluation",
    ] {
        assert!(
            f.screen
                .palette_entries()
                .iter()
                .any(|entry| entry.text == label)
        );
    }
    assert!(!f.screen.split_action_available(Action::SplitRemove));
    f.screen.scope = ScopeChoice::Split {
        id: listing().definitions[0].id,
        name: "captured".into(),
    };
    assert!(f.screen.split_action_available(Action::SplitRemove));
    let mut paused = listing();
    paused.feature_state = SplitFeatureState::Paused;
    drop(f.screen.split_listed(paused));
    for action in [Action::SplitMove, Action::SplitRemove, Action::SplitReset] {
        assert!(!f.screen.split_action_available(action));
    }
    for action in [Action::SplitExplain, Action::SplitRetry] {
        assert!(f.screen.split_action_available(action));
    }
    f.screen.focus = super::super::super::Focus::Compose;
    assert!(!f.screen.split_action_available(Action::SplitExplain));
}

#[tokio::test]
async fn split_capture_late_local_answer_cannot_replace_newer_same_version_invocation() {
    let mut f = CaptureFixture::new();
    let first = f.capture(Action::SplitMove).await;
    f.select(1);
    let source = listing().definitions[0].id;
    f.screen.scope = ScopeChoice::Split {
        id: source,
        name: "captured".into(),
    };
    let second = f.capture(Action::SplitMove).await;
    f.screen.scope = ScopeChoice::Unified;
    f.select(0); // Selection and scope movement cannot retarget the captured invocation.
    drop(deliver(&mut f.screen, second));
    let seq = f.rules_seq();
    assert!(deliver(&mut f.screen, first).is_empty());
    drop(f.screen.split_answer(seq, Ok(rules())));
    let route = f.screen.split.manager.as_ref().unwrap().1.route().unwrap();
    assert_eq!(route.threads, vec![f.targets[1].clone()]);
    assert_eq!(route.source, Some(source));
}

#[tokio::test]
async fn split_capture_late_rules_cannot_mount_over_newer_same_version_invocation() {
    let mut f = CaptureFixture::new();
    let first = f.awaiting_rules().await;
    f.select(1);
    let second = f.awaiting_rules().await;
    assert!(f.screen.split_answer(first, Ok(rules())).is_empty());
    assert!(f.screen.split.manager.is_none());
    drop(f.screen.split_answer(second, Ok(rules())));
    assert_eq!(
        f.screen
            .split
            .manager
            .as_ref()
            .unwrap()
            .1
            .route()
            .unwrap()
            .threads,
        vec![f.targets[1].clone()]
    );
}

#[tokio::test]
async fn split_capture_rules_require_exact_config_rules_and_view_revisions() {
    for component in ["config", "rules", "older-view", "newer-view"] {
        let mut f = CaptureFixture::new();
        let seq = f.awaiting_rules().await;
        let SplitReply::Rules(mut answer) = rules() else {
            unreachable!()
        };
        match component {
            "config" => answer.revision = ConfigRevision::from_bytes(b"newer"),
            "rules" => answer.rules_revision.0 += 1,
            "older-view" => answer.view_revision.0 -= 1,
            _ => answer.view_revision.0 += 1,
        }
        assert!(
            f.screen
                .split_answer(seq, Ok(SplitReply::Rules(answer)))
                .is_empty()
        );
        assert!(f.screen.split.manager.is_none(), "{component}");
    }
}

#[tokio::test]
async fn split_capture_counter_updates_coalesce_while_move_checks_the_original_selection() {
    let mut f = CaptureFixture::new();
    type_move_query(&mut f.screen);
    let held = execute(f.screen.update(Msg::Key(key(KeyCode::Enter)))).await;
    let status = |pending_count| SplitStatusNotice {
        state: SplitFeatureState::Ready,
        pending_count,
        error_count: 0,
        next_retry_at: None,
    };
    assert!(f.screen.split_status_changed(status(2)).is_empty());
    f.select(1);
    assert_eq!(deliver(&mut f.screen, held).len(), 1);
    let seq = f.rules_seq();
    assert!(f.screen.split_status_changed(status(1)).is_empty());
    let reply = SplitEvent::Command {
        seq,
        result: Ok(rules()),
    };
    let effects = deliver(
        &mut f.screen,
        vec![TaskResult::Mail(MailEvent::Split(Box::new(reply)))],
    );
    let route = f.screen.split.manager.as_ref().unwrap().1.route().unwrap();
    assert_eq!(
        route.threads.as_slice(),
        std::slice::from_ref(&f.targets[0])
    );
    assert!(f.screen.split.capture.is_none());
    assert!(f.screen.split.snapshot_due && f.screen.requery_pending);
    assert_eq!(effects.len(), 1, "one debounced refresh after opening Move");
    assert_eq!(f.screen.split.last_status.unwrap().1, 1);
    assert!(f.screen.split.pending.is_empty(), "no mutation or replay");
}

#[tokio::test]
async fn split_capture_view_change_explains_cancellation_before_either_read_can_open_move() {
    for at_rules in [false, true] {
        let mut f = CaptureFixture::new();
        let local = f.capture(Action::SplitMove).await;
        let (local, rules_seq) = if at_rules {
            drop(deliver(&mut f.screen, local));
            (Vec::new(), Some(f.rules_seq()))
        } else {
            (local, None)
        };
        drop(f.screen.split_changed(SplitChangedNotice {
            view_revision: SplitViewRevision(1),
        }));
        assert!(deliver(&mut f.screen, local).is_empty());
        if let Some(seq) = rules_seq {
            assert!(f.screen.split_answer(seq, Ok(rules())).is_empty());
        }
        assert!(f.screen.split.capture.is_none() && f.screen.split.manager.is_none());
        assert!(f.screen.split.pending.is_empty());
        assert_eq!(
            f.screen.status.notice(),
            Some("The selected conversations or split choices changed. Refresh and try again.")
        );
    }
}

#[tokio::test]
async fn split_capture_same_revision_pause_retires_pending_rules() {
    let mut f = CaptureFixture::new();
    let seq = f.awaiting_rules().await;
    drop(f.screen.split_status_changed(SplitStatusNotice {
        state: SplitFeatureState::Paused,
        pending_count: 0,
        error_count: 0,
        next_retry_at: None,
    }));
    assert!(f.screen.split_answer(seq, Ok(rules())).is_empty());
    assert!(f.screen.split.manager.is_none());
    assert!(!f.screen.split_action_available(Action::SplitMove));
    assert!(
        f.screen
            .status
            .notice()
            .unwrap()
            .contains("Refresh and try again")
    );
}

#[tokio::test]
async fn split_capture_disconnect_retires_old_epoch_without_replay() {
    let mut f = CaptureFixture::new();
    let seq = f.awaiting_rules().await;
    f.screen.split_disconnected();
    drop(f.screen.split_reconnected());
    assert!(f.screen.split_answer(seq, Ok(rules())).is_empty());
    assert!(f.screen.split.manager.is_none());
    assert!(f.screen.split.capture.is_none());
    assert!(!f.screen.split_action_available(Action::SplitMove));
}

#[derive(Debug, PartialEq, Eq)]
struct ForegroundState {
    filter: String,
    modal: Option<std::mem::Discriminant<crate::tui::modals::Modal>>,
    compose_cursor: Option<usize>,
    frames: [Vec<String>; 2],
}

fn foreground_state(screen: &MailScreen) -> ForegroundState {
    ForegroundState {
        filter: screen.filter_text.clone(),
        modal: screen.modal.as_ref().map(std::mem::discriminant),
        compose_cursor: screen.compose.as_ref().map(|composer| composer.cursor()),
        frames: [(90, 24), (150, 40)].map(|(width, height)| {
            crate::tui::test_util::render_lines(width, height, |frame| {
                screen.view(frame, &crate::tui::theme::Theme::default())
            })
        }),
    }
}

fn take_foreground(screen: &mut MailScreen, action: Action) {
    if action == Action::ListCompose {
        screen.scope = ScopeChoice::Account(0);
    }
    drop(screen.act(action));
    if action != Action::GlobalHelp {
        for letter in "ownership".chars() {
            drop(screen.update(Msg::Key(key(KeyCode::Char(letter)))));
        }
    }
}

#[tokio::test]
async fn split_capture_new_modal_or_compose_owns_ui_over_delayed_replies() {
    use crate::tui::modals::Modal;
    for at_rules in [false, true] {
        for action in [
            Action::GlobalPalette,
            Action::GlobalHelp,
            Action::ListFilter,
            Action::ListCompose,
        ] {
            let mut f = CaptureFixture::new();
            let local = f.capture(Action::SplitMove).await;
            let (held_local, held_rules) = if at_rules {
                drop(deliver(&mut f.screen, local));
                (vec![], Some(f.rules_seq()))
            } else {
                (local, None)
            };
            take_foreground(&mut f.screen, action);
            let before = foreground_state(&f.screen);
            drop(deliver(&mut f.screen, held_local));
            if let Some(seq) = held_rules.or_else(|| {
                f.screen.split.pending.iter().find_map(|(seq, pending)| {
                    matches!(pending, Pending::Rules { .. }).then_some(*seq)
                })
            }) {
                drop(f.screen.split_answer(seq, Ok(rules())));
            }
            assert!(
                f.screen.split.manager.is_none(),
                "newer {action:?} owns the UI; at_rules={at_rules}"
            );
            assert_eq!(
                foreground_state(&f.screen),
                before,
                "newer UI text and status retain ownership"
            );
            if action == Action::ListFilter {
                assert!(matches!(f.screen.modal, Some(Modal::Filter(_))));
                assert_eq!(before.filter, "ownership");
            }
            if action == Action::ListCompose {
                assert!(before.compose_cursor.is_some());
            }
        }
    }
}

#[tokio::test]
async fn split_capture_rejects_deleted_and_recreated_numeric_id() {
    let mut f = CaptureFixture::new();
    f.store.conn().execute_batch("DELETE FROM threads WHERE id=1;
        INSERT INTO threads(id,account_id,remote_id) VALUES(1,1,'replacement');
        INSERT INTO split_thread_state(thread_id,incarnation) VALUES(1,'00000000-0000-4000-8000-000000000003');").unwrap();
    let answer = f.capture(Action::SplitMove).await;
    assert!(deliver(&mut f.screen, answer).is_empty());
    assert!(f.screen.split.manager.is_none());
    assert!(f.screen.split.capture.is_none());
    assert!(f.screen.status.notice().unwrap().contains("Refresh"));
}

#[tokio::test]
async fn split_capture_closing_the_newer_modal_does_not_revive_old_action() {
    for at_rules in [false, true] {
        let mut f = CaptureFixture::new();
        let local = f.capture(Action::SplitMove).await;
        let (local, rules_seq) = if at_rules {
            drop(deliver(&mut f.screen, local));
            (vec![], Some(f.rules_seq()))
        } else {
            (local, None)
        };
        drop(f.screen.update(Msg::Key(key(KeyCode::Char(':')))));
        assert!(f.screen.modal.is_some());
        drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
        assert!(f.screen.modal.is_none());
        assert!(deliver(&mut f.screen, local).is_empty());
        if let Some(seq) = rules_seq {
            assert!(f.screen.split_answer(seq, Ok(rules())).is_empty());
        }
        assert!(f.screen.split.manager.is_none());
    }
}

#[tokio::test]
async fn split_capture_pending_reply_read_already_owns_the_next_editor() {
    let mut f = CaptureFixture::new();
    let list = f.screen.read_list(
        rail_core::store::view::PageAt::First,
        crate::tui::screens::mail::Place::Top,
    );
    let replies = execute(vec![list]).await;
    drop(deliver(&mut f.screen, replies));
    let captured = f.capture(Action::SplitMove).await;
    let reply = f.screen.act(Action::ListReply);
    assert_eq!(reply.len(), 1, "actual source read is pending");
    assert!(f.screen.composing.pending.is_some());
    assert!(deliver(&mut f.screen, captured).is_empty());
    assert!(f.screen.split.manager.is_none());
    assert!(!f.screen.split_action_available(Action::SplitMove));
    drop(reply);
}

#[tokio::test]
async fn split_capture_missing_reference_never_looks_up_a_numeric_id() {
    let mut f = CaptureFixture::new();
    f.screen.actions.selection.clear();
    f.screen.actions.selection.add(&[(
        1,
        Picked {
            account_id: 1,
            starred: false,
            unread: true,
            split_ref: None,
        },
    )]);
    let before = f.screen.ctx.store.queries();
    assert!(f.capture(Action::SplitMove).await.is_empty());
    assert_eq!(f.screen.ctx.store.queries(), before);
    assert!(f.screen.split.capture.is_none());
}

#[tokio::test]
async fn split_capture_one_stale_target_rejects_the_whole_bulk_action() {
    let mut f = CaptureFixture::new();
    let second = f.targets[1].clone();
    f.screen.actions.selection.add(&[(
        2,
        Picked {
            account_id: 1,
            starred: false,
            unread: true,
            split_ref: Some(second),
        },
    )]);
    f.store.conn().execute_batch("UPDATE split_thread_state SET incarnation='00000000-0000-4000-8000-000000000003' WHERE thread_id=2").unwrap();
    let answer = f.capture(Action::SplitMove).await;
    assert!(deliver(&mut f.screen, answer).is_empty());
    assert!(f.screen.split.manager.is_none());
}

#[tokio::test]
async fn split_capture_retry_reports_authoritative_queue_and_pause_reply() {
    for (queued, paused, expected) in [
        (0, true, "paused; no retry"),
        (1, true, "queued; split evaluation is still paused"),
        (0, false, "No split evaluation retry"),
        (1, false, "retry queued"),
    ] {
        let mut f = CaptureFixture::new();
        let answer = f.capture(Action::SplitRetry).await;
        let effects = deliver(&mut f.screen, answer);
        assert_eq!(effects.len(), 1);
        drop(effects);
        assert!(f.screen.split.manager.is_none());
        let seq = *f.screen.split.pending.keys().next().unwrap();
        drop(f.screen.split_answer(
            seq,
            Ok(SplitReply::Retry(SplitRetryResponse {
                queued,
                paused_reason: paused.then_some(SplitPauseReason::BudgetPaused),
            })),
        ));
        assert!(f.screen.status.notice().unwrap().contains(expected));
        assert!(!f.screen.split_undo_available());
        assert!(
            f.screen
                .split
                .pending
                .values()
                .all(|pending| matches!(pending, Pending::List { .. }))
        );
    }
}

#[test]
fn split_capture_unavailable_split_repairs_only_the_matching_active_scope() {
    for active in [0, 1] {
        let mut f = CaptureFixture::new();
        f.screen.scope = ScopeChoice::Split {
            id: listing().definitions[active].id,
            name: "current".into(),
        };
        drop(f.screen.split_manager_outcome(
            1,
            UiOutcome {
                unavailable_split: Some(listing().definitions[0].id),
                ..UiOutcome::default()
            },
        ));
        assert_eq!(matches!(f.screen.scope, ScopeChoice::Unsorted), active == 0);
    }
}
