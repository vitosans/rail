//! What the calendar task reads again between passes: only a calendar a change was sent to,
//! and only once. A change that was not sent reads nothing again, and neither a read again nor
//! a pass leaves its calendar to be read again on the next queue wake.

use super::calendar_send_tests::{PRIMARY, Rig, STANDUP, reads_from, reply, responded, yielding};
use super::calendar_tests::recorded;
use crate::provider::ProviderError;
use crate::provider::mock::calendar::CalendarCall;
use crate::store::calendar_outbox::CalendarOutboxState;

/// A read of the events of the calendar `remote`.
fn events(remote: &str) -> CalendarCall {
    CalendarCall::Events(remote.into())
}

#[tokio::test(start_paused = true)]
async fn a_change_that_was_not_sent_reads_no_calendar_again() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    let refusal = ProviderError::permanent("Google Calendar refused the change");
    rig.h.mock.fail_respond(refusal);
    let row = rig.seed(reply(STANDUP, rig.now()));

    rig.h.queue.notify_one();
    responded(&rig.h.mock, 1).await;
    passes.recv().await.unwrap();

    let failed = rig.row(row).expect("a failed row stays");
    assert_eq!(failed.state, CalendarOutboxState::Failed);
    let mark = rig.h.mock.respond_marks()[0];
    assert_eq!(
        reads_from(&rig.h.mock, mark),
        [CalendarCall::Calendars, events(PRIMARY)],
        "only the next pass reads"
    );
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_queue_wake_after_the_read_again_reads_nothing_more() {
    let rig = Rig::new();
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    passes.recv().await.unwrap();
    let row = rig.seed(reply(STANDUP, rig.now()));
    rig.h.queue.notify_one();
    yielding("the row cleared", || rig.row(row).is_none()).await;

    rig.h.queue.notify_one();
    passes.recv().await.unwrap();

    let mark = rig.h.mock.respond_marks()[0];
    assert_eq!(
        reads_from(&rig.h.mock, mark),
        [events(PRIMARY), CalendarCall::Calendars, events(PRIMARY)],
        "one read again, then the next pass"
    );
    running.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_queue_wake_after_a_pass_reads_nothing_the_pass_read() {
    let rig = Rig::new();
    rig.seed(reply(STANDUP, rig.now()));
    let mut passes = recorded(&rig.h.board);
    let running = rig.spawn();
    // The first iteration sends, then passes.
    passes.recv().await.unwrap();

    rig.h.queue.notify_one();
    passes.recv().await.unwrap();

    assert_eq!(rig.h.mock.responds().len(), 1);
    let pass = [CalendarCall::Calendars, events(PRIMARY)];
    assert_eq!(
        reads_from(&rig.h.mock, 0),
        [pass.clone(), pass].concat(),
        "the two passes and nothing between"
    );
    running.stop().await;
}
