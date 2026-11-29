//! Public palette actions keep their query and revalidate the selection after a refresh.

use super::*;

fn assert_move_query(screen: &MailScreen, listed: bool) {
    use crate::tui::test_util::snapshot;
    use crate::tui::theme::Theme;

    for (width, height) in [(90, 24), (150, 40)] {
        let drawn = snapshot(width, height, |frame| screen.view(frame, &Theme::default()));
        assert!(drawn.contains(":Move to split"));
        assert_eq!(drawn.contains("Nothing matches."), !listed);
        assert_eq!(
            drawn.matches("Move to split").count(),
            1 + usize::from(listed),
            "{drawn}"
        );
    }
}

async fn refresh_typed_move_query(f: &mut CaptureFixture, held_seq: u64) -> SplitViewRevision {
    use crate::tui::data::DaemonEvent;

    let view_revision = SplitViewRevision(
        f.store
            .conn()
            .query_row(
                "UPDATE split_runtime SET view_revision=view_revision+1 WHERE singleton=1 RETURNING view_revision",
                [],
                |row| row.get(0),
            )
            .unwrap(),
    );
    let timer = f
        .screen
        .on_daemon(DaemonEvent::SplitChanged(SplitChangedNotice {
            view_revision,
        }));
    assert_eq!(timer.len(), 1);
    assert!(
        f.screen
            .split_answer(held_seq, Ok(SplitReply::List(listing())))
            .is_empty()
    );
    assert!(!f.screen.split.pending.contains_key(&held_seq));
    assert_move_query(&f.screen, false);
    let followup = deliver(&mut f.screen, execute(timer).await);
    assert!(!followup.is_empty());
    let current_seq = f.screen.split.latest_list;
    assert_ne!(current_seq, held_seq);
    assert!(f.screen.split.pending.contains_key(&current_seq));
    let current = SplitListResponse {
        view_revision,
        ..listing()
    };
    drop(
        f.screen
            .split_answer(current_seq, Ok(SplitReply::List(current))),
    );
    assert_move_query(&f.screen, true);
    view_revision
}

#[tokio::test]
async fn split_palette_current_reply_restores_the_typed_move_in_place() {
    let mut f = CaptureFixture::new();
    let source = listing().definitions[0].id;
    f.screen.scope = ScopeChoice::Split {
        id: source,
        name: "Billing".into(),
    };
    assert_eq!(f.screen.read_split_snapshot().len(), 1);
    let held_seq = f.screen.split.latest_list;
    type_move_query(&mut f.screen);
    assert_move_query(&f.screen, false);
    let view_revision = refresh_typed_move_query(&mut f, held_seq).await;

    let capture = f.screen.update(Msg::Key(key(KeyCode::Enter)));
    assert_eq!(capture.len(), 1, "one Enter captures the selection");
    assert!(f.screen.modal.is_none());
    let replies = execute(capture).await;
    assert_eq!(deliver(&mut f.screen, replies).len(), 1, "one rules read");
    let seq = f.rules_seq();
    let SplitReply::Rules(mut current_rules) = rules() else {
        unreachable!()
    };
    current_rules.view_revision = view_revision;
    drop(
        f.screen
            .split_answer(seq, Ok(SplitReply::Rules(current_rules))),
    );
    let route = f.screen.split.manager.as_ref().unwrap().1.route().unwrap();
    assert_eq!(
        route.threads.as_slice(),
        std::slice::from_ref(&f.targets[0])
    );
    assert_eq!(route.source, Some(source));
    assert!(!route.remove_only);
}

#[test]
fn split_palette_activation_rechecks_a_snapshot_invalidated_after_typing() {
    let mut f = CaptureFixture::new();
    type_move_query(&mut f.screen);
    assert_move_query(&f.screen, true);
    assert_eq!(f.screen.read_split_snapshot().len(), 1);
    assert!(f.screen.update(Msg::Key(key(KeyCode::Enter))).is_empty());
    assert!(f.screen.split.capture.is_none() && f.screen.split.manager.is_none());
    assert_move_query(&f.screen, false);
    let seq = f.screen.split.latest_list;
    drop(f.screen.split_answer(seq, Ok(SplitReply::List(listing()))));
    assert_move_query(&f.screen, true);
    assert_eq!(f.screen.update(Msg::Key(key(KeyCode::Enter))).len(), 1);
    assert!(f.screen.modal.is_none() && f.screen.split.capture.is_some());
}
