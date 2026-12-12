//! A re-read of a calendar clears the sent rows it shows: a row goes when the new copy shows
//! its change or its event is gone, and otherwise after `CLEAR_AFTER_REREADS` re-reads. Rows of
//! one occurrence clear in the order they were sent, so the newest answer wins until all have
//! gone. A calendar that is removed takes its sent rows with it, and turning an account's
//! calendar off drops all of its rows.

use jiff::civil::date;

use super::Store;
use super::calendar::{CalendarOutcome, CalendarWrite};
use super::calendar_events_tests::{
    all_day, at, full, store_with_two_calendars, timed, write_events,
};
use super::calendar_outbox::{
    CLEAR_AFTER_REREADS, CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite,
};
use super::calendar_outbox_claim_tests::{answer, claimed_id, column, enqueue, rows, write};
use super::calendar_outbox_undo_tests::exists;
use super::calendar_tests::{NOW, calendar, write_calendars};
use super::outbox::Failure;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, CalendarWindow, RemoteEvent, Response};

/// `new` queued, claimed and sent; its row.
fn send(store: &mut Store, new: NewCalendarWrite) -> i64 {
    let account_id = new.account_id;
    let id = enqueue(store, new);
    let claimed = write(store, CalendarOutboxWrite::Claim { account_id }, NOW);
    assert!(
        matches!(&claimed, CalendarOutboxOutcome::Claimed(Some(row)) if row.id == id),
        "{claimed:?}"
    );
    write(store, CalendarOutboxWrite::Sent { id, found: None }, NOW);
    id
}

/// `account_id`'s acceptance of occurrence `event` in its calendar `primary`, queued with
/// `token`, claimed and sent; its row.
fn sent(store: &mut Store, account_id: i64, token: &str, event: &str) -> i64 {
    let new = NewCalendarWrite {
        account_id,
        ..answer(token, event, None)
    };
    send(store, new)
}

/// Account 1's answer `given` for `scope`, acted on occurrence `event` of series `weekly`.
fn respond(token: &str, event: &str, scope: ChangeScope, given: Answer) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Respond {
            answer: given,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope,
        ..answer(token, event, Some("weekly"))
    }
}

/// Occurrence `remote` of series `weekly`, as the provider answers it with `response`.
fn occurrence(remote: &str, response: Response) -> RemoteEvent {
    RemoteEvent {
        my_response: response,
        ..full(remote)
    }
}

/// The response each event of the calendar shows, with the outbox drawn over it, by remote id.
fn answers(store: &Store, calendar_id: i64) -> Vec<(String, Response)> {
    let shown = store
        .events_shown(
            at(NOW - 86_400),
            at(NOW + 86_400),
            date(2026, 1, 1),
            date(2027, 1, 1),
            &[calendar_id],
        )
        .unwrap();
    let mut answers: Vec<_> = shown
        .into_iter()
        .map(|e| (e.event.remote_id, e.event.my_response))
        .collect();
    answers.sort_by(|a, b| a.0.cmp(&b.0));
    answers
}

/// Occurrence `remote`, accepted: it shows the answer `answer` queues.
fn accepted(remote: &str) -> RemoteEvent {
    timed(remote, NOW, NOW + 60)
}

/// Occurrence `remote`, not answered yet.
fn unanswered(remote: &str) -> RemoteEvent {
    RemoteEvent {
        my_response: Response::NeedsAction,
        ..accepted(remote)
    }
}

#[test]
fn a_reread_that_shows_the_answer_clears_the_sent_row() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = sent(&mut store, 1, "t1", "e1");
    write_events(&mut store, primary, vec![accepted("e1")]);
    assert!(!exists(&store, id));
}

#[test]
fn a_reread_that_does_not_show_it_keeps_the_row_and_the_second_clears_it() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = sent(&mut store, 1, "t1", "e1");
    write_events(&mut store, primary, vec![unanswered("e1")]);
    assert_eq!(column::<String>(&store, id, "state"), "sent");
    assert_eq!(column::<i64>(&store, id, "rereads"), 1);
    write_events(&mut store, primary, vec![unanswered("e1")]);
    assert!(
        !exists(&store, id),
        "gone after {CLEAR_AFTER_REREADS} re-reads"
    );
}

/// The event was stored without the answer before the row was sent; the re-read deletes it.
#[test]
fn a_gone_event_counts_as_shown() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![unanswered("e1")]);
    let id = sent(&mut store, 1, "t1", "e1");
    write_events(&mut store, primary, vec![accepted("e2")]);
    assert!(!exists(&store, id));
}

#[test]
fn a_failed_reread_counts_nothing() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = sent(&mut store, 1, "t1", "e1");
    let broken = CalendarWrite::Events {
        calendar_id: primary,
        window: CalendarWindow {
            from: at(NOW - 3600),
            to: at(NOW + 3600),
        },
        events: vec![
            unanswered("e1"),
            all_day("bad", date(2026, 9, 22), date(2026, 9, 22)),
        ],
    };
    assert!(store.calendar_write(&broken, NOW).is_err());
    assert_eq!(column::<i64>(&store, id, "rereads"), 0);
}

/// Account 2 has a calendar of the same remote id as account 1's.
#[test]
fn a_reread_of_another_calendar_or_account_touches_nothing() {
    let (mut store, [_, team]) = store_with_two_calendars();
    let home = write_calendars(&mut store, 2, vec![calendar("primary", "Home")]);
    let id = sent(&mut store, 1, "t1", "e1");
    write_events(&mut store, team, vec![unanswered("e1")]);
    write_events(&mut store, home[0], vec![unanswered("e1")]);
    assert_eq!(column::<String>(&store, id, "state"), "sent");
    assert_eq!(column::<i64>(&store, id, "rereads"), 0);
}

#[test]
fn a_reread_leaves_unsent_rows_as_they_are() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let failed = enqueue(&mut store, answer("t1", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(failed));
    let refused = CalendarOutboxWrite::Fail {
        id: failed,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(&mut store, refused, NOW);
    let inflight = enqueue(&mut store, answer("t2", "e2", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(inflight));
    let pending = enqueue(&mut store, answer("t3", "e3", None));
    write_events(&mut store, primary, Vec::new());
    write_events(&mut store, primary, Vec::new());
    for id in [failed, inflight, pending] {
        assert_eq!(column::<i64>(&store, id, "rereads"), 0, "row {id}");
    }
    assert_eq!(column::<String>(&store, failed, "state"), "failed");
    assert_eq!(column::<String>(&store, inflight, "state"), "inflight");
    assert_eq!(column::<String>(&store, pending, "state"), "pending");
}

/// A sent row whose payload this build cannot read never shows; it goes at the bound.
#[test]
fn a_sent_row_whose_change_cannot_be_read_goes_after_its_rereads() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = sent(&mut store, 1, "t1", "e1");
    store
        .conn()
        .execute(
            "UPDATE calendar_outbox SET payload = '{}' WHERE id = ?1",
            [id],
        )
        .unwrap();
    write_events(&mut store, primary, vec![accepted("e1")]);
    assert_eq!(column::<i64>(&store, id, "rereads"), 1);
    write_events(&mut store, primary, vec![accepted("e1")]);
    assert!(!exists(&store, id));
}

/// Both answers were sent before one re-read, which shows the newer.
#[test]
fn a_newer_answer_to_the_same_occurrence_still_wins_after_the_reread_that_shows_it() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let accept = respond("t1", "e1", ChangeScope::One, Answer::Accepted);
    let decline = respond("t2", "e1", ChangeScope::One, Answer::Declined);
    send(&mut store, accept);
    send(&mut store, decline);
    let declined = || vec![occurrence("e1", Response::Declined)];
    write_events(&mut store, primary, declined());
    assert_eq!(
        answers(&store, primary),
        vec![("e1".into(), Response::Declined)]
    );
    write_events(&mut store, primary, declined());
    assert_eq!(rows(&store), 0, "both gone once the provider shows them");
}

/// The re-read shows the answer to e1; e2 has no row of its own and is not answered yet.
#[test]
fn an_answer_to_one_occurrence_after_a_series_answer_wins_on_that_occurrence() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let accept = respond("t1", "e1", ChangeScope::Series, Answer::Accepted);
    let decline = respond("t2", "e1", ChangeScope::One, Answer::Declined);
    send(&mut store, accept);
    send(&mut store, decline);
    let reread = vec![
        occurrence("e1", Response::Declined),
        occurrence("e2", Response::NeedsAction),
    ];
    write_events(&mut store, primary, reread);
    assert_eq!(
        answers(&store, primary),
        vec![
            ("e1".into(), Response::Declined),
            ("e2".into(), Response::Accepted),
        ]
    );
    let caught_up = vec![
        occurrence("e1", Response::Declined),
        occurrence("e2", Response::Accepted),
    ];
    write_events(&mut store, primary, caught_up);
    assert_eq!(rows(&store), 0, "both gone once the provider shows them");
}

/// The series answer is acted on e2; the re-read shows it on every occurrence. The older answer
/// to e1 does not show, so it holds the series answer, which would otherwise go.
#[test]
fn a_series_answer_after_an_answer_to_one_occurrence_wins_on_every_occurrence() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let accept = respond("t1", "e1", ChangeScope::One, Answer::Accepted);
    let decline = respond("t2", "e2", ChangeScope::Series, Answer::Declined);
    send(&mut store, accept);
    send(&mut store, decline);
    let declined = || {
        vec![
            occurrence("e1", Response::Declined),
            occurrence("e2", Response::Declined),
        ]
    };
    write_events(&mut store, primary, declined());
    assert_eq!(
        answers(&store, primary),
        vec![
            ("e1".into(), Response::Declined),
            ("e2".into(), Response::Declined),
        ]
    );
    write_events(&mut store, primary, declined());
    assert_eq!(rows(&store), 0, "both gone once the provider shows them");
}

/// The re-read shows the series answer on e2, its acted occurrence, and the older answer on e1:
/// the provider kept e1's own answer. Each row shows on its own occurrence, so both go and the
/// stored copy stands.
#[test]
fn an_occurrence_that_keeps_its_own_answer_after_a_series_answer_reads_as_stored() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let accept = respond("t1", "e1", ChangeScope::One, Answer::Accepted);
    let decline = respond("t2", "e2", ChangeScope::Series, Answer::Declined);
    send(&mut store, accept);
    send(&mut store, decline);
    let reread = vec![
        occurrence("e1", Response::Accepted),
        occurrence("e2", Response::Declined),
    ];
    write_events(&mut store, primary, reread);
    assert_eq!(
        answers(&store, primary),
        vec![
            ("e1".into(), Response::Accepted),
            ("e2".into(), Response::Declined),
        ]
    );
    assert_eq!(rows(&store), 0, "each row shows on its own occurrence");
}

/// Two answers, each to its own occurrence of one series: neither answers for the other's
/// occurrence, so the re-read that shows the newer clears it while the older one waits.
#[test]
fn answers_to_two_occurrences_of_one_series_clear_on_their_own() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let accept = respond("t1", "e1", ChangeScope::One, Answer::Accepted);
    let decline = respond("t2", "e2", ChangeScope::One, Answer::Declined);
    let older = send(&mut store, accept);
    let newer = send(&mut store, decline);
    let reread = vec![
        occurrence("e1", Response::NeedsAction),
        occurrence("e2", Response::Declined),
    ];
    write_events(&mut store, primary, reread);
    assert!(exists(&store, older), "e1 does not show its answer yet");
    assert!(!exists(&store, newer), "e2 shows its answer");
    assert_eq!(
        answers(&store, primary),
        vec![
            ("e1".into(), Response::Accepted),
            ("e2".into(), Response::Declined),
        ]
    );
}

#[test]
fn a_removed_calendar_takes_its_sent_rows_and_leaves_the_rest() {
    let (mut store, _) = store_with_two_calendars();
    write_calendars(&mut store, 2, vec![calendar("primary", "Home")]);
    let removed = sent(&mut store, 1, "t1", "e1");
    let home = sent(&mut store, 2, "t2", "e1");
    let on_team = NewCalendarWrite {
        calendar_remote: "team".into(),
        ..answer("t4", "e4", None)
    };
    let team = send(&mut store, on_team);
    let pending = enqueue(&mut store, answer("t3", "e3", None));
    write_calendars(&mut store, 1, vec![calendar("team", "Team")]);
    assert!(!exists(&store, removed));
    assert!(exists(&store, pending), "an unsent row is the sender's");
    assert!(exists(&store, home), "another account's calendar");
    assert!(exists(&store, team), "a calendar the list keeps");
}

/// A row sending when the calendar went off may have reached the provider; it is not known to
/// be sent, so it counts as dropped.
#[test]
fn turning_the_calendar_off_drops_the_accounts_rows_and_counts_the_unsent_ones() {
    let (mut store, _) = store_with_two_calendars();
    let done = sent(&mut store, 1, "t1", "e1");
    let failed = enqueue(&mut store, answer("t2", "e2", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(failed));
    let refused = CalendarOutboxWrite::Fail {
        id: failed,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    write(&mut store, refused, NOW);
    let sending = enqueue(&mut store, answer("t3", "e3", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(sending));
    let pending = enqueue(&mut store, answer("t4", "e4", None));
    let home = NewCalendarWrite {
        account_id: 2,
        ..answer("t5", "e5", None)
    };
    let other = enqueue(&mut store, home);
    let forget = CalendarWrite::Forget { account_id: 1 };
    let outcome = store.calendar_write(&forget, NOW).unwrap();
    assert_eq!(outcome, CalendarOutcome::Forgot { dropped: 3 });
    for id in [done, failed, sending, pending] {
        assert!(!exists(&store, id), "row {id}");
    }
    assert!(exists(&store, other), "another account's row");
    let again = store.calendar_write(&forget, NOW).unwrap();
    assert_eq!(
        again,
        CalendarOutcome::Forgot { dropped: 0 },
        "nothing left"
    );
}
