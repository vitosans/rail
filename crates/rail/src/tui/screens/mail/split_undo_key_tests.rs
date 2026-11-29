//! Actual parent keys, widget busy state, and exact typed Undo correlation.

use super::*;
use crate::tui::screens::mail::splits::{EditorField, test_teach_epoch, test_teach_reply};

#[tokio::test]
async fn split_parent_undo_key_stays_literal_after_disconnect_reopens_the_route() {
    let mut fixture = Fixture::new().await;
    let mut ui = route_ui(&mut fixture).await;
    let effect = ui.submit_route().unwrap();
    let ticket = effect.ticket;
    fixture.screen.split.manager = Some((17, ui));
    drop(fixture.screen.split_manager_outcome(
        17,
        UiOutcome {
            effect: Some(effect),
            ..UiOutcome::default()
        },
    ));
    let seq = *fixture.screen.split.pending.iter().find(|(_, pending)| {
        matches!(pending, Pending::Manage { ticket: actual, .. } if *actual == ticket)
    }).unwrap().0;
    fixture.screen.split_disconnected();
    assert!(!fixture.screen.split.manager.as_ref().unwrap().1.is_busy());
    assert!(
        fixture
            .screen
            .update(Msg::Key(key(KeyCode::Char('z'))))
            .is_empty()
    );
    assert_eq!(
        fixture
            .screen
            .split
            .manager
            .as_ref()
            .unwrap()
            .1
            .route()
            .unwrap()
            .query
            .value(),
        "z"
    );
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    assert_eq!(
        writes(&fixture.screen),
        0,
        "literal input did not latch Undo"
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_reset_dispatches_its_exact_original_token() {
    let mut fixture = Fixture::new().await;
    let SplitCommand::Route(request) = route_command() else {
        unreachable!()
    };
    let seq = dispatch(
        &mut fixture.screen,
        SplitCommand::Reset(SplitRulesResetRequest {
            thread: request.threads[0].clone(),
            split_id: request.destination_split_id,
            scope: SplitScope::Conversation,
            expected_rules_revision: request.expected_rules_revision,
            expected_revision: request.expected_revision,
        }),
    );
    let token = UndoToken::new();
    drop(fixture.screen.split_answer(
        seq,
        Ok(SplitReply::Reset(SplitRulesResetResponse {
            view_revision: SplitViewRevision(2),
            rules_revision: RulesRevision(2),
            undo_token: token,
        })),
    ));
    assert_eq!(undo(&mut fixture.screen).len(), 1);
    exact_undo(&fixture.screen, token);
    fixture.stop().await;
}

async fn route_ui(fixture: &mut Fixture) -> SplitUi {
    let read = fixture.screen.read_split_snapshot();
    settle(&mut fixture.screen, read).await;
    let SplitCommand::Route(request) = route_command() else {
        unreachable!()
    };
    let mut snapshot = fixture.screen.split.snapshot.clone().unwrap();
    snapshot.feature_state = SplitFeatureState::Ready;
    snapshot.revision = request.expected_revision.clone();
    snapshot.rules_revision = request.expected_rules_revision;
    snapshot.definitions = vec![rail_core::splits::SplitDefinition {
        id: request.destination_split_id.unwrap(),
        name: "Billing".into(),
        question: "Does this concern billing?".into(),
        filter: String::new(),
        enabled: true,
        hide_empty: false,
        remove_from_unsorted: true,
        lower: 0.3,
        upper: 0.7,
    }];
    let mut ui = SplitUi::new(snapshot, rail_core::config::FieldKeys::Basic);
    assert!(ui.open_route(request.threads, None, None));
    ui.route_mut().unwrap().destination = request.destination_split_id;
    ui
}

#[tokio::test]
async fn split_parent_undo_key_on_a_real_busy_route_dispatches_the_exact_token() {
    let mut fixture = Fixture::new().await;
    let mut ui = route_ui(&mut fixture).await;
    let effect = ui
        .submit_route()
        .expect("actual widget enters pending Route");
    let ticket = effect.ticket;
    assert!(ui.submit_route().is_none(), "widget really is busy");
    fixture.screen.split.manager = Some((17, ui));
    drop(fixture.screen.split_manager_outcome(
        17,
        UiOutcome {
            effect: Some(effect),
            ..UiOutcome::default()
        },
    ));
    let seq = *fixture.screen.split.pending.iter().find(|(_, pending)| {
        matches!(pending, Pending::Manage { instance: 17, ticket: actual, .. } if *actual == ticket)
    }).unwrap().0;
    assert!(
        fixture
            .screen
            .update(Msg::Key(key(KeyCode::Char('z'))))
            .is_empty()
    );
    assert_eq!(fixture.screen.status.notice(), Some("undoing…"));
    let (answer, token) = committed_with_token();
    drop(fixture.screen.split_answer(seq, Ok(answer)));
    exact_undo(&fixture.screen, token);
    fixture.stop().await;
}

async fn mount_selected(
    fixture: &mut Fixture,
) -> (
    rail_core::splits::ThreadRef,
    SplitRulesListResponse,
    SplitId,
) {
    let mut ui = route_ui(fixture).await;
    let SplitCommand::Route(request) = route_command() else {
        unreachable!()
    };
    let thread = request.threads[0].clone();
    let split_id = request.destination_split_id.unwrap();
    let rules = SplitRulesListResponse {
        revision: request.expected_revision,
        view_revision: SplitViewRevision(1),
        rules_revision: RulesRevision(1),
        routing_sender: None,
        applicable_rules: Vec::new(),
        question_versions: Default::default(),
        resolutions: [(
            split_id,
            SplitResolution {
                kind: ResolutionKind::Pending,
                source: ResolutionSource::None,
                probability: None,
                removal_safe: false,
            },
        )]
        .into(),
    };
    ui.snapshot.feature_state = SplitFeatureState::Paused;
    ui.snapshot.service_status.pause_reason = Some(SplitPauseReason::ReconcilePending);
    ui.open_teach(thread.clone(), rules.clone(), Some(split_id));
    ui.set_teach_epoch(test_teach_epoch());
    fixture.screen.split.manager = Some((17, ui));
    (thread, rules, split_id)
}

fn confirm_selected_include(
    screen: &mut MailScreen,
    thread: &rail_core::splits::ThreadRef,
    rules: &SplitRulesListResponse,
    split_id: SplitId,
) -> UndoToken {
    drop(screen.update(Msg::Key(key(KeyCode::Char('i')))));
    let seq = screen
        .split
        .pending
        .iter()
        .find_map(|(seq, pending)| {
            matches!(pending, Pending::Manage { instance: 17, .. }).then_some(*seq)
        })
        .expect("Include is queued");
    let (answer, token) = committed_with_token();
    drop(screen.split_answer(seq, Ok(answer)));
    let read_seq = selected_read_seq(screen);
    let mut confirmed = rules.clone();
    confirmed.rules_revision = RulesRevision(2);
    confirmed.view_revision = SplitViewRevision(2);
    confirmed.resolutions.get_mut(&split_id).unwrap().kind = ResolutionKind::Included;
    confirmed.resolutions.get_mut(&split_id).unwrap().source = ResolutionSource::Conversation;
    drop(screen.split_answer(read_seq, Ok(test_teach_reply(thread.clone(), confirmed))));
    token
}

#[tokio::test]
async fn split_teach_reinclude_after_undo_refreshes_the_captured_conversation() {
    let mut fixture = Fixture::new().await;
    let (thread, rules, split_id) = mount_selected(&mut fixture).await;
    let screen = &mut fixture.screen;
    let token = confirm_selected_include(screen, &thread, &rules, split_id);
    drop(screen.update(Msg::Key(key(KeyCode::Char('u')))));
    let undo_seq = exact_undo(screen, token);
    assert!(
        screen
            .split
            .pending
            .values()
            .any(|p| matches!(p, Pending::List { .. }))
    );
    drop(screen.split_answer(
        undo_seq,
        Ok(SplitReply::Undo(SplitUndoResponse {
            view_revision: SplitViewRevision(3),
            rules_revision: RulesRevision(3),
        })),
    ));
    let read_seq = selected_read_seq(screen);
    assert_eq!(screen.status.notice(), Some("Undo saved."));
    for keypress in ['i', 'e'] {
        assert!(
            screen
                .update(Msg::Key(key(KeyCode::Char(keypress))))
                .is_empty()
        );
    }
    assert_eq!(
        writes(screen),
        1,
        "the original membership read is the only outstanding editor operation"
    );
    let mut fresh = rules;
    fresh.view_revision = SplitViewRevision(3);
    fresh.rules_revision = RulesRevision(3);
    drop(screen.split_answer(read_seq, Ok(test_teach_reply(thread.clone(), fresh))));
    let ui = &mut screen.split.manager.as_mut().unwrap().1;
    let include = ui
        .key(key(KeyCode::Char('i')))
        .effect
        .expect("fresh Include");
    assert!(matches!(include.command, SplitCommand::TeachApply(req)
        if req.expected_rules_revision == RulesRevision(3) && req.thread == thread
        && req.split_id == split_id && req.expected_epoch == test_teach_epoch()));
    fixture.stop().await;
}

fn selected_read_seq(screen: &MailScreen) -> u64 {
    screen
        .split
        .pending
        .iter()
        .find_map(|(seq, pending)| {
            matches!(
                pending,
                Pending::Manage {
                    instance: 17,
                    action_seq: None,
                    ..
                }
            )
            .then_some(*seq)
        })
        .expect("the selected conversation must refresh while global counts are pending")
}

fn close_teach_with_pending_include(screen: &mut MailScreen) -> u64 {
    drop(screen.update(Msg::Key(key(KeyCode::Char('i')))));
    let seq = screen
        .split
        .pending
        .iter()
        .find_map(|(seq, pending)| match pending {
            Pending::Manage {
                action_seq: Some(_),
                ..
            } => Some(*seq),
            _ => None,
        })
        .expect("pending Include");
    drop(screen.update(Msg::Key(key(KeyCode::Esc))));
    assert!(screen.split.manager.is_none());
    seq
}

#[tokio::test]
async fn split_teach_escape_then_global_undo_keeps_the_original_selected_authority() {
    for early in [true, false] {
        let mut fixture = Fixture::new().await;
        let (thread, rules, split_id) = mount_selected(&mut fixture).await;
        let screen = &mut fixture.screen;
        let seq = close_teach_with_pending_include(screen);
        if early {
            assert!(screen.update(Msg::Key(key(KeyCode::Char('z')))).is_empty());
        }
        let (answer, token) = committed_with_token();
        drop(screen.split_answer(seq, Ok(answer)));
        if !early {
            assert_eq!(screen.update(Msg::Key(key(KeyCode::Char('z')))).len(), 1);
        }
        let undo_seq = exact_undo(screen, token);
        let Pending::Undo {
            request: UndoRequest::Selected(request),
            ..
        } = &screen.split.pending[&undo_seq]
        else {
            panic!("selected Undo must survive closing the originating Teach modal")
        };
        assert_eq!(request.thread, thread);
        assert_eq!(request.split_id, split_id);
        assert_eq!(request.expected_epoch, test_teach_epoch());
        assert_eq!(request.expected_revision, rules.revision);
        assert_eq!(request.expected_rules_revision, RulesRevision(2));
        assert_eq!(request.undo_token, token);
        if early {
            drop(screen.split_answer(
                undo_seq,
                Ok(SplitReply::Undo(SplitUndoResponse {
                    view_revision: SplitViewRevision(2),
                    rules_revision: RulesRevision(2),
                })),
            ));
            assert!(screen.status.notice().unwrap().contains("invalid reply"));
        }
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_parent_undo_key_is_literal_in_editable_destination_and_criterion() {
    let mut fixture = Fixture::new().await;
    let ui = route_ui(&mut fixture).await;
    let screen = &mut fixture.screen;
    screen.split.manager = Some((17, ui));
    assert!(screen.update(Msg::Key(key(KeyCode::Char('z')))).is_empty());
    let ui = &mut screen.split.manager.as_mut().unwrap().1;
    assert_eq!(ui.route().unwrap().query.value(), "z");
    ui.manage(ManageAction::New);
    ui.editor_mut().unwrap().focus = EditorField::Question;
    assert!(screen.update(Msg::Key(key(KeyCode::Char('z')))).is_empty());
    let ui = &screen.split.manager.as_ref().unwrap().1;
    assert_eq!(ui.editor().unwrap().question.value(), "z");
    assert_eq!(writes(screen), 0);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_exact_token_survives_close_and_newer_action() {
    for newer_ordinary in [false, true] {
        let mut fixture = Fixture::new().await;
        let seq = dispatch(&mut fixture.screen, route_command());
        fixture.screen.split.manager = None;
        if newer_ordinary {
            assert!(undo(&mut fixture.screen).is_empty());
            ordinary(&mut fixture).await;
        }
        let (answer, token) = committed_with_token();
        drop(fixture.screen.split_answer(seq, Ok(answer)));
        if !newer_ordinary {
            assert_eq!(undo(&mut fixture.screen).len(), 1);
        }
        let pending = exact_undo(&fixture.screen, token);
        let notice = fixture.screen.status.notice().map(str::to_owned);
        drop(fixture.screen.split_answer(
            pending,
            Ok(SplitReply::Undo(SplitUndoResponse {
                view_revision: SplitViewRevision(3),
                rules_revision: RulesRevision(3),
            })),
        ));
        assert_eq!(writes(&fixture.screen), 0);
        if newer_ordinary {
            assert_eq!(fixture.screen.status.notice(), notice.as_deref());
        }
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_parent_undo_rejects_a_wrong_reply_kind_or_wrong_identity() {
    for wrong_kind in [false, true] {
        let mut fixture = Fixture::new().await;
        let seq = dispatch(&mut fixture.screen, route_command());
        let reply = if wrong_kind {
            SplitReply::Reset(SplitRulesResetResponse {
                view_revision: SplitViewRevision(2),
                rules_revision: RulesRevision(2),
                undo_token: UndoToken::new(),
            })
        } else {
            let SplitReply::Route(mut reply) = committed() else {
                unreachable!()
            };
            reply.selected_outcomes.clear();
            SplitReply::Route(reply)
        };
        drop(fixture.screen.split_answer(seq, Ok(reply)));
        assert!(undo(&mut fixture.screen).is_empty());
        assert_eq!(writes(&fixture.screen), 0);
        assert!(!fixture.screen.split_undo_available());
        fixture.stop().await;
    }
}

async fn pending_commit(fixture: &mut Fixture, reset: bool) -> u64 {
    let mut ui = route_ui(fixture).await;
    let effect = if reset {
        let SplitCommand::Route(request) = route_command() else {
            unreachable!()
        };
        ui.open_rules(
            request.threads[0].clone(),
            SplitRulesListResponse {
                revision: request.expected_revision,
                view_revision: SplitViewRevision(1),
                rules_revision: request.expected_rules_revision,
                routing_sender: None,
                applicable_rules: Vec::new(),
                question_versions: Default::default(),
                resolutions: Default::default(),
            },
        );
        ui.reset_rules(None, SplitScope::Conversation).unwrap()
    } else {
        ui.submit_route().unwrap()
    };
    assert!(ui.is_busy());
    let ticket = effect.ticket;
    fixture.screen.split.manager = Some((17, ui));
    drop(fixture.screen.split_manager_outcome(
        17,
        UiOutcome {
            effect: Some(effect),
            ..UiOutcome::default()
        },
    ));
    *fixture.screen.split.pending.iter().find(|(_, pending)| {
        matches!(pending, Pending::Manage { ticket: actual, .. } if *actual == ticket)
    }).unwrap().0
}

#[tokio::test]
async fn split_parent_undo_closed_failed_commit_reports_unconfirmed() {
    for reset in [false, true] {
        let mut fixture = Fixture::new().await;
        let seq = pending_commit(&mut fixture, reset).await;
        drop(fixture.screen.update(Msg::Key(key(KeyCode::Esc))));
        assert!(
            fixture.screen.split.manager.is_none(),
            "actual pending Escape closes"
        );
        drop(
            fixture
                .screen
                .split_answer(seq, Err(OpError::internal("synthetic lost reply"))),
        );
        assert_eq!(
            fixture.screen.status.notice(),
            Some("Split choices were not confirmed. Open routing rules to review.")
        );
        assert!(!fixture.screen.split_undo_available());
        assert!(undo(&mut fixture.screen).is_empty());
        assert_eq!(writes(&fixture.screen), 0, "no replay or invented token");
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_parent_undo_closed_older_failure_preserves_newer_status() {
    for reset in [false, true] {
        let mut fixture = Fixture::new().await;
        let seq = pending_commit(&mut fixture, reset).await;
        drop(fixture.screen.update(Msg::Key(key(KeyCode::Esc))));
        ordinary(&mut fixture).await;
        let notice = fixture.screen.status.notice().map(str::to_owned);
        drop(
            fixture
                .screen
                .split_answer(seq, Err(OpError::internal("synthetic failure"))),
        );
        assert_eq!(fixture.screen.status.notice(), notice.as_deref());
        assert!(!fixture.screen.split_undo_available());
        assert!(
            undo(&mut fixture.screen).is_empty(),
            "ordinary call is pending"
        );
        assert_eq!(fixture.screen.status.notice(), Some("undoing…"));
        assert_eq!(writes(&fixture.screen), 0);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_parent_undo_mounted_failure_keeps_draft_and_error() {
    for reset in [false, true] {
        let mut fixture = Fixture::new().await;
        let seq = pending_commit(&mut fixture, reset).await;
        drop(
            fixture
                .screen
                .split_answer(seq, Err(OpError::internal("synthetic lost reply"))),
        );
        let ui = &fixture.screen.split.manager.as_ref().unwrap().1;
        assert!(!ui.is_busy());
        assert!(ui.error().is_some());
        if reset {
            assert_eq!(ui.page(), crate::tui::screens::mail::splits::Page::Rules);
        } else {
            let draft = ui.route().expect("the route draft remains available");
            let SplitCommand::Route(request) = route_command() else {
                unreachable!()
            };
            assert_eq!(draft.threads, request.threads);
            assert_eq!(draft.destination, request.destination_split_id);
        }
        assert_eq!(writes(&fixture.screen), 0);
        assert!(!fixture.screen.split_undo_available());
        fixture.stop().await;
    }
}
