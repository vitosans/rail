//! Parent scheduler and failure recovery, with transport results held at typed boundaries.
//! The failure-text oracle is expected to fail before the repair; execution is a runner gate.

use super::*;
use crate::tui::data::{ScopeChoice, Timer};
use crate::tui::screens::mail::selection::Picked;
use crate::tui::screens::mail::splits::{ManageAction, Page};
use rail_core::config::Icons;

const FAILED: &str = "Split choices could not be refreshed.";
const REFRESHING: &str = "Refreshing split choices...";

fn event(screen: &mut MailScreen, value: MailEvent) -> Vec<Effect> {
    screen.update(Msg::Task(TaskResult::Mail(value)))
}

async fn ready() -> Fixture {
    ready_at_floor(0).await
}

async fn ready_at_floor(minimum_view: i64) -> Fixture {
    let mut fixture = Fixture::new().await;
    let screen = &mut fixture.screen;
    let initial = screen.read_split_snapshot();
    settle(screen, initial).await;
    if minimum_view > screen.split.known_revision {
        let mut floor = screen.split.snapshot.clone().unwrap();
        floor.view_revision = SplitViewRevision(minimum_view);
        install_setup_listing(screen, floor);
    }
    let mut value = listing(screen.split.snapshot.clone().unwrap());
    value.view_revision = SplitViewRevision(screen.split.known_revision);
    install_setup_listing(screen, value);
    open_move(screen);
    accept_preview(screen);
    fixture
}

fn install_setup_listing(screen: &mut MailScreen, value: SplitListResponse) {
    // Explicit fixture setup; automatic invalidation uses the scheduler below.
    let view = value.view_revision;
    let read = screen.read_split_snapshot();
    assert_eq!(read.len(), 1);
    drop(read);
    let seq = screen.split.latest_list;
    let effects = reply(screen, seq, Ok(SplitReply::List(value)));
    assert!(
        screen.split.snapshot_current,
        "setup List rejected: supplied={view:?}, known={}, due={}",
        screen.split.known_revision, screen.split.snapshot_due
    );
    assert!(!screen.split.snapshot_due && !list_pending(screen));
    assert_eq!(screen.split.known_revision, view.0);
    assert!(
        effects.is_empty(),
        "accepted setup List starts no other work"
    );
}

fn assert_public_move_ready(screen: &MailScreen) {
    assert!(screen.split.snapshot_current && !screen.split.snapshot_due);
    assert!(!list_pending(screen));
    assert!(screen.split_action_available(Action::SplitMove));
    assert!(!screen.split_control_busy());
    let targets = screen.targets();
    assert_eq!(targets.len(), 1, "one selected immutable target");
    assert_eq!(targets[0].0, thread().thread_id);
    assert_eq!(targets[0].1.account_id, thread().account_id);
    assert_eq!(targets[0].1.split_ref.as_ref(), Some(&thread()));
}

fn open_move(screen: &mut MailScreen) {
    assert!(screen.split.manager.is_none());
    screen.scope = ScopeChoice::Split {
        id: id(1),
        name: "Billing".into(),
    };
    screen.actions.selection.clear();
    screen.actions.selection.add(&[(
        thread().thread_id,
        Picked {
            account_id: thread().account_id,
            starred: false,
            unread: true,
            split_ref: Some(thread()),
        },
    )]);
    assert_public_move_ready(screen);
    let capture = screen.act(Action::SplitMove);
    assert_eq!(capture.len(), 1, "a new public Move captures its targets");
    drop(capture);
    let captured = SplitEvent::Captured {
        invocation: screen.split.public_invocation,
        result: Ok(crate::tui::data::split_jobs::CaptureRead::Current),
    };
    let jobs = event(screen, MailEvent::Split(Box::new(captured)));
    assert_eq!(jobs.len(), 1, "the parent requests singleton Rules");
    drop(jobs);
    finish_rules(screen);
}

fn finish_rules(screen: &mut MailScreen) {
    let seq = screen
        .split
        .pending
        .iter()
        .find_map(|(seq, pending)| matches!(pending, Pending::Rules { .. }).then_some(*seq))
        .unwrap();
    let value = screen.split.snapshot.clone().unwrap();
    drop(reply(screen, seq, Ok(SplitReply::Rules(rules(&value)))));
    let route = screen
        .split
        .manager
        .as_mut()
        .unwrap()
        .1
        .route_mut()
        .unwrap();
    route.destination = Some(id(2));
    assert!(route.set_scope(SplitScope::Domain));
    route.focus = RouteFocus::Submit;
}

fn accept_preview(screen: &mut MailScreen) {
    let seq = start_preview(screen, false);
    let mut answer = preview(SplitScope::Domain);
    answer.view_revision = screen.split.snapshot.as_ref().unwrap().view_revision;
    drop(reply(screen, seq, Ok(SplitReply::Preview(answer))));
    assert_ready(screen, SplitScope::Domain);
}

fn notice(screen: &mut MailScreen, status: bool) {
    let value = if status {
        let current = &screen.split.snapshot.as_ref().unwrap().service_status;
        DaemonEvent::SplitStatus(SplitStatusNotice {
            state: SplitFeatureState::Ready,
            pending_count: current.pending_count + 1,
            error_count: current.error_count,
            next_retry_at: current.next_retry_at,
        })
    } else {
        DaemonEvent::SplitChanged(SplitChangedNotice {
            view_revision: SplitViewRevision(screen.split.known_revision + 1),
        })
    };
    drop(event(screen, MailEvent::Daemon(value)));
}

fn timer(screen: &mut MailScreen, token: u64) -> Vec<Effect> {
    event(
        screen,
        MailEvent::Timer {
            token,
            kind: Timer::Requery,
        },
    )
}

fn fire_requery(screen: &mut MailScreen) -> u64 {
    fire_requery_for(screen, true)
}

fn fire_requery_for(screen: &mut MailScreen, mail: bool) -> u64 {
    assert!(screen.requery_pending, "a real notice scheduled this timer");
    let token = screen.requery_token;
    assert!(timer(screen, token.wrapping_add(1)).is_empty());
    assert!(
        screen.requery_pending,
        "a stale timer cannot consume the refresh"
    );
    let jobs = timer(screen, token);
    assert_eq!(jobs.len(), 1 + usize::from(mail));
    assert_eq!(screen.refreshing.is_some(), mail);
    drop(jobs);
    assert!(!screen.requery_pending);
    assert!(
        timer(screen, token).is_empty(),
        "no repeated timer dispatch"
    );
    let lists: Vec<_> = screen
        .split
        .pending
        .iter()
        .filter_map(|(seq, pending)| {
            matches!(pending, Pending::List { epoch } if *epoch == screen.split.epoch)
                .then_some(*seq)
        })
        .collect();
    assert_eq!(lists, vec![screen.split.latest_list]);
    assert!(!screen.split.snapshot_due);
    screen.split.latest_list
}

fn finish_mail(screen: &mut MailScreen) {
    let seq = screen
        .refreshing
        .expect("the scheduler started a mail refresh");
    assert!(event(screen, MailEvent::RefreshEnded { seq: seq + 1 }).is_empty());
    assert_eq!(screen.refreshing, Some(seq));
    drop(event(screen, MailEvent::RefreshEnded { seq }));
    assert!(screen.refreshing.is_none());
}

fn current_value(screen: &MailScreen) -> SplitListResponse {
    let mut value = screen.split.snapshot.clone().unwrap();
    value.view_revision = SplitViewRevision(screen.split.known_revision);
    if let Some((state, pending, errors, retry)) = screen.split.last_status {
        value.feature_state = state;
        value.service_status.pending_count = pending;
        value.service_status.error_count = errors;
        value.service_status.next_retry_at = retry;
    }
    value
}

fn accept_list(screen: &mut MailScreen, seq: u64) {
    let value = current_value(screen);
    drop(reply(screen, seq, Ok(SplitReply::List(value))));
    assert!(screen.split.snapshot_current);
    assert!(!screen.split.snapshot_due && !list_pending(screen));
}

fn request(screen: &mut MailScreen, active: bool, status: bool) -> u64 {
    if active {
        notice(screen, false);
        let seq = fire_requery(screen);
        accept_list(screen, seq);
        accept_preview(screen);
        assert!(screen.refreshing.is_some());
    }
    notice(screen, status);
    assert!(!screen.split.snapshot_current);
    assert!(screen.split.snapshot_due && !list_pending(screen));
    if active {
        assert!(screen.dirty_again && !screen.requery_pending);
        finish_mail(screen);
    }
    let seq = fire_requery_for(screen, !status);
    if !status {
        finish_mail(screen);
    }
    seq
}

fn fail_list(screen: &mut MailScreen, seq: u64, wrong_kind: bool) {
    let result = if wrong_kind {
        Ok(SplitReply::Preview(preview(SplitScope::Domain)))
    } else {
        Err(OpError::internal("synthetic List failure"))
    };
    assert!(reply(screen, seq, result).is_empty());
}

fn assert_draft_retired(screen: &MailScreen) {
    let ui = &screen.split.manager.as_ref().unwrap().1;
    let route = ui.route().unwrap();
    assert_eq!(route.threads, vec![thread()]);
    assert_eq!(route.source, Some(id(1)));
    assert_eq!(route.destination, Some(id(2)));
    assert_eq!(route.scope, SplitScope::Domain);
    assert!(route.preview.is_none());
    assert!(!screen.split_undo_available());
}

fn assert_failed(screen: &mut MailScreen) {
    let drawn = frame(screen);
    assert!(
        drawn.contains(FAILED),
        "new baseline-failure oracle: {drawn}"
    );
    assert!(
        !drawn.contains(REFRESHING),
        "no queued/inflight refresh: {drawn}"
    );
    assert!(!screen.split.snapshot_current && !screen.split.snapshot_due);
    assert!(!screen.requery_pending && !list_pending(screen));
    assert_draft_retired(screen);
    assert!(screen.update(Msg::Key(key(KeyCode::Enter))).is_empty());
    assert!(
        screen.split.pending.is_empty(),
        "no Route or orphan request"
    );
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_elevated_floor_preserves_public_capture() {
    let mut fixture = ready_at_floor(7).await;
    let screen = &mut fixture.screen;
    let floor = screen.split.known_revision;
    assert!(floor >= 7);
    for _ in 0..2 {
        assert!(screen.update(Msg::Key(key(KeyCode::Esc))).is_empty());
    }
    assert!(screen.split.manager.is_none());
    let stale = listing(screen.split.snapshot.clone().unwrap());
    assert!(
        stale.view_revision.0 < floor,
        "the original hardcoded response"
    );
    let read = screen.read_split_snapshot();
    assert_eq!(read.len(), 1);
    drop(read);
    let seq = screen.split.latest_list;
    drop(reply(screen, seq, Ok(SplitReply::List(stale))));
    assert_eq!(screen.split.known_revision, floor);
    assert!(!screen.split.snapshot_current && screen.split.snapshot_due);
    assert!(
        screen.act(Action::SplitMove).is_empty(),
        "stale List cannot capture"
    );
    assert!(screen.split.manager.is_none() && screen.split.pending.is_empty());
    let next = fire_requery_for(screen, false);
    accept_list(screen, next);
    open_move(screen);
    accept_preview(screen);
    commit_status_preview_once(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_current_error_and_wrong_kind() {
    for active in [false, true] {
        for status in [false, true] {
            for wrong_kind in [false, true] {
                let mut fixture = ready().await;
                let seq = request(&mut fixture.screen, active, status);
                fail_list(&mut fixture.screen, seq, wrong_kind);
                assert_failed(&mut fixture.screen);
                fixture.stop().await;
            }
        }
    }
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_recovers_in_place_without_replay() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    let seq = request(screen, false, false);
    fail_list(screen, seq, false);
    assert_failed(screen);
    notice(screen, false);
    let next = fire_requery(screen);
    assert!(!frame(screen).contains(FAILED), "a real new List started");
    finish_mail(screen);
    accept_list(screen, next);
    assert_draft_retired(screen);
    assert!(frame(screen).contains("> Preview"));
    accept_preview(screen);
    commit_status_preview_once(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_public_manage_recovery_is_new_intent() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    let old_instance = screen.split.manager.as_ref().unwrap().0;
    let seq = request(screen, false, true);
    fail_list(screen, seq, false);
    assert_failed(screen);
    assert!(screen.update(Msg::Key(key(KeyCode::Esc))).is_empty());
    let ui = &screen.split.manager.as_ref().unwrap().1;
    assert_eq!(ui.page(), Page::Manage);
    assert!(ui.route().is_none(), "Escape cancels this draft");
    assert!(screen.update(Msg::Key(key(KeyCode::Esc))).is_empty());
    assert!(screen.split.manager.is_none());
    assert!(
        screen.act(Action::SplitMove).is_empty(),
        "Move cannot refresh"
    );
    let jobs = screen.act(Action::SplitManage);
    assert_eq!(jobs.len(), 1, "the public Manage action requests List");
    drop(jobs);
    let current = screen.split.latest_list;
    accept_list(screen, current);
    assert_eq!(
        screen.split.manager.as_ref().unwrap().1.page(),
        Page::Manage
    );
    assert!(screen.update(Msg::Key(key(KeyCode::Esc))).is_empty());
    open_move(screen);
    assert_ne!(screen.split.manager.as_ref().unwrap().0, old_instance);
    accept_preview(screen);
    commit_status_preview_once(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_coalesced_work_is_not_failed() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    notice(screen, false);
    let first = fire_requery(screen);
    notice(screen, false);
    assert!(screen.split.snapshot_due && screen.dirty_again);
    fail_list(screen, first, false);
    assert!(!frame(screen).contains(FAILED));
    assert!(frame(screen).contains(REFRESHING));
    assert!(!list_pending(screen));
    finish_mail(screen);
    let next = fire_requery(screen);
    assert_ne!(first, next);
    finish_mail(screen);
    accept_list(screen, next);
    assert_draft_retired(screen);
    accept_preview(screen);
    assert!(reply(screen, first, Err(OpError::internal("old failure"))).is_empty());
    assert_ready(screen, SplitScope::Domain);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_stale_list_keeps_recovery_fenced() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    let stale = screen.split.snapshot.clone().unwrap();
    let first = request(screen, false, false);
    fail_list(screen, first, false);
    assert_failed(screen);
    notice(screen, false);
    let next = fire_requery(screen);
    finish_mail(screen);
    drop(reply(screen, next, Ok(SplitReply::List(stale))));
    assert!(!screen.split.snapshot_current && screen.split.snapshot_due);
    assert!(screen.requery_pending && !list_pending(screen));
    assert!(
        !frame(screen).contains(FAILED),
        "newer refresh remains queued"
    );
    assert!(frame(screen).contains(REFRESHING));
    assert_draft_retired(screen);
    assert!(screen.update(Msg::Key(key(KeyCode::Enter))).is_empty());
    let current = fire_requery_for(screen, false);
    accept_list(screen, current);
    assert_draft_retired(screen);
    accept_preview(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_old_epoch_does_not_replace_recovery() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    let old = request(screen, false, false);
    drop(event(
        screen,
        MailEvent::Daemon(DaemonEvent::Lost(OpError::internal("synthetic disconnect"))),
    ));
    assert!(!list_pending(screen));
    drop(event(
        screen,
        MailEvent::Daemon(DaemonEvent::Connected(vec![])),
    ));
    let next = fire_requery(screen);
    assert_ne!(old, next);
    finish_mail(screen);
    accept_list(screen, next);
    assert!(reply(screen, old, Err(OpError::internal("old epoch"))).is_empty());
    assert!(!frame(screen).contains(FAILED));
    assert!(screen.split.snapshot_current);
    accept_preview(screen);
    fixture.stop().await;
}

fn begin_write(screen: &mut MailScreen, reset: bool) -> u64 {
    if reset {
        let value = screen.split.snapshot.clone().unwrap();
        let (instance, ui) = screen.split.manager.as_mut().unwrap();
        ui.open_rules(thread(), rules(&value));
        let effect = ui
            .reset_rules(Some(id(2)), SplitScope::Conversation)
            .unwrap();
        let instance = *instance;
        let jobs = screen.split_manager_outcome(
            instance,
            UiOutcome {
                effect: Some(effect),
                ..UiOutcome::default()
            },
        );
        assert_eq!(jobs.len(), 1);
        drop(jobs);
    } else {
        commit_status_preview_once(screen);
    }
    manager_seq(screen, true)
}

fn write_reply(reset: bool, token: UndoToken, view: SplitViewRevision) -> SplitReply {
    if reset {
        SplitReply::Reset(SplitRulesResetResponse {
            view_revision: view,
            rules_revision: RulesRevision(2),
            undo_token: token,
        })
    } else {
        SplitReply::Route(SplitRouteResponse {
            view_revision: view,
            rules_revision: RulesRevision(2),
            undo_token: token,
            affected_conversations: count(SplitScope::Domain),
            selected_outcomes: vec![outcome(SplitScope::Domain)],
        })
    }
}

fn commit_notice(reset: bool, close: bool) -> &'static str {
    match (reset, close) {
        (_, true) => "Split choices saved. Undo",
        (true, false) => "Split choices reset. Review routing rules for the current source.",
        (false, false) => "Split choices saved. Refreshing the current result.",
    }
}

async fn pending_write_survives(reset: bool, close: bool, minimum_view: i64) {
    let mut fixture = ready_at_floor(minimum_view).await;
    let screen = &mut fixture.screen;
    let commit = begin_write(screen, reset);
    let list = request(screen, false, false);
    fail_list(screen, list, false);
    assert!(frame(screen).contains(FAILED));
    assert!(screen.split.manager.as_ref().unwrap().1.is_busy());
    assert!(screen.split.pending.contains_key(&commit));
    if close {
        assert!(screen.update(Msg::Key(key(KeyCode::Esc))).is_empty());
        assert!(
            screen.split.manager.is_none(),
            "pending close takes one Escape"
        );
        assert!(screen.split.pending.contains_key(&commit));
    }
    let token = UndoToken::new();
    let committed_view = SplitViewRevision(screen.split.known_revision.checked_add(1).unwrap());
    let answer = write_reply(reset, token, committed_view);
    drop(reply(screen, commit, Ok(answer)));
    assert_eq!(screen.status.notice(), Some(commit_notice(reset, close)));
    assert!(screen.split_undo_available());
    let jobs = screen.act(Action::GlobalUndo);
    assert_eq!(jobs.len(), 1);
    drop(jobs);
    let undo = undo_seq(screen, token);
    let current = screen.split.latest_list;
    fail_list(screen, current, false);
    assert!(screen.split.pending.contains_key(&undo));
    drop(reply(
        screen,
        undo,
        Ok(SplitReply::Undo(SplitUndoResponse {
            view_revision: SplitViewRevision(committed_view.0.checked_add(1).unwrap()),
            rules_revision: RulesRevision(3),
        })),
    ));
    assert!(!screen.split.pending.contains_key(&undo));
    assert_eq!(screen.status.notice(), Some("Split choices restored."));
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_preserves_route_reset_and_undo() {
    for floor in [0, 7] {
        for reset in [false, true] {
            for close in [false, true] {
                pending_write_survives(reset, close, floor).await;
            }
        }
    }
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_fence_disconnect_and_reconnect() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    let seq = request(screen, false, false);
    fail_list(screen, seq, false);
    screen.split.manager.as_mut().unwrap().1.require_snapshot();
    assert_failed(screen);
    drop(event(
        screen,
        MailEvent::Daemon(DaemonEvent::Lost(OpError::internal(
            "synthetic disconnect after List failure",
        ))),
    ));
    assert_failed(screen);
    drop(event(
        screen,
        MailEvent::Daemon(DaemonEvent::Connected(vec![])),
    ));
    assert!(
        frame(screen).contains(FAILED),
        "queued mail work is not a List"
    );
    let next = fire_requery(screen);
    assert!(!frame(screen).contains(FAILED));
    finish_mail(screen);
    accept_list(screen, next);
    accept_preview(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_no_dispatch_and_existing_list() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    let seq = request(screen, false, false);
    fail_list(screen, seq, false);
    let link = std::mem::replace(
        &mut screen.ctx.link,
        DaemonLink::fake(Arc::new(FakeDaemon::default())),
    );
    assert!(
        screen.read_split_snapshot().is_empty(),
        "no transport effect"
    );
    assert_failed(screen);
    screen.ctx.link = link;
    let jobs = screen.read_split_snapshot();
    assert_eq!(jobs.len(), 1, "explicit real transport attempt");
    drop(jobs);
    let first = screen.split.latest_list;
    assert!(!frame(screen).contains(FAILED));
    assert!(
        screen.read_split_snapshot().is_empty(),
        "reuse the current List"
    );
    assert_eq!(screen.split.latest_list, first);
    assert!(screen.split.snapshot_due && list_pending(screen));
    let value = current_value(screen);
    drop(reply(screen, first, Ok(SplitReply::List(value))));
    assert!(
        !screen.split.snapshot_current,
        "coalesced work remains fenced"
    );
    let next = fire_requery_for(screen, false);
    accept_list(screen, next);
    assert_draft_retired(screen);
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_local_delete_is_not_a_list() {
    let mut fixture = ready().await;
    let screen = &mut fixture.screen;
    screen
        .split
        .manager
        .as_mut()
        .unwrap()
        .1
        .manage(ManageAction::Delete);
    assert!(screen.update(Msg::Key(key(KeyCode::Tab))).is_empty());
    let jobs = screen.update(Msg::Key(key(KeyCode::Enter)));
    assert_eq!(jobs.len(), 1);
    drop(jobs);
    let seq = manager_seq(screen, false);
    let Pending::Manage { ticket, .. } = &screen.split.pending[&seq] else {
        panic!("the parent owns the held Delete");
    };
    let ticket = *ticket;
    let list = request(screen, false, false);
    fail_list(screen, list, false);
    let ui = &mut screen.split.manager.as_mut().unwrap().1;
    // Observe the local projection before the parent can start a real replacement List.
    let outcome = ui.finish(
        ticket,
        Ok(SplitReply::Delete(SplitDeleteResponse {
            revision: ConfigRevision::from_bytes(b"local-delete"),
            state: SplitApplyState::Applied,
        })),
    );
    assert!(outcome.refresh && outcome.effect.is_none());
    assert!(
        ui.snapshot
            .definitions
            .iter()
            .all(|value| value.id != id(1))
    );
    assert!(
        ui.manage(ManageAction::Toggle).is_none(),
        "snapshot still fenced"
    );
    let drawn = frame(screen);
    assert!(drawn.contains(FAILED), "{drawn}");
    assert!(!drawn.contains(REFRESHING));
    fixture.stop().await;
}

#[tokio::test]
async fn split_parent_preview_refresh_failure_renders_90x24_150x40_and_tiny() {
    let mut fixture = ready().await;
    let seq = request(&mut fixture.screen, false, false);
    fail_list(&mut fixture.screen, seq, false);
    let ui = &fixture.screen.split.manager.as_ref().unwrap().1;
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (width, height) in [
            (90, 24),
            (150, 40),
            (120, 40),
            (40, 10),
            (0, 3),
            (1, 3),
            (3, 3),
            (1, 1),
        ] {
            let drawn = snapshot(width, height, |frame| {
                ui.view(frame, frame.area(), &Theme::default(), icons);
            });
            if width >= 90 {
                assert!(drawn.contains(FAILED), "{width}x{height}: {drawn}");
                assert!(drawn.contains("Manage splits to try again."));
                assert!(!drawn.contains(REFRESHING));
            }
        }
    }
    fixture.stop().await;
}
