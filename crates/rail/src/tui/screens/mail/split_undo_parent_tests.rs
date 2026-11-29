//! Parent response-ordering unit cases. Typed replies are injected here; durable routing
//! and Undo are covered separately by real IPC and the terminal acceptance journey.

use rail_core::ops::Action as MailAction;
use rail_core::splits::{ConfigRevision, RulesRevision, SplitScope, SplitViewRevision, UndoToken};
use rail_core::splits::{ResolutionKind, ResolutionSource, RouteOutcome, SplitResolution};
use rail_core::store::view::PageAt;

use super::*;
use crate::tui::data::splits_link::SplitEffect;
use crate::tui::screens::mail::Place;
use crate::tui::screens::mail::selection::Picked;

#[path = "split_undo_key_tests.rs"]
mod key_tests;

fn route_command() -> SplitCommand {
    SplitCommand::Route(SplitRouteRequest {
        threads: vec![
            serde_json::from_value(serde_json::json!({
                "account_id": 1,
                "account_address": "w@example.com",
                "thread_id": 71,
                "remote_thread_id": "synthetic-71",
                "incarnation": "00000000-0000-4000-8000-000000000071"
            }))
            .unwrap(),
        ],
        source_split_id: None,
        destination_split_id: Some("00000000-0000-4000-8000-000000000001".parse().unwrap()),
        scope: SplitScope::Conversation,
        expected_rules_revision: RulesRevision(1),
        expected_revision: ConfigRevision::from_bytes(b"ordering-fixture"),
    })
}

fn dispatch(screen: &mut MailScreen, command: SplitCommand) -> u64 {
    let effects = screen.split_manager_outcome(
        17,
        UiOutcome {
            effect: Some(SplitEffect { ticket: 1, command }),
            ..UiOutcome::default()
        },
    );
    assert_eq!(effects.len(), 1);
    drop(effects); // Hold the command at dispatch; these tests exercise response ordering.
    screen
        .split
        .pending
        .iter()
        .find_map(|(seq, pending)| {
            matches!(
                pending,
                Pending::Manage {
                    instance: 17,
                    ticket: 1,
                    ..
                }
            )
            .then_some(*seq)
        })
        .unwrap()
}

fn committed() -> SplitReply {
    let SplitCommand::Route(request) = route_command() else {
        unreachable!()
    };
    SplitReply::Route(SplitRouteResponse {
        view_revision: SplitViewRevision(2),
        rules_revision: RulesRevision(2),
        undo_token: UndoToken::new(),
        affected_conversations: 1,
        selected_outcomes: vec![RouteOutcome {
            thread: request.threads[0].clone(),
            source_resolution: None,
            destination_resolution: Some(SplitResolution {
                kind: ResolutionKind::Included,
                source: ResolutionSource::Conversation,
                probability: None,
                removal_safe: true,
            }),
            requested_effect_applied: true,
        }],
    })
}

fn writes(screen: &MailScreen) -> usize {
    screen
        .split
        .pending
        .values()
        .filter(|pending| !matches!(pending, Pending::List { .. }))
        .count()
}

fn committed_with_token() -> (SplitReply, UndoToken) {
    let reply = committed();
    let SplitReply::Route(answer) = &reply else {
        unreachable!()
    };
    let token = answer.undo_token;
    (reply, token)
}

fn exact_undo(screen: &MailScreen, expected: UndoToken) -> u64 {
    let undos: Vec<_> = screen
        .split
        .pending
        .iter()
        .filter_map(|(seq, pending)| {
            if let Pending::Undo {
                request,
                action_seq,
                ..
            } = pending
            {
                assert_eq!(
                    request.token(),
                    expected,
                    "actual typed Undo retains the returned token"
                );
                assert!(*action_seq > 0, "Undo is tied to global action order");
                Some(*seq)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(undos.len(), 1, "exactly one typed Undo request");
    undos[0]
}

fn undo(screen: &mut MailScreen) -> Vec<Effect> {
    screen.mail_action(Action::GlobalUndo).unwrap()
}

async fn ordinary(fixture: &mut Fixture) {
    let read = fixture.screen.read_list(PageAt::First, Place::Top);
    settle(&mut fixture.screen, vec![read]).await;
    let screen = &mut fixture.screen;
    let targets = [(
        71,
        Picked {
            account_id: screen.account_ids[0].expect("actual list read resolved work account"),
            starred: false,
            unread: true,
            split_ref: None,
        },
    )];
    let effects = screen.send_action(MailAction::Archive {}, &targets, true);
    assert_eq!(effects.len(), 1);
    drop(effects);
}

#[tokio::test]
async fn a_refused_split_move_restores_its_exact_marks_without_replacing_a_new_selection() {
    let mut fixture = Fixture::new().await;
    let SplitCommand::Route(route) = route_command() else {
        unreachable!()
    };
    let thread = &route.threads[0];
    let marked = (
        thread.thread_id,
        Picked {
            account_id: thread.account_id,
            starred: false,
            unread: true,
            split_ref: Some(thread.clone()),
        },
    );
    let newer = (
        thread.thread_id + 1,
        Picked {
            split_ref: None,
            ..marked.1.clone()
        },
    );
    for changed in [false, true] {
        fixture.screen.actions.selection.clear();
        fixture
            .screen
            .actions
            .selection
            .add(std::slice::from_ref(&marked));
        let seq = dispatch(&mut fixture.screen, SplitCommand::Route(route.clone()));
        assert!(fixture.screen.actions.selection.is_empty());
        if changed {
            fixture
                .screen
                .actions
                .selection
                .add(std::slice::from_ref(&newer));
        }
        let refusal = OpError::invalid_input("split changed").with_detail("conflict");
        drop(fixture.screen.split_answer(seq, Err(refusal)));
        let expected = if changed { &newer } else { &marked };
        assert_eq!(
            fixture.screen.actions.selection.targets(),
            std::slice::from_ref(expected)
        );
    }
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_waits_for_the_exact_pending_commit_once() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    assert!(undo(&mut fixture.screen).is_empty());
    assert_eq!(fixture.screen.status.notice(), Some("undoing…"));
    assert!(undo(&mut fixture.screen).is_empty());
    let (answer, token) = committed_with_token();
    drop(fixture.screen.split_answer(seq, Ok(answer.clone())));
    let undo_seq = exact_undo(&fixture.screen, token);
    assert_eq!(
        writes(&fixture.screen),
        1,
        "one typed split Undo is pending"
    );
    assert!(fixture.screen.split_answer(seq, Ok(answer)).is_empty());
    assert!(undo(&mut fixture.screen).is_empty());
    assert_eq!(exact_undo(&fixture.screen, token), undo_seq);
    assert_eq!(
        writes(&fixture.screen),
        1,
        "duplicate input cannot dispatch twice"
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_keeps_late_token_after_overlay_close() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    fixture.screen.split.manager = None;
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    assert_eq!(writes(&fixture.screen), 0);
    let effects = undo(&mut fixture.screen);
    assert_eq!(
        effects.len(),
        1,
        "global Undo retains the closed overlay's token"
    );
    assert_eq!(writes(&fixture.screen), 1);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_pending_z_survives_a_newer_ordinary_action() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    assert!(undo(&mut fixture.screen).is_empty());
    ordinary(&mut fixture).await;
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    assert_eq!(
        writes(&fixture.screen),
        1,
        "the older requested Undo still runs"
    );
    assert!(
        undo(&mut fixture.screen).is_empty(),
        "newer ordinary call is pending"
    );
    assert_eq!(
        writes(&fixture.screen),
        1,
        "newer global Undo is not another split Undo"
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_late_token_does_not_replace_newer_ordinary_action() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    ordinary(&mut fixture).await;
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    assert_eq!(
        writes(&fixture.screen),
        0,
        "the old action was never undone"
    );
    assert!(
        undo(&mut fixture.screen).is_empty(),
        "newer ordinary call is pending"
    );
    assert_eq!(fixture.screen.status.notice(), Some("undoing…"));
    assert_eq!(writes(&fixture.screen), 0);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_token_outlives_notice_and_expires_at_six_hundred_seconds() {
    for (elapsed_ticks, expected_effects) in [(41, 1), (2_399, 1), (2_400, 0)] {
        let mut fixture = Fixture::new().await;
        let seq = dispatch(&mut fixture.screen, route_command());
        drop(fixture.screen.split_answer(seq, Ok(committed())));
        fixture.screen.tick += elapsed_ticks;
        assert_eq!(undo(&mut fixture.screen).len(), expected_effects);
        if expected_effects == 0 {
            assert_eq!(fixture.screen.status.notice(), Some("Too late to undo."));
        }
        fixture.stop().await;
    }
}

#[tokio::test]
async fn split_parent_undo_still_enforces_wall_time_expiry() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    fixture.screen.pass_undo_deadline();
    assert!(undo(&mut fixture.screen).is_empty());
    assert_eq!(fixture.screen.status.notice(), Some("Too late to undo."));
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_does_not_invent_a_token_for_a_failed_commit() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    drop(
        fixture
            .screen
            .split_answer(seq, Err(OpError::internal("synthetic failure"))),
    );
    assert!(undo(&mut fixture.screen).is_empty());
    assert_eq!(writes(&fixture.screen), 0);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_preview_does_not_reserve_the_global_action() {
    let mut fixture = Fixture::new().await;
    let SplitCommand::Route(request) = route_command() else {
        unreachable!()
    };
    dispatch(&mut fixture.screen, SplitCommand::Preview(request));
    assert!(undo(&mut fixture.screen).is_empty());
    assert_eq!(fixture.screen.status.notice(), Some("Nothing to undo."));
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_key_reaches_the_shared_order_while_commit_is_pending() {
    let mut fixture = Fixture::new().await;
    let read = fixture.screen.read_split_snapshot();
    settle(&mut fixture.screen, read).await;
    fixture.screen.split.manager = Some((
        17,
        SplitUi::new(
            fixture.screen.split.snapshot.clone().unwrap(),
            rail_core::config::FieldKeys::Basic,
        ),
    ));
    let seq = dispatch(&mut fixture.screen, route_command());
    assert!(
        fixture
            .screen
            .update(Msg::Key(key(KeyCode::Char('z'))))
            .is_empty()
    );
    assert_eq!(fixture.screen.status.notice(), Some("undoing…"));
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    assert_eq!(writes(&fixture.screen), 1);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_palette_offer_uses_the_same_latest_action() {
    let mut fixture = Fixture::new().await;
    let seq = dispatch(&mut fixture.screen, route_command());
    drop(fixture.screen.split_answer(seq, Ok(committed())));
    fixture.screen.tick += 41;
    let entry = fixture
        .screen
        .palette_entries()
        .into_iter()
        .find(|entry| entry.text == "Undo split move")
        .expect("the token remains offered after the short notice");
    assert!(matches!(
        entry.target,
        crate::tui::modals::Target::Action(Action::GlobalUndo)
    ));
    ordinary(&mut fixture).await;
    assert!(
        !fixture
            .screen
            .palette_entries()
            .iter()
            .any(|entry| entry.text == "Undo split move")
    );
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_undo_retains_a_closed_reset_token() {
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
    drop(fixture.screen.split_answer(
        seq,
        Ok(SplitReply::Reset(SplitRulesResetResponse {
            view_revision: SplitViewRevision(2),
            rules_revision: RulesRevision(2),
            undo_token: UndoToken::new(),
        })),
    ));
    assert_eq!(undo(&mut fixture.screen).len(), 1);
    fixture.stop().await;
}
