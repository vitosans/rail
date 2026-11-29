//! Public action -> immutable real selection -> group review -> one shared Undo.

use super::*;
use crate::tui::{test_util::snapshot, theme::Theme};
use rail_core::splits::{
    ResolutionKind, ResolutionSource, RouteOutcome, SplitResolution, UndoToken,
};

fn select_both(f: &mut CaptureFixture) {
    for thread in &f.targets {
        f.screen.actions.selection.add(&[(
            thread.thread_id,
            Picked {
                account_id: thread.account_id,
                starred: false,
                unread: true,
                split_ref: Some(thread.clone()),
            },
        )]);
    }
}

fn frame(f: &CaptureFixture) -> String {
    snapshot(80, 27, |frame| f.screen.view(frame, &Theme::default()))
}

fn manager_seq(screen: &MailScreen) -> u64 {
    let seq: Vec<_> = screen
        .split
        .pending
        .iter()
        .filter_map(|(seq, pending)| matches!(pending, Pending::Manage { .. }).then_some(*seq))
        .collect();
    assert_eq!(seq.len(), 1);
    seq[0]
}

fn review(f: &CaptureFixture) -> SplitTeachBulkReadResponse {
    let snapshot = listing();
    SplitTeachBulkReadResponse {
        split_id: snapshot.definitions[0].id,
        revision: snapshot.revision,
        rules_revision: snapshot.rules_revision,
        epoch: crate::tui::screens::mail::splits::test_teach_epoch(),
        rows: f
            .targets
            .iter()
            .enumerate()
            .map(|(i, thread)| SplitTeachBulkRow {
                thread: thread.clone(),
                subject: format!("Marked conversation {i}"),
                review_token: ConfigRevision::from_bytes(&[i as u8]),
                can_learn: i == 0,
                proposal: None,
            })
            .collect(),
    }
}

fn group_commit(f: &CaptureFixture, token: UndoToken) -> SplitReply {
    SplitReply::Route(SplitRouteResponse {
        view_revision: SplitViewRevision(1),
        rules_revision: RulesRevision(1),
        undo_token: token,
        affected_conversations: 2,
        selected_outcomes: f
            .targets
            .iter()
            .map(|thread| RouteOutcome {
                thread: thread.clone(),
                source_resolution: None,
                requested_effect_applied: true,
                destination_resolution: Some(SplitResolution {
                    kind: ResolutionKind::Included,
                    source: ResolutionSource::Conversation,
                    probability: None,
                    removal_safe: true,
                }),
            })
            .collect(),
    })
}

#[tokio::test]
async fn split_bulk_teach_captures_marks_and_one_undo_even_if_dialog_closes_mid_save() {
    for close in [false, true] {
        let mut f = CaptureFixture::new();
        let read = submit_marked_review(&mut f);
        let save = manager_seq(&f.screen);
        if close {
            drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
            f.select(0); // A new mark on the same conversation belongs to the next action.
        }
        let token = UndoToken::new();
        let answer = group_commit(&f, token);
        drop(f.screen.split_answer(save, Ok(answer)));
        assert_eq!(f.screen.actions.selection.len(), usize::from(close));
        assert_group_undo_available(&f, close);
        let undo = key(KeyCode::Char(if close { 'z' } else { 'u' }));
        assert_eq!(f.screen.update(Msg::Key(undo)).len(), 1);
        assert!(f.screen.update(Msg::Key(undo)).is_empty());
        let seq = assert_group_undo_request(&f, &read, token);
        drop(f.screen.split_answer(
            seq,
            Ok(SplitReply::Undo(SplitUndoResponse {
                view_revision: SplitViewRevision(2),
                rules_revision: RulesRevision(2),
            })),
        ));
        if !close {
            let undone = frame(&f);
            assert!(
                undone.contains("Group undone.") && !undone.contains("u Undo group"),
                "{undone}"
            );
        }
        assert_eq!(
            f.screen.actions.selection.len(),
            usize::from(close),
            "Undo restores filing only"
        );
    }
}

fn submit_marked_review(f: &mut CaptureFixture) -> SplitTeachBulkReadResponse {
    select_both(f);
    assert!(f.screen.act(Action::SplitExplain).is_empty());
    assert!(frame(f).contains("Choose a split for 2 selected conversations."));
    f.select(1); // Underlying list status may change while the captured dialog is open.
    assert_eq!(f.screen.update(Msg::Key(key(KeyCode::Enter))).len(), 1);
    let read_seq = manager_seq(&f.screen);
    let read = review(f);
    drop(
        f.screen
            .split_answer(read_seq, Ok(SplitReply::TeachBulkRead(read.clone()))),
    );
    let shown = frame(f);
    assert!(
        shown.contains("Reviewed 2/2") && shown.contains("File only."),
        "{shown}"
    );
    drop(f.screen.update(Msg::Resize(20, 5)));
    assert!(
        f.screen
            .update(Msg::Key(key(KeyCode::Char('i'))))
            .is_empty()
    );
    assert!(frame(f).contains("Reviewed 2/2"));
    assert_eq!(f.screen.actions.selection.len(), 1, "review retains marks");
    assert_eq!(f.screen.update(Msg::Key(key(KeyCode::Char('i')))).len(), 1);
    assert!(
        f.screen.actions.selection.is_empty(),
        "submission consumes the reviewed marks"
    );
    read
}

fn assert_group_undo_available(f: &CaptureFixture, closed: bool) {
    if closed {
        assert!(
            f.screen
                .palette_entries()
                .iter()
                .any(|entry| entry.text == "Undo group teaching")
        );
    } else {
        let saved = frame(f);
        for label in [
            "Saved 2 conversations.",
            "Unsigned examples saved: 1",
            "Filed only: 1",
            "u Undo group",
        ] {
            assert!(saved.contains(label), "{label}\n{saved}");
        }
    }
}

fn assert_group_undo_request(
    f: &CaptureFixture,
    read: &SplitTeachBulkReadResponse,
    token: UndoToken,
) -> u64 {
    let pending: Vec<_> = f
        .screen
        .split
        .pending
        .iter()
        .filter_map(|(seq, pending)| match pending {
            Pending::Undo {
                request: UndoRequest::TeachBulk(req),
                ..
            } => Some((*seq, req)),
            _ => None,
        })
        .collect();
    assert_eq!(pending.len(), 1);
    let (seq, req) = pending[0];
    assert_eq!(req.threads, f.targets);
    assert_eq!(req.split_id, read.split_id);
    assert_eq!(req.expected_epoch, read.epoch);
    assert_eq!(req.expected_rules_revision, RulesRevision(1));
    assert_eq!(req.undo_token, token);
    seq
}

#[tokio::test]
async fn split_bulk_teach_canceled_initial_list_never_opens_the_picker() {
    let mut f = CaptureFixture::new();
    select_both(&mut f);
    f.screen.split.definitions_current = false;
    f.screen.split.snapshot_current = false;
    drop(f.screen.act(Action::SplitExplain));
    assert!(frame(&f).contains("Loading split choices for 2 selected conversations"));
    drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
    drop(f.screen.split_listed(listing()));
    assert!(!f.screen.split_overlay_open());
    assert!(f.screen.split.manager.is_none());
    assert_eq!(
        f.screen.actions.selection.len(),
        2,
        "cancel retains both marks"
    );
}

#[tokio::test]
async fn split_bulk_teach_refuses_an_oversized_group_without_truncation() {
    let mut f = CaptureFixture::new();
    for index in 2..=(MAX_TEACH_BULK_THREADS as i64 + 1) {
        let mut target = f.targets[0].clone();
        target.thread_id = index;
        f.screen.actions.selection.add(&[(
            index,
            Picked {
                account_id: target.account_id,
                starred: false,
                unread: true,
                split_ref: Some(target),
            },
        )]);
    }
    assert!(f.screen.act(Action::SplitExplain).is_empty());
    assert!(!f.screen.split_overlay_open());
    assert!(
        f.screen
            .status
            .notice()
            .is_some_and(|s| s.contains("up to 32"))
    );
    assert_eq!(f.screen.targets().len(), MAX_TEACH_BULK_THREADS + 1);
}
