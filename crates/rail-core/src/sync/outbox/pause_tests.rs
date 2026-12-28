//! An account paused for its configuration (issue #339): the worker holds the queue as it
//! does for a login, makes no call, and what lands late does not wake the paused engine.

use std::time::Duration;

use super::sending_tests::{Harness, queued_draft};
use super::tests::{ADDRESS, rig, t};
use crate::ops::{Action, NEEDS_CONFIG, SyncErrorInfo};
use crate::provider::mock::Call;
use crate::sync::status::StatusBoard;

/// The status the engine leaves after a pass that failed on the configuration.
fn pause_for_config(board: &StatusBoard) {
    board.update(ADDRESS, |s| {
        s.last_pass_failed = true;
        s.last_error = Some(SyncErrorInfo {
            code: NEEDS_CONFIG.to_string(),
            class: None,
            message: "fix the config".to_string(),
            at: 1,
            detail: None,
        });
    });
}

#[tokio::test]
async fn a_configuration_pause_holds_the_queue_until_it_clears() {
    let mut rig = rig().await;
    let t1 = t(&rig.store(), "t1");
    pause_for_config(&rig.board);
    rig.enqueue(Action::Archive {}, vec![t1], "a").await;
    rig.start();

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.mock.calls(), Vec::<Call>::new(), "no call while paused");
    assert_eq!(rig.depth(), (1, 0, 0), "queued, neither sent nor failed");

    // What the engine's next good pass does; the wake is the manager's after a restart.
    rig.board.update(ADDRESS, |s| s.last_error = None);
    rig.signal.notify_one();
    rig.until("sent once the pause cleared", |r| r.depth() == (0, 0, 0))
        .await;
    assert_eq!(rig.mock.with(|m| m.modifies.len()), 1);
}

/// A row already claimed when the pause arrives is carried out, but its landing must not
/// make the paused engine connect once more.
#[tokio::test]
async fn an_action_that_lands_during_a_configuration_pause_does_not_wake_sync() {
    let h = Harness::new().await;
    queued_draft(&h, 1, vec![]).await;
    pause_for_config(&h.rig.board);

    h.step().await;

    assert_eq!(h.mock.with(|m| m.sent.len()), 1, "the send itself landed");
    assert_eq!(h.sync_wakes(), 0, "the paused engine is left alone");
}

/// Issue #339: a worker started beside an engine whose first pass is a new login holds the
/// queue until that pass ends, so a password the server may refuse is sent by the engine only.
/// A good pass is not signalled: the worker's own look finds it and sends the row.
#[tokio::test]
async fn a_new_login_holds_the_queue_until_its_first_pass_ends() {
    let mut rig = rig().await;
    let t1 = t(&rig.store(), "t1");
    rig.enqueue(Action::Archive {}, vec![t1], "a").await;
    let mut worker = rig.worker();
    worker.new_login = true;
    worker.paused_poll = Duration::from_millis(50);
    rig.task = Some(tokio::spawn(worker.run(rig.stop.subscribe())));

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.mock.calls(), Vec::<Call>::new(), "no call before it");
    assert_eq!(rig.depth(), (1, 0, 0), "queued, neither sent nor failed");

    rig.board.update(ADDRESS, |s| s.passes_completed = 1);
    rig.until("sent after the good pass", |r| r.depth() == (0, 0, 0))
        .await;
    assert_eq!(rig.mock.with(|m| m.modifies.len()), 1);
}
