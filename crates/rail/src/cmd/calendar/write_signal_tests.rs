//! What a signal says as it ends a write flow: nothing was saved until a save is sent, then that
//! the change may already be queued. The flag the watch reads is raised as a save is sent, kept
//! up once it is queued, and lowered again when the daemon refuses it, before "Edit again?".

use std::path::Path;
use std::sync::atomic::Ordering;

use super::interrupt::signal_words;
use super::tests::{LUNCH, Scripted, calendar, listed, queued, ran, refusal, writes};

/// A signal's words, as text.
fn said(sent: bool) -> String {
    String::from_utf8_lossy(signal_words(sent)).into_owned()
}

#[test]
fn a_signal_says_nothing_was_saved_until_a_save_is_sent_then_that_it_may_be_queued() {
    assert_eq!(said(false), "\nnothing was saved\n");
    let queued = "\nthe change may already be queued; `rail calendar queue` shows it\n";
    assert_eq!(said(true), queued);
}

/// A daemon whose work account has one calendar, Team, which takes new events.
fn on_team() -> Scripted {
    Scripted::default().then("calendar.list", listed(vec![calendar(1, "Team", true)]))
}

#[tokio::test]
async fn a_save_raises_the_flag_as_it_is_sent_and_keeps_it_up_once_queued() {
    let daemon = on_team().then("calendar.create", queued(16));

    let ran = ran(&daemon, "y\n", &mut writes(LUNCH, 0), async |s| {
        s.new_event(None, None).await
    })
    .await;

    assert!(ran.result.is_ok(), "{}", ran.err);
    assert_eq!(*daemon.raised.borrow(), [false, true], "raised as sent");
    assert!(daemon.sending.load(Ordering::SeqCst), "kept up");
}

/// Nothing was queued, so the flag is down again before "Edit again?": the editor opened after
/// it sees it down, and the next save raises it again.
#[tokio::test]
async fn a_refused_save_lowers_the_flag_before_edit_again() {
    let daemon = on_team()
        .fails("calendar.create", refusal("The calendar is busy."))
        .then("calendar.create", queued(16));
    let (mut seen, mut write) = (Vec::new(), writes(LUNCH, 0));
    let mut editor = |path: &Path| {
        seen.push(daemon.sending.load(Ordering::SeqCst));
        write(path)
    };

    let ran = ran(&daemon, "y\ny\ny\n", &mut editor, async |s| {
        s.new_event(None, None).await
    })
    .await;

    assert!(ran.result.is_ok(), "{}", ran.err);
    assert_eq!(seen, [false, false]);
    assert_eq!(*daemon.raised.borrow(), [false, true, true]);
}
