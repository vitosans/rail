//! Opening Teach me pins the selected conversation across initial reads, refreshes, and reconnects.

use super::*;

fn indexing_list() -> SplitListResponse {
    let mut snapshot = listing();
    snapshot.feature_state = SplitFeatureState::Paused;
    snapshot.service_status.pause_reason = Some(SplitPauseReason::ReconcilePending);
    snapshot
}

#[tokio::test]
async fn split_teach_starts_a_selected_read_before_global_publication() {
    let mut f = CaptureFixture::new();
    let mut indexing = indexing_list();
    indexing.counts.unsorted = None;
    drop(f.screen.split_listed(indexing));

    assert_eq!(
        f.screen.act(Action::SplitExplain).len(),
        1,
        "Teach must read the captured conversation while global counts are pending"
    );
    assert_eq!(
        f.screen.split.opening_teach.as_ref().unwrap().thread,
        f.targets[0]
    );
    assert_eq!(
        f.screen.split.snapshot.as_ref().unwrap().counts.unsorted,
        None
    );
}

#[tokio::test]
async fn split_teach_opens_during_indexing_and_validates_the_original_conversation() {
    use crate::tui::{test_util::snapshot, theme::Theme};

    let mut f = CaptureFixture::new();
    drop(f.screen.split_listed(indexing_list()));
    let original = f.targets[0].clone();
    drop(f.screen.act(Action::SplitExplain));
    for (w, h) in [(1, 3), (40, 12), (90, 24), (150, 40)] {
        let frame = snapshot(w, h, |frame| f.screen.view(frame, &Theme::default()));
        if w >= 40 {
            assert!(
                frame.contains("Teach me") && frame.contains("Indexing"),
                "{frame}"
            );
            assert!(
                frame.contains("Esc") && !frame.contains("i Include"),
                "{frame}"
            );
        }
    }
    for keycode in ['i', 'e', 'u', 'r'] {
        assert!(
            f.screen
                .update(Msg::Key(key(KeyCode::Char(keycode))))
                .is_empty()
        );
    }
    assert_eq!(
        f.screen.split.pending.len(),
        1,
        "only the selected read is pending"
    );
    f.select(1);
    let seq = f.rules_seq();
    drop(f.screen.split_answer(seq, Ok(selected_rules(&original))));
    assert_eq!(
        f.screen.split.manager.as_ref().unwrap().1.teach_thread(),
        Some(&original)
    );
}

#[tokio::test]
async fn split_teach_escape_retires_pending_reads_before_the_next_open() {
    let mut f = CaptureFixture::new();
    let old = f.capture(Action::SplitExplain).await;
    drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
    f.select(1);
    let new = f.capture(Action::SplitExplain).await;
    assert!(deliver(&mut f.screen, old).is_empty());
    assert_eq!(deliver(&mut f.screen, new).len(), 1);
    let held = f.rules_seq();
    drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
    f.select(0);
    let newest = f.capture(Action::SplitExplain).await;
    assert!(f.screen.split_answer(held, Ok(rules())).is_empty());
    assert!(f.screen.split.manager.is_none());
    assert_eq!(
        f.screen.split.opening_teach.as_ref().unwrap().thread,
        f.targets[0]
    );
    drop(deliver(&mut f.screen, newest));
    let seq = f.rules_seq();
    drop(
        f.screen
            .split_answer(seq, Ok(selected_rules(&f.targets[0]))),
    );
    assert_eq!(
        f.screen.split.manager.as_ref().unwrap().1.teach_thread(),
        Some(&f.targets[0])
    );
}

async fn fresh_inbox_selection(f: &mut CaptureFixture) -> (ThreadRef, String) {
    use crate::tui::keys::Keymap;
    use rail_core::store::view::PageAt;

    let text = "[keys]\nsplit_explain = 'f4'\n";
    let path = std::path::Path::new("/test/config.toml");
    let config = rail_core::config::parse(text, path).unwrap();
    f.screen.ctx.keymap =
        Arc::new(Keymap::from_config(&config.keys, config.general.keymap, text, path).unwrap());
    f.store
        .conn()
        .execute("UPDATE split_runtime SET ready=0", [])
        .unwrap();
    f.screen.actions.selection.clear();
    let read = f
        .screen
        .read_list(PageAt::First, crate::tui::screens::mail::Place::Top);
    drop(deliver(&mut f.screen, execute(vec![read]).await));
    let row = f.screen.list.selected().unwrap();
    let target = row
        .split_ref
        .clone()
        .expect("the refreshed Inbox retains the full conversation identity");
    let subject = row.subject.clone();
    assert_eq!(
        f.store
            .thread_detail(target.thread_id)
            .unwrap()
            .unwrap()
            .split_ref,
        Some(target.clone())
    );
    (target, subject)
}

fn assert_teach_opening(screen: &MailScreen, subject: &str) {
    use crate::tui::{test_util::snapshot, theme::Theme};

    let frame = snapshot(90, 24, |frame| screen.view(frame, &Theme::default()));
    assert!(
        frame.contains("Teach me") && frame.contains(subject) && frame.contains("Esc"),
        "{frame}"
    );
    assert!(screen.split.capture.is_none());
}

#[tokio::test]
async fn split_teach_configured_f4_opens_from_a_fresh_inbox_before_the_indexing_list_arrives() {
    use crate::tui::data::DaemonEvent;
    use crate::tui::{test_util::snapshot, theme::Theme};

    for cancel in [true, false] {
        let mut f = CaptureFixture::new();
        let (target, subject) = fresh_inbox_selection(&mut f).await;
        let notice = SplitStatusNotice {
            state: SplitFeatureState::Paused,
            pending_count: 1,
            error_count: 0,
            next_retry_at: None,
        };
        drop(f.screen.on_daemon(DaemonEvent::SplitStatus(notice)));
        assert!(!f.screen.split.definitions_current && !f.screen.split.snapshot_current);
        drop(f.screen.update(Msg::Key(key(KeyCode::F(4)))));
        let seq = f.screen.split.latest_list;
        assert_teach_opening(&f.screen, &subject);
        if cancel {
            drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
        }
        let reads = f
            .screen
            .split_answer(seq, Ok(SplitReply::List(indexing_list())));
        let other = f
            .targets
            .iter()
            .position(|thread| thread != &target)
            .unwrap();
        f.select(other);
        if cancel {
            assert!(reads.is_empty() && f.screen.split.manager.is_none());
        } else {
            assert_eq!(reads.len(), 1);
            let seq = f.rules_seq();
            drop(f.screen.split_answer(seq, Ok(selected_rules(&target))));
            assert_eq!(
                f.screen.split.manager.as_ref().unwrap().1.teach_thread(),
                Some(&target)
            );
            let frame = snapshot(90, 24, |frame| f.screen.view(frame, &Theme::default()));
            assert!(
                frame.contains("i Include") && frame.contains("counts are still indexing"),
                "{frame}"
            );
        }
    }
}

#[tokio::test]
async fn split_teach_cold_inbox_can_open_and_cancel_before_the_first_split_snapshot() {
    use crate::tui::{test_util::snapshot, theme::Theme};

    let mut f = CaptureFixture::new();
    f.screen.split = SplitState::default();
    let first_list = f.screen.read_split_snapshot();
    assert_eq!(first_list.len(), 1);
    let seq = f.screen.split.latest_list;
    drop(f.screen.act(Action::SplitExplain));
    let frame = snapshot(90, 24, |frame| f.screen.view(frame, &Theme::default()));
    assert!(
        frame.contains("Teach me") && frame.contains("Esc Close"),
        "{frame}"
    );
    assert!(
        f.screen
            .update(Msg::Key(key(KeyCode::Char('e'))))
            .is_empty()
    );
    drop(f.screen.update(Msg::Key(key(KeyCode::Esc))));
    drop(f.screen.split_answer(seq, Ok(SplitReply::List(listing()))));
    assert!(f.screen.split.capture.is_none() && f.screen.split.manager.is_none());
}

#[tokio::test]
async fn split_teach_shows_the_selected_input_limit_and_sends_no_choice() {
    use crate::tui::{test_util::snapshot, theme::Theme};
    use rail_core::store::splits::SplitStoreError;
    for (error, cause) in [
        (SplitStoreError::InputLimited, "100 messages"),
        (
            SplitStoreError::RelatedInputLimited,
            "routing headers or folder",
        ),
        (SplitStoreError::CheckpointLimited, "configuration history"),
    ] {
        let mut f = CaptureFixture::new();
        drop(f.screen.split_listed(indexing_list()));
        drop(f.screen.act(Action::SplitExplain));
        let seq = f.rules_seq();
        drop(f.screen.split_answer(seq, Err(error.into())));
        let frame = snapshot(90, 24, |frame| f.screen.view(frame, &Theme::default()));
        assert!(
            frame.contains(cause) && !frame.contains("i Include"),
            "{frame}"
        );
        for ch in ['i', 'e', 'u'] {
            assert!(f.screen.update(Msg::Key(key(KeyCode::Char(ch)))).is_empty());
        }
        assert!(f.screen.split.pending.is_empty());
    }
}

#[tokio::test]
async fn split_teach_missing_incarnation_requires_reselection_without_lookup() {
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
    assert!(f.screen.act(Action::SplitExplain).is_empty());
    assert_eq!(f.screen.ctx.store.queries(), before);
    assert!(
        f.screen
            .status
            .notice()
            .unwrap()
            .contains("no current split identity")
    );
    assert!(f.screen.split.capture.is_none() && f.screen.split.manager.is_none());
}

#[tokio::test]
async fn split_teach_pending_read_distinguishes_a_stale_publication_from_a_replaced_target() {
    use crate::tui::{test_util::snapshot, theme::Theme};

    let mut f = CaptureFixture::new();
    f.store
        .conn()
        .execute("UPDATE split_runtime SET ready=0", [])
        .unwrap();
    let answer = f.capture(Action::SplitExplain).await;
    assert_eq!(
        deliver(&mut f.screen, answer).len(),
        1,
        "a fresh list is requested"
    );
    let seq = f.screen.split.latest_list;
    assert!(
        f.screen
            .split_answer(seq, Ok(SplitReply::List(listing())))
            .is_empty(),
        "the same snapshot cannot loop"
    );
    drop(f.screen.split_listed(indexing_list()));
    f.store.conn().execute_batch("UPDATE split_thread_state SET incarnation='00000000-0000-4000-8000-000000000003' WHERE thread_id=1").unwrap();
    let replacement = rail_core::store::splits::thread_ref(f.store.conn(), 1)
        .unwrap()
        .unwrap();
    assert_ne!(replacement, f.targets[0]);
    let seq = f.rules_seq();
    assert!(
        f.screen
            .split_answer(seq, Ok(selected_rules(&replacement)))
            .is_empty()
    );
    let frame = snapshot(90, 24, |frame| f.screen.view(frame, &Theme::default()));
    assert!(
        frame.contains("Could not load") && !frame.contains("i Include"),
        "{frame}"
    );
    assert!(
        f.screen
            .update(Msg::Key(key(KeyCode::Char('i'))))
            .is_empty()
    );
    assert!(f.screen.split.pending.is_empty());
}

#[tokio::test]
async fn split_teach_reconnect_discards_old_rules_and_rechecks_the_pinned_inbox_conversation() {
    let mut f = CaptureFixture::new();
    let local = f.capture(Action::SplitExplain).await;
    drop(deliver(&mut f.screen, local));
    let old_seq = f.rules_seq();
    f.screen.split_disconnected();
    assert!(f.screen.split_answer(old_seq, Ok(rules())).is_empty());
    f.select(1);
    drop(f.screen.split_reconnected());
    let attempts = f.screen.read_split_snapshot();
    assert_eq!(attempts.len(), 1);
    let seq = f.screen.split.latest_list;
    let fresh = f.screen.split_answer(seq, Ok(SplitReply::List(listing())));
    assert_eq!(deliver(&mut f.screen, execute(fresh).await).len(), 1);
    let current_seq = f.rules_seq();
    assert_ne!(old_seq, current_seq);
    drop(
        f.screen
            .split_answer(current_seq, Ok(selected_rules(&f.targets[0]))),
    );
    assert_eq!(
        f.screen.split.manager.as_ref().unwrap().1.teach_thread(),
        Some(&f.targets[0])
    );
}

#[tokio::test]
async fn split_teach_does_not_retarget_a_retired_source_while_opening() {
    use crate::tui::{test_util::snapshot, theme::Theme};

    let mut f = CaptureFixture::new();
    let indexing = indexing_list();
    let id = indexing.definitions[0].id;
    f.screen.scope = ScopeChoice::Split {
        id,
        name: "Original split".into(),
    };
    drop(f.screen.split_listed(indexing));
    drop(f.screen.act(Action::SplitExplain));
    let mut ready = listing();
    ready.definitions.retain(|definition| definition.id != id);
    drop(f.screen.split_listed(ready));
    let frame = snapshot(90, 24, |frame| f.screen.view(frame, &Theme::default()));
    assert!(
        frame.contains("no longer available") && !frame.contains("i Include"),
        "{frame}"
    );
    assert!(
        f.screen
            .update(Msg::Key(key(KeyCode::Char('i'))))
            .is_empty()
    );
    assert!(f.screen.split.capture.is_none() && f.screen.split.pending.is_empty());
}
