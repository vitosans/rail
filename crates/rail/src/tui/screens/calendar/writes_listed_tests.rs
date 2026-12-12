//! Which failed changes the calendar screen lists in `:errors`, against the scripted daemon: a
//! read sent before a retry does not list the retried change again, a whole answer forgets a
//! listed change no longer failed while a cut one forgets nothing, a reconnect keeps what was
//! listed, an entry still offering its retry is not doubled, and at the cap a new failure
//! pushes out only the oldest entry.

use crossterm::event::KeyCode;
use jiff::tz::TimeZone;
use rail_core::ops::{OpError, QueuedWrite, WriteState};

use super::CalendarScreen;
use super::writes_tests::{
    BUDGET, HOUR, RETRO, SENDING_AGAIN, bare, budget, connected_with, daemon, entries, fill_errors,
    notice, open_errors, progress, retro, writes_asked,
};
use crate::tui::app::Msg;
use crate::tui::clock::Clock;
use crate::tui::data::DaemonEvent;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::MAX_ERRORS;
use crate::tui::test_util::{NOW, key, settle};

/// An error from outside the calendar's queue.
const PLAIN: &str = "Could not reach the daemon";

/// `budget(row)`, queued again: no longer failed.
fn queued(row: i64) -> QueuedWrite {
    QueuedWrite {
        state: WriteState::Queued,
        ..budget(row)
    }
}

/// With r1 listed, a reconnect sends a `calendar.writes` that the daemon answers from before
/// the retry; `Enter` on r1's entry retries it, and the two answers arrive in either order.
async fn retry_while_reading(screen: &mut CalendarScreen, retry_first: bool) {
    let read = screen.daemon(&connected_with(1));
    open_errors(screen).await;
    let mut effects = screen.update(Msg::Key(key(KeyCode::Enter)));
    if retry_first {
        effects.extend(read);
    } else {
        effects.splice(0..0, read);
    }
    settle(screen, effects).await;
}

#[tokio::test]
async fn a_read_sent_before_a_retry_does_not_list_the_retried_change_again() {
    for retry_first in [true, false] {
        let (mut screen, fake) = bare();
        fake.set_writes(vec![budget(1)], false);
        daemon(&mut screen, connected_with(1)).await;
        retry_while_reading(&mut screen, retry_first).await;
        assert_eq!(
            entries(&screen),
            [(BUDGET.to_string(), None)],
            "retry answered first: {retry_first}"
        );
        assert_eq!(notice(&screen).as_deref(), Some(SENDING_AGAIN));
        assert_eq!(writes_asked(&fake), 2);
    }
}

#[tokio::test]
async fn after_the_retry_answers_the_next_status_lists_the_change_if_it_failed_again() {
    for retry_first in [true, false] {
        let (mut screen, fake) = bare();
        fake.set_writes(vec![budget(1)], false);
        daemon(&mut screen, connected_with(1)).await;
        retry_while_reading(&mut screen, retry_first).await;
        daemon(&mut screen, progress(1)).await;
        assert_eq!(
            writes_asked(&fake),
            3,
            "a read sent after the retry, retry answered first: {retry_first}"
        );
        assert_eq!(
            entries(&screen),
            [(BUDGET.to_string(), None), (BUDGET.to_string(), Some(1))]
        );
    }
}

#[tokio::test]
async fn a_whole_answer_forgets_a_listed_change_no_longer_failed() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    fill_errors(&mut screen);
    fake.set_writes(vec![queued(1), retro(2)], false);
    daemon(&mut screen, connected_with(1)).await;
    fake.set_writes(vec![budget(1), retro(2)], false);
    daemon(&mut screen, progress(2)).await;
    let listed = entries(&screen);
    assert_eq!(
        listed.last(),
        Some(&(BUDGET.to_string(), Some(1))),
        "r1 was forgotten, so listed again: {listed:?}"
    );
}

#[tokio::test]
async fn a_cut_answer_forgets_no_listed_change() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    fill_errors(&mut screen);
    fake.set_writes(vec![retro(2)], true);
    daemon(&mut screen, connected_with(1)).await;
    fake.set_writes(vec![budget(1), retro(2)], false);
    daemon(&mut screen, progress(2)).await;
    let listed = entries(&screen);
    assert_eq!(listed.last(), Some(&(RETRO.to_string(), Some(2))));
    assert!(
        listed.iter().all(|(text, _)| text != BUDGET),
        "r1 is still listed: {listed:?}"
    );
}

#[tokio::test]
async fn a_reconnect_keeps_the_listed_changes() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    fill_errors(&mut screen);
    daemon(&mut screen, DaemonEvent::Lost(OpError::internal(PLAIN))).await;
    daemon(&mut screen, connected_with(1)).await;
    assert_eq!(writes_asked(&fake), 2, "the reconnect read the queue");
    let listed = entries(&screen);
    assert!(
        listed.iter().all(|(text, _)| text != BUDGET),
        "r1 is still listed: {listed:?}"
    );
}

#[tokio::test]
async fn a_forgotten_change_whose_entry_still_offers_its_retry_is_not_listed_again() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![budget(1)], false);
    daemon(&mut screen, connected_with(1)).await;
    fake.set_writes(vec![queued(1), retro(2)], false);
    daemon(&mut screen, progress(2)).await;
    fake.set_writes(vec![budget(1), retro(2)], false);
    daemon(&mut screen, progress(3)).await;
    assert_eq!(
        entries(&screen),
        [(BUDGET.to_string(), Some(1)), (RETRO.to_string(), Some(2))]
    );
}

#[tokio::test]
async fn at_the_cap_a_new_failure_pushes_out_the_oldest_and_moves_no_other_entry() {
    let cap = i64::try_from(MAX_ERRORS).unwrap();
    let count = |rows: i64| u64::try_from(rows).unwrap();
    let (mut screen, fake) = bare();
    fake.set_writes((1..=cap).map(budget).collect(), false);
    daemon(&mut screen, connected_with(count(cap))).await;
    screen.status.error(PLAIN.to_string(), NOW, screen.tick);
    let later = NOW + HOUR;
    screen.ctx.clock = Clock::fixed(later, TimeZone::UTC);
    let newest = cap + 1;
    fake.set_writes((1..=newest).map(budget).collect(), false);
    daemon(&mut screen, progress(count(newest))).await;
    let listed: Vec<(String, i64, Option<i64>)> = (screen.status.errors())
        .map(|e| (e.text.clone(), e.at, e.retry.as_ref().map(|t| t.row)))
        .collect();
    let mut expected: Vec<(String, i64, Option<i64>)> = (3..=cap)
        .map(|row| (BUDGET.to_string(), NOW, Some(row)))
        .collect();
    expected.push((PLAIN.to_string(), NOW, None));
    expected.push((BUDGET.to_string(), later, Some(newest)));
    assert_eq!(listed, expected);
}
