//! `calendar.respond` through a real daemon, over a store the test seeds before the daemon
//! starts: the rows an answer queues, and what a second try of a request answers. The checks
//! before an answer is queued are in `calendar_respond_check_tests`. The offline provider has
//! no calendar, so no calendar task runs and nothing sends the rows.

use jiff::civil::date;

use super::calendar_outbox_tests::{Running, Seeded, daemon, queue_answer, standup};
use super::calendar_read_tests::local;
use crate::auth::unix_now;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, RemoteEvent, Response};
use crate::daemon::{DaemonClient, retry_safe};
use crate::ops::op::CalendarRespond;
use crate::ops::{
    CalendarRespondRequest, ErrorCode, OpError, RespondOutcome, RespondTarget, RowToken, names,
};
use crate::provider::mock::calendar::{all_day_event, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::calendar_outbox::{
    CalendarOutboxKind, CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxState,
    CalendarOutboxWrite, NewCalendarWrite,
};
use crate::store::outbox::Failure;

pub(super) const HALF_HOUR: i64 = 1_800;
pub(super) const DAY: i64 = 86_400;
/// How long an answer given with `grace` waits before it may be sent, in seconds.
const GRACE: i64 = 10;

/// 09:00 on the Monday the daemon's store holds, in Los Angeles: the stand-up's start.
pub(super) fn nine() -> i64 {
    local(date(2026, 11, 2), 9, 0)
}

/// An occurrence of the series "weekly", `days` after the stand-up, holding `my_response`.
pub(super) fn weekly(remote: &str, days: i64, my_response: Response) -> RemoteEvent {
    let start = nine() + days * DAY;
    RemoteEvent {
        series_remote: Some("weekly".into()),
        my_response,
        ..timed_event(remote, start, start + HALF_HOUR)
    }
}

/// An event the account was invited to and has not answered.
pub(super) fn invitation(remote: &str) -> RemoteEvent {
    RemoteEvent {
        my_response: Response::NeedsAction,
        ..timed_event(remote, nine(), nine() + HALF_HOUR)
    }
}

/// `answer` to event `id` alone, with no note and no grace, under the token `tok-1`.
pub(super) fn answer_to(id: i64, answer: Answer) -> CalendarRespondRequest {
    CalendarRespondRequest {
        target: RespondTarget::Event { id, series: false },
        answer,
        note: None,
        grace: false,
        client_token: "tok-1".into(),
    }
}

/// `request` for every occurrence of the event's series.
pub(super) fn for_series(request: CalendarRespondRequest) -> CalendarRespondRequest {
    let RespondTarget::Event { id, .. } = request.target else {
        panic!("an event target");
    };
    CalendarRespondRequest {
        target: RespondTarget::Event { id, series: true },
        ..request
    }
}

pub(super) async fn respond(
    client: &DaemonClient,
    request: &CalendarRespondRequest,
) -> Result<RespondOutcome, OpError> {
    client.call::<CalendarRespond>(request).await
}

/// The rows an outcome names: the answer's, and the occurrence's when there is one.
fn queued(outcome: RespondOutcome) -> (RowToken, Option<RowToken>) {
    match outcome {
        RespondOutcome::Queued { row, occurrence } => (row, occurrence),
        RespondOutcome::Already => panic!("nothing was queued"),
    }
}

fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

/// Every outbox row of the account, by id.
pub(super) fn rows(d: &Running, account_id: i64) -> Vec<CalendarOutboxRow> {
    let store = Store::open_reader(&d.paths.db_file()).unwrap();
    store.calendar_writes(&[account_id]).unwrap()
}

/// The store id of the daemon's event `remote`.
pub(super) fn event_id(store: &Store, remote: &str) -> i64 {
    let query = "SELECT id FROM events WHERE remote_id = ?1";
    store
        .conn()
        .query_row(query, [remote], |r| r.get(0))
        .unwrap()
}

/// The account's id and the stand-up's.
pub(super) fn ids(_: &mut Store, seeded: &Seeded) -> (i64, i64) {
    (seeded.account_id, seeded.standup)
}

/// `write` to the outbox at `now`, and its answer.
fn outbox_at(store: &mut Store, write: CalendarOutboxWrite, now: i64) -> CalendarOutboxOutcome {
    let outcome = store
        .calendar_write(&CalendarWrite::Outbox(write), now)
        .unwrap();
    let CalendarOutcome::Outbox(outbox) = outcome else {
        panic!("an outbox write answers its outcome");
    };
    *outbox
}

/// What a claim of the account's next row at `now` takes.
fn claim_at(store: &mut Store, account_id: i64, now: i64) -> Option<i64> {
    match outbox_at(store, CalendarOutboxWrite::Claim { account_id }, now) {
        CalendarOutboxOutcome::Claimed(row) => row.map(|row| row.id),
        other => panic!("a claim answers what it took: {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_queues_one_row_with_the_events_ids_label_start_and_payload() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], ids).await;
    let before = unix_now();

    let outcome = respond(&d.client, &answer_to(standup, Answer::Accepted)).await;

    let after = unix_now();
    let (row, occurrence) = queued(outcome.unwrap());
    assert_eq!((row.client_token.as_str(), occurrence), ("tok-1", None));
    let stored = rows(&d, account_id);
    assert_eq!(stored.len(), 1);
    let queued = &stored[0];
    assert_eq!(queued.id, row.row);
    let accepted = CalendarChange::Respond {
        answer: Answer::Accepted,
        comment: None,
        notify: true,
        invitation: None,
    };
    assert_eq!(queued.change, Some(accepted));
    assert_eq!(queued.kind, CalendarOutboxKind::Respond);
    assert_eq!(queued.scope, ChangeScope::One);
    assert_eq!(queued.state, CalendarOutboxState::Pending);
    assert_eq!(queued.calendar_remote, "primary");
    assert_eq!(queued.event_id, Some(standup));
    assert_eq!(queued.event_remote.as_deref(), Some("standup"));
    assert_eq!(queued.series_remote, None);
    assert_eq!(queued.label, "Event standup");
    assert_eq!(
        (queued.starts_at, queued.start_date.as_deref()),
        (Some(nine()), None)
    );
    assert!((before..=after).contains(&queued.not_before), "due now");
    assert_eq!(queued.client_token, "tok-1");
}

/// Both rows of a series answer carry the event's UID, so a later answer from its invitation
/// waits behind them.
#[tokio::test]
async fn an_answers_rows_carry_the_events_uid() {
    let first = RemoteEvent {
        ical_uid: Some("weekly@example.com".into()),
        ..weekly("w1", 1, Response::NeedsAction)
    };
    let held = vec![standup(Vec::new()), first];
    let (d, (account_id, w1)) = daemon(held, |store, seeded| {
        (seeded.account_id, event_id(store, "w1"))
    })
    .await;

    let request = for_series(answer_to(w1, Answer::Accepted));
    respond(&d.client, &request).await.unwrap();

    let uids: Vec<_> = (rows(&d, account_id).into_iter())
        .map(|row| (row.client_token, row.ical_uid))
        .collect();
    let uid = Some("weekly@example.com".to_owned());
    let expected = [("tok-1".into(), uid.clone()), ("tok-1-one".into(), uid)];
    assert_eq!(uids, expected);
}

#[tokio::test]
async fn with_grace_the_row_waits_ten_seconds_and_the_trimmed_note_goes_with_the_answer() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], ids).await;
    let request = CalendarRespondRequest {
        grace: true,
        note: Some("  running late \n".into()),
        ..answer_to(standup, Answer::Tentative)
    };
    let before = unix_now();

    respond(&d.client, &request).await.unwrap();

    let after = unix_now();
    let queued = &rows(&d, account_id)[0];
    let waits = (before + GRACE)..=(after + GRACE);
    assert!(waits.contains(&queued.not_before), "{}", queued.not_before);
    let tentative = CalendarChange::Respond {
        answer: Answer::Tentative,
        comment: Some("running late".into()),
        notify: true,
        invitation: None,
    };
    assert_eq!(queued.change, Some(tentative));
}

#[tokio::test]
async fn an_all_day_events_row_starts_on_its_date() {
    let offsite = RemoteEvent {
        my_response: Response::NeedsAction,
        ..all_day_event("offsite", date(2026, 11, 3), date(2026, 11, 4))
    };
    let held = vec![standup(Vec::new()), offsite];
    let (d, (account_id, offsite)) = daemon(held, |store, seeded| {
        (seeded.account_id, event_id(store, "offsite"))
    })
    .await;

    respond(&d.client, &answer_to(offsite, Answer::Declined))
        .await
        .unwrap();

    let queued = &rows(&d, account_id)[0];
    assert_eq!(queued.label, "Event offsite");
    assert_eq!(queued.starts_at, None);
    assert_eq!(queued.start_date.as_deref(), Some("2026-11-03"));
}

/// The second answer is due first, yet waits: the outbox sends a series' rows in order.
#[tokio::test]
async fn an_occurrence_answered_alone_carries_its_series_and_waits_behind_an_older_answer_to_it() {
    let held = vec![
        standup(Vec::new()),
        weekly("w1", 1, Response::NeedsAction),
        weekly("w2", 8, Response::NeedsAction),
    ];
    let (d, (account_id, w1, w2)) = daemon(held, |store, seeded| {
        let id = |remote| event_id(store, remote);
        (seeded.account_id, id("w1"), id("w2"))
    })
    .await;
    let first = CalendarRespondRequest {
        grace: true,
        ..answer_to(w1, Answer::Accepted)
    };
    let second = CalendarRespondRequest {
        client_token: "tok-2".into(),
        ..answer_to(w2, Answer::Declined)
    };

    let (first, _) = queued(respond(&d.client, &first).await.unwrap());
    let (second, _) = queued(respond(&d.client, &second).await.unwrap());

    let stored = rows(&d, account_id);
    let shape: Vec<_> = (stored.iter())
        .map(|row| (row.id, row.scope, row.series_remote.as_deref()))
        .collect();
    let weekly = Some("weekly");
    let one = ChangeScope::One;
    assert_eq!(shape, [(first.row, one, weekly), (second.row, one, weekly)]);
    assert!(
        stored[1].not_before < stored[0].not_before,
        "the second is due first"
    );
    let mut store = Store::open(&d.paths.db_file()).unwrap();
    let next = store.calendar_next_due(account_id).unwrap();
    assert_eq!(next, Some(stored[0].not_before), "the second waits");
    let later = stored[0].not_before + 60;
    assert_eq!(claim_at(&mut store, account_id, later), Some(first.row));
    assert_eq!(
        claim_at(&mut store, account_id, later),
        None,
        "behind the first"
    );
}

#[tokio::test]
async fn accepting_twice_queues_then_answers_already() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], ids).await;
    let again = CalendarRespondRequest {
        client_token: "tok-2".into(),
        ..answer_to(standup, Answer::Accepted)
    };

    let first = respond(&d.client, &answer_to(standup, Answer::Accepted)).await;
    let second = respond(&d.client, &again).await;

    assert!(
        matches!(first, Ok(RespondOutcome::Queued { .. })),
        "{first:?}"
    );
    assert_eq!(second.unwrap(), RespondOutcome::Already);
    assert_eq!(rows(&d, account_id).len(), 1);
}

#[tokio::test]
async fn the_same_answer_again_queues_only_with_a_note_or_for_the_series() {
    let held = vec![
        RemoteEvent {
            my_response: Response::Accepted,
            ..standup(Vec::new())
        },
        weekly("w1", 1, Response::Accepted),
    ];
    let (d, (account_id, standup, w1)) = daemon(held, |store, seeded| {
        (seeded.account_id, seeded.standup, event_id(store, "w1"))
    })
    .await;
    let noted = CalendarRespondRequest {
        note: Some("see you there".into()),
        client_token: "tok-2".into(),
        ..answer_to(standup, Answer::Accepted)
    };
    let series = CalendarRespondRequest {
        client_token: "tok-3".into(),
        ..for_series(answer_to(w1, Answer::Accepted))
    };
    let blank = CalendarRespondRequest {
        note: Some("   ".into()),
        client_token: "tok-4".into(),
        ..answer_to(standup, Answer::Accepted)
    };

    let plain = respond(&d.client, &answer_to(standup, Answer::Accepted)).await;
    let blank = respond(&d.client, &blank).await;
    let (with_note, _) = queued(respond(&d.client, &noted).await.unwrap());
    let (whole, occurrence) = queued(respond(&d.client, &series).await.unwrap());

    assert_eq!(plain.unwrap(), RespondOutcome::Already);
    assert_eq!(
        blank.unwrap(),
        RespondOutcome::Already,
        "a blank note is none"
    );
    assert_eq!(occurrence, None, "the occurrence already holds the answer");
    let shape: Vec<_> = (rows(&d, account_id).iter())
        .map(|row| (row.id, row.scope, row.client_token.clone()))
        .collect();
    let expected = [
        (with_note.row, ChangeScope::One, "tok-2".to_string()),
        (whole.row, ChangeScope::Series, "tok-3".to_string()),
    ];
    assert_eq!(shape, expected);
}

/// A failed row draws nothing over its event, so it does not make an answer already given.
#[tokio::test]
async fn an_answer_that_failed_does_not_count_as_given() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], |store, seeded| {
        let row = queue_answer(store, seeded, "old", Answer::Accepted);
        claim_at(store, seeded.account_id, nine());
        let failure = Failure::Permanent("refused".into());
        outbox_at(
            store,
            CalendarOutboxWrite::Fail {
                id: row,
                failure,
                found: None,
                doubt: false,
            },
            nine(),
        );
        (seeded.account_id, seeded.standup)
    })
    .await;

    let outcome = respond(&d.client, &answer_to(standup, Answer::Accepted)).await;

    let (row, _) = queued(outcome.unwrap());
    assert_eq!(rows(&d, account_id).last().map(|r| r.id), Some(row.row));
}

#[tokio::test]
async fn a_repeated_token_answers_the_same_outcome_and_queues_once() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], ids).await;
    let request = answer_to(standup, Answer::Declined);

    let first = respond(&d.client, &request).await.unwrap();
    let again = respond(&d.client, &request).await.unwrap();

    assert_eq!(again, first);
    assert_eq!(rows(&d, account_id).len(), 1);
}

#[tokio::test]
async fn a_series_answer_from_an_occurrence_with_its_own_answer_queues_it_after_the_series() {
    let held = vec![standup(Vec::new()), weekly("w1", 1, Response::Declined)];
    let (d, (account_id, w1)) = daemon(held, |store, seeded| {
        (seeded.account_id, event_id(store, "w1"))
    })
    .await;
    let request = CalendarRespondRequest {
        note: Some("late".into()),
        ..for_series(answer_to(w1, Answer::Accepted))
    };

    let (row, occurrence) = queued(respond(&d.client, &request).await.unwrap());

    let occurrence = occurrence.expect("a row for the occurrence");
    assert_eq!(occurrence.client_token, "tok-1-one");
    assert!(row.row < occurrence.row, "the series first");
    let stored = rows(&d, account_id);
    let scopes: Vec<_> = stored.iter().map(|r| (r.id, r.scope)).collect();
    let series_first = [
        (row.row, ChangeScope::Series),
        (occurrence.row, ChangeScope::One),
    ];
    assert_eq!(scopes, series_first);
    let accepted = Some(CalendarChange::Respond {
        answer: Answer::Accepted,
        comment: Some("late".into()),
        notify: true,
        invitation: None,
    });
    for r in stored {
        let carried = (
            r.event_remote.as_deref(),
            r.series_remote.as_deref(),
            r.change,
        );
        let expected = (Some("w1"), Some("weekly"), accepted.clone());
        assert_eq!(carried, expected, "r{}: the same answer and note", r.id);
    }
    let again = respond(&d.client, &request).await.unwrap();
    let both = RespondOutcome::Queued {
        row: row.clone(),
        occurrence: Some(occurrence),
    };
    assert_eq!(again, both, "a retry finds both rows");
    assert_eq!(rows(&d, account_id).len(), 2);
}

/// The series row the first try of the cut-short answer queued for event `w1`.
fn cut_short_series_row(account_id: i64, w1: i64) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id,
        change: CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::Series,
        calendar_remote: "primary".into(),
        event_id: Some(w1),
        event_remote: Some("w1".into()),
        series_remote: Some("weekly".into()),
        label: "Event w1".into(),
        starts_at: Some(nine() + DAY),
        start_date: None,
        not_before: unix_now(),
        client_token: "tok-1".into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

/// The first try queued the series row, then the connection closed before the second.
#[tokio::test]
async fn a_series_answer_cut_short_after_its_first_row_queues_the_second_on_the_retry() {
    let held = vec![standup(Vec::new()), weekly("w1", 1, Response::Declined)];
    let (d, (account_id, w1, first)) = daemon(held, |store, seeded| {
        let w1 = event_id(store, "w1");
        let new = cut_short_series_row(seeded.account_id, w1);
        let CalendarOutboxOutcome::Enqueued { row } = outbox_at(
            store,
            CalendarOutboxWrite::Enqueue(Box::new(new)),
            unix_now(),
        ) else {
            panic!("an enqueue answers its row");
        };
        (seeded.account_id, w1, row)
    })
    .await;

    let outcome = respond(&d.client, &for_series(answer_to(w1, Answer::Accepted))).await;

    let (row, occurrence) = queued(outcome.unwrap());
    assert_eq!(row, token(first, "tok-1"));
    let occurrence = occurrence.expect("the row the first try did not queue");
    assert_eq!(occurrence.client_token, "tok-1-one");
    let scopes: Vec<_> = (rows(&d, account_id).iter())
        .map(|r| (r.id, r.scope))
        .collect();
    let expected = [
        (first, ChangeScope::Series),
        (occurrence.row, ChangeScope::One),
    ];
    assert_eq!(scopes, expected);
}

/// A sent row stays until a re-read shows its answer, and longer while an older row of its
/// occurrence is kept, so the stored event may hold the answer while the row is still there.
#[tokio::test]
async fn a_retry_after_its_row_was_sent_and_the_event_shows_the_answer_answers_the_same() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], ids).await;
    let request = answer_to(standup, Answer::Accepted);
    let first = respond(&d.client, &request).await.unwrap();
    let row = rows(&d, account_id)[0].id;
    let mut store = Store::open(&d.paths.db_file()).unwrap();
    let later = unix_now() + 60;
    assert_eq!(claim_at(&mut store, account_id, later), Some(row));
    outbox_at(
        &mut store,
        CalendarOutboxWrite::Sent {
            id: row,
            found: None,
        },
        later,
    );
    let reread = "UPDATE events SET my_response = 'accepted' WHERE id = ?1";
    store.conn().execute(reread, [standup]).unwrap();

    let again = respond(&d.client, &request).await.unwrap();

    assert_eq!(again, first, "the row the first try queued");
    assert_eq!(rows(&d, account_id).len(), 1);
}

/// The event read without the first try's rows may already show the answer (a re-read, after
/// the series row was sent): the second try still answers with the occurrence's row.
#[tokio::test]
async fn a_series_retry_keeps_the_occurrences_row_once_the_event_shows_the_answer() {
    let held = vec![standup(Vec::new()), weekly("w1", 1, Response::Declined)];
    let (d, (account_id, w1)) = daemon(held, |store, seeded| {
        (seeded.account_id, event_id(store, "w1"))
    })
    .await;
    let request = for_series(answer_to(w1, Answer::Accepted));
    let first = respond(&d.client, &request).await.unwrap();
    let store = Store::open(&d.paths.db_file()).unwrap();
    let reread = "UPDATE events SET my_response = 'accepted' WHERE id = ?1";
    store.conn().execute(reread, [w1]).unwrap();

    let again = respond(&d.client, &request).await.unwrap();

    let (_, occurrence) = queued(first.clone());
    let occurrence = occurrence.map(|row| row.client_token);
    assert_eq!(occurrence.as_deref(), Some("tok-1-one"));
    assert_eq!(again, first, "both rows the first try queued");
    assert_eq!(rows(&d, account_id).len(), 2);
}

/// A retry is judged without every row its first try queued, the occurrence's own row
/// included: the account dropped from the guests since then is refused, and nothing is added.
#[tokio::test]
async fn a_series_retry_is_judged_without_the_occurrences_row_too() {
    let held = vec![standup(Vec::new()), weekly("w1", 1, Response::Declined)];
    let (d, (account_id, w1)) = daemon(held, |store, seeded| {
        (seeded.account_id, event_id(store, "w1"))
    })
    .await;
    let request = for_series(answer_to(w1, Answer::Accepted));
    let (_, occurrence) = queued(respond(&d.client, &request).await.unwrap());
    assert!(occurrence.is_some(), "the first try queued two rows");
    let first = rows(&d, account_id);
    let store = Store::open(&d.paths.db_file()).unwrap();
    let dropped = "UPDATE events SET my_response = 'none' WHERE id = ?1";
    store.conn().execute(dropped, [w1]).unwrap();

    let refused = respond(&d.client, &request).await.unwrap_err();

    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert_eq!(
        refused.message,
        "You are not a guest of this event, so there is nothing to answer."
    );
    assert_eq!(rows(&d, account_id), first, "the first try's two rows only");
}

#[test]
fn the_answer_comes_before_image_remote_and_is_retry_safe() {
    assert_eq!(names::ALL.len(), 46);
    assert_eq!(names::ALL[39], names::CALENDAR_RESPOND);
    assert_eq!(names::ALL.last(), Some(&names::IMAGE_REMOTE));
    assert!(retry_safe(names::CALENDAR_RESPOND));
}
