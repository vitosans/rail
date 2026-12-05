//! The calendar outbox's answers from a send: sent, a transient or permanent failure, a
//! release for a login, and the restart's recover. A row's first claim (`inflight_at`) stays
//! through all of them. A sent answer to an invitation in mail is recorded on the invitation,
//! and one sent by mail takes its row with it.

use super::Store;
use super::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxState, CalendarOutboxWrite, NewCalendarWrite,
};
use super::calendar_outbox_claim_tests::{answer, claim, claimed_id, column, enqueue, write};
use super::calendar_tests::{NOW, store_with_two_accounts};
use super::invitation_answer_tests::reply;
use super::invitations_tests::{self, one_message, store_body};
use super::outbox::{Failure, MAX_ATTEMPTS};
use crate::calendar::change::CalendarChange;
use crate::calendar::invitation::{InvitationFacts, InviteMethod};
use crate::calendar::model::Answer;
use crate::provider::Body;
use crate::sync::manager::retry_delay;

/// The account `one_message` puts message `m1` in.
const WORK: i64 = 2;
/// `m1`'s message id, which `one_message` checks.
const M1: i64 = 3;
/// When the provider took the answer.
const SENT_AT: i64 = NOW + 5;

fn transient(retry_at: i64) -> Failure {
    Failure::Transient {
        error: "timeout".into(),
        retry_at,
    }
}

fn fail(store: &mut super::Store, id: i64, failure: Failure, now: i64) -> (bool, i64) {
    match write(
        store,
        CalendarOutboxWrite::Fail {
            id,
            failure,
            found: None,
            doubt: false,
        },
        now,
    ) {
        CalendarOutboxOutcome::Failed {
            gave_up,
            row: Some(row),
        } => (gave_up, row.attempts.into()),
        other => panic!("a fail answers with the row, not {other:?}"),
    }
}

#[test]
fn a_sent_row_is_kept_as_sent_and_frees_the_next_row_of_its_occurrence() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", None));
    let second = enqueue(&mut store, answer("t2", "e1", None));
    assert_eq!(claimed_id(&mut store, NOW), Some(first));
    fail(&mut store, first, transient(NOW), NOW);
    assert_eq!(claimed_id(&mut store, NOW + 1), Some(first));
    let done = write(
        &mut store,
        CalendarOutboxWrite::Sent {
            id: first,
            found: None,
        },
        NOW + 5,
    );
    assert_eq!(done, CalendarOutboxOutcome::Done);
    assert_eq!(column::<String>(&store, first, "state"), "sent");
    assert_eq!(
        column::<Option<i64>>(&store, first, "sent_at"),
        Some(NOW + 5)
    );
    assert_eq!(column::<Option<String>>(&store, first, "last_error"), None);
    assert_eq!(
        column::<Option<i64>>(&store, first, "inflight_at"),
        Some(NOW)
    );
    assert_eq!(claimed_id(&mut store, NOW + 5), Some(second));
}

/// The sender passes `retry_delay` of the attempt it counts; the first is a minute.
#[test]
fn a_transient_failure_queues_the_row_again_after_its_backoff() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    claim(&mut store, NOW).expect("due");
    let backoff = i64::try_from(retry_delay(1).as_secs()).unwrap();
    let (gave_up, attempts) = fail(&mut store, id, transient(NOW + backoff), NOW);
    assert!(!gave_up);
    assert_eq!(attempts, 1);
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<i64>(&store, id, "not_before"), NOW + 60);
    assert_eq!(column::<String>(&store, id, "last_error"), "timeout");
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    assert_eq!(claimed_id(&mut store, NOW + 59), None);
    assert_eq!(claimed_id(&mut store, NOW + 60), Some(id));
}

#[test]
fn the_last_attempt_gives_up() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    for attempt in 1..MAX_ATTEMPTS {
        assert_eq!(claimed_id(&mut store, NOW), Some(id), "attempt {attempt}");
        let (gave_up, attempts) = fail(&mut store, id, transient(NOW), NOW);
        assert!(!gave_up, "attempt {attempt}");
        assert_eq!(attempts, i64::from(attempt));
    }
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    let (gave_up, attempts) = fail(&mut store, id, transient(NOW), NOW);
    assert!(gave_up);
    assert_eq!(attempts, i64::from(MAX_ATTEMPTS));
    assert_eq!(column::<String>(&store, id, "state"), "failed");
    assert_eq!(
        column::<String>(&store, id, "last_error"),
        "gave up after 20 attempts: timeout"
    );
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    assert_eq!(claimed_id(&mut store, NOW), None);
}

#[test]
fn a_permanent_failure_fails_at_once_and_frees_the_next_row_of_its_occurrence() {
    let mut store = store_with_two_accounts();
    let first = enqueue(&mut store, answer("t1", "e1", None));
    let second = enqueue(&mut store, answer("t2", "e1", None));
    claim(&mut store, NOW).expect("due");
    let refused = Failure::Permanent("Google Calendar refused the change".into());
    let (gave_up, attempts) = fail(&mut store, first, refused, NOW);
    assert!(gave_up);
    assert_eq!(attempts, 1);
    assert_eq!(column::<String>(&store, first, "state"), "failed");
    assert_eq!(
        column::<String>(&store, first, "last_error"),
        "Google Calendar refused the change"
    );
    assert_eq!(
        column::<Option<i64>>(&store, first, "inflight_at"),
        Some(NOW)
    );
    assert_eq!(claimed_id(&mut store, NOW), Some(second));
}

#[test]
fn a_failure_of_a_row_that_is_gone_answers_with_no_row() {
    let mut store = store_with_two_accounts();
    let outcome = write(
        &mut store,
        CalendarOutboxWrite::Fail {
            id: 99,
            failure: transient(NOW),
            found: None,
            doubt: false,
        },
        NOW,
    );
    assert_eq!(
        outcome,
        CalendarOutboxOutcome::Failed {
            gave_up: false,
            row: None
        }
    );
}

#[test]
fn a_released_row_counts_no_attempt_and_keeps_its_first_claim() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    claim(&mut store, NOW).expect("due");
    let done = write(
        &mut store,
        CalendarOutboxWrite::Release {
            id,
            found: None,
            doubt: false,
        },
        NOW + 1,
    );
    assert_eq!(done, CalendarOutboxOutcome::Done);
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<i64>(&store, id, "attempts"), 0);
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    let again = claim(&mut store, NOW + 2).expect("claimed again");
    assert_eq!(again.inflight_at, Some(NOW), "claimed before");
}

#[test]
fn a_recovered_row_keeps_its_first_claim_so_the_next_claim_shows_it() {
    let mut store = store_with_two_accounts();
    let id = enqueue(&mut store, answer("t1", "e1", None));
    let waiting = enqueue(&mut store, answer("t2", "e2", None));
    assert_eq!(claim(&mut store, NOW).map(|r| r.inflight_at), Some(None));
    let recovered = write(
        &mut store,
        CalendarOutboxWrite::Recover { account_id: 1 },
        NOW + 3,
    );
    assert_eq!(recovered, CalendarOutboxOutcome::Recovered(vec![id]));
    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    let row = claim(&mut store, NOW + 5).expect("claimed again");
    assert_eq!(row.id, id);
    assert_eq!(row.state, CalendarOutboxState::Inflight);
    assert_eq!(row.inflight_at, Some(NOW), "the first claim, from before");
    assert_eq!(column::<Option<i64>>(&store, id, "inflight_at"), Some(NOW));
    assert_eq!(column::<String>(&store, waiting, "state"), "pending");
}

#[test]
fn a_recover_moves_only_its_accounts_inflight_rows() {
    let mut store = store_with_two_accounts();
    let home = super::calendar_outbox::NewCalendarWrite {
        account_id: 2,
        ..answer("t1", "e1", None)
    };
    let id = enqueue(&mut store, home);
    let claimed = write(
        &mut store,
        CalendarOutboxWrite::Claim { account_id: 2 },
        NOW,
    );
    assert!(matches!(claimed, CalendarOutboxOutcome::Claimed(Some(_))));
    let recovered = write(
        &mut store,
        CalendarOutboxWrite::Recover { account_id: 1 },
        NOW,
    );
    assert_eq!(recovered, CalendarOutboxOutcome::Recovered(Vec::new()));
    assert_eq!(column::<String>(&store, id, "state"), "inflight");
}

/// `one_message`'s store, with an invitation in message `m1` that nobody has answered.
fn invited() -> Store {
    let mut store = one_message();
    let body = Body {
        text: "Join us".into(),
        invitation: Some(InvitationFacts::new(InviteMethod::Request)),
        ..Body::default()
    };
    store_body(&mut store, body);
    store
}

/// The work account's tentative answer to `m1`'s invitation, queued with `token`, its snapshot
/// naming message `remote`: on `event` when Rail holds the event, else on none.
fn invitation_answer(token: &str, event: Option<&str>, remote: &str) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id: WORK,
        change: CalendarChange::Respond {
            answer: Answer::Tentative,
            comment: None,
            notify: true,
            invitation: Some(reply(remote)),
        },
        event_id: event.map(|_| 9),
        event_remote: event.map(str::to_string),
        message_id: Some(M1),
        ..answer(token, "", None)
    }
}

/// Queue `new` and claim it for the work account, as the sender does before a send; its row.
fn sending(store: &mut Store, new: NewCalendarWrite) -> i64 {
    let id = enqueue(store, new);
    let claim = CalendarOutboxWrite::Claim { account_id: WORK };
    match write(store, claim, NOW) {
        CalendarOutboxOutcome::Claimed(Some(row)) if row.id == id => id,
        other => panic!("not claimed: {other:?}"),
    }
}

fn sent(store: &mut Store, id: i64, found: Option<&str>) -> CalendarOutboxOutcome {
    let found = found.map(str::to_string);
    write(store, CalendarOutboxWrite::Sent { id, found }, SENT_AT)
}

/// `m1`'s recorded answer: the answer, when, and how it was given.
fn recorded(store: &Store) -> invitations_tests::Answer {
    invitations_tests::answer(store, "m1").expect("m1 has its invitation")
}

fn rows(store: &Store) -> i64 {
    let count = "SELECT COUNT(*) FROM calendar_outbox";
    store.conn().query_row(count, [], |r| r.get(0)).unwrap()
}

fn not_answered() -> invitations_tests::Answer {
    (None, None, None)
}

fn answered_by(by: &str) -> invitations_tests::Answer {
    (Some("tentative".into()), Some(SENT_AT), Some(by.into()))
}

#[test]
fn a_sent_answer_from_the_calendar_records_it_on_the_invitation() {
    let mut store = invited();
    let id = sending(&mut store, invitation_answer("t1", Some("e1"), "m1"));

    let done = sent(&mut store, id, None);

    assert_eq!(done, CalendarOutboxOutcome::Done);
    assert_eq!(recorded(&store), answered_by("calendar"));
    assert_eq!(column::<String>(&store, id, "state"), "sent");
    assert_eq!(
        column::<Option<String>>(&store, id, "event_remote"),
        Some("e1".into())
    );
}

#[test]
fn an_event_the_provider_found_is_the_rows_and_the_answer_is_the_calendars() {
    let mut store = invited();
    let id = sending(&mut store, invitation_answer("t1", None, "m1"));

    sent(&mut store, id, Some("found-1"));

    assert_eq!(column::<String>(&store, id, "state"), "sent");
    let event = column::<Option<String>>(&store, id, "event_remote");
    assert_eq!(
        event.as_deref(),
        Some("found-1"),
        "so a re-read of the event clears it"
    );
    assert_eq!(column::<Option<i64>>(&store, id, "sent_at"), Some(SENT_AT));
    assert_eq!(recorded(&store), answered_by("calendar"));
}

#[test]
fn an_answer_sent_by_mail_is_recorded_as_mails_and_its_row_goes() {
    let mut store = invited();
    let kept = enqueue(&mut store, answer("other", "e2", None));
    let id = sending(&mut store, invitation_answer("t1", None, "m1"));

    let done = sent(&mut store, id, None);

    assert_eq!(done, CalendarOutboxOutcome::Done);
    assert_eq!(recorded(&store), answered_by("mail"));
    assert_eq!(rows(&store), 1, "the row goes; no re-read could show it");
    assert_eq!(column::<String>(&store, kept, "state"), "pending");
}

#[test]
fn an_answer_is_not_recorded_once_the_message_id_names_another_message() {
    let mut store = invited();
    let by_calendar = sending(&mut store, invitation_answer("t1", Some("e1"), "gone-1"));
    sent(&mut store, by_calendar, None);
    let by_mail = sending(&mut store, invitation_answer("t2", None, "gone-2"));

    sent(&mut store, by_mail, None);

    assert_eq!(recorded(&store), not_answered(), "m1 is another message");
    assert_eq!(column::<String>(&store, by_calendar, "state"), "sent");
    assert_eq!(rows(&store), 1, "the row sent by mail goes all the same");
}

#[test]
fn an_answer_is_recorded_only_from_a_snapshot_and_only_in_its_own_account() {
    let mut store = invited();
    let unsnapped = NewCalendarWrite {
        change: answer("", "", None).change,
        ..invitation_answer("t1", Some("e1"), "m1")
    };
    let id = sending(&mut store, unsnapped);
    sent(&mut store, id, None);
    let elsewhere = NewCalendarWrite {
        account_id: 1,
        ..invitation_answer("t2", Some("e2"), "m1")
    };
    let other = enqueue(&mut store, elsewhere);
    claim(&mut store, NOW).expect("account 1's row");

    sent(&mut store, other, None);

    assert_eq!(recorded(&store), not_answered());
    assert_eq!(column::<String>(&store, other, "state"), "sent");
}

#[test]
fn a_sent_mark_for_a_row_that_is_not_sending_changes_nothing() {
    let mut store = invited();
    let id = enqueue(&mut store, invitation_answer("t1", None, "m1"));

    sent(&mut store, id, Some("found-1"));

    assert_eq!(column::<String>(&store, id, "state"), "pending");
    assert_eq!(column::<Option<String>>(&store, id, "event_remote"), None);
    assert_eq!(recorded(&store), not_answered());
    sent(&mut store, id, None);
    assert_eq!(
        rows(&store),
        1,
        "a pending row is not taken as sent by mail"
    );
    assert_eq!(recorded(&store), not_answered());
}

/// The event the provider found for row `id`, given with `failure`.
fn failed_with(store: &mut Store, id: i64, failure: Failure, found: &str) {
    let found = Some(found.to_string());
    let doubt = false;
    let fail = CalendarOutboxWrite::Fail {
        id,
        failure,
        found,
        doubt,
    };
    write(store, fail, NOW);
}

#[test]
fn an_event_found_before_a_failure_or_a_release_is_the_rows() {
    let mut store = invited();
    let failed = sending(&mut store, invitation_answer("t1", None, "m1"));
    failed_with(
        &mut store,
        failed,
        Failure::Permanent("refused".into()),
        "found-1",
    );
    let released = sending(&mut store, invitation_answer("t2", None, "m1"));
    let found = Some("found-2".to_string());
    write(
        &mut store,
        CalendarOutboxWrite::Release {
            id: released,
            found,
            doubt: false,
        },
        NOW,
    );

    let event = |id| column::<Option<String>>(&store, id, "event_remote");
    assert_eq!(event(failed).as_deref(), Some("found-1"));
    assert_eq!(event(released).as_deref(), Some("found-2"));
    assert_eq!(column::<String>(&store, failed, "state"), "failed");
    assert_eq!(column::<String>(&store, released, "state"), "pending");
    assert_eq!(recorded(&store), not_answered(), "nothing was answered");
}

#[test]
fn a_later_answer_to_an_event_found_before_a_failure_waits_behind_it() {
    let mut store = invited();
    let first = sending(&mut store, invitation_answer("t1", None, "m1"));
    failed_with(&mut store, first, transient(NOW + 60), "found-1");
    let later = NewCalendarWrite {
        account_id: WORK,
        ..answer("t2", "found-1", None)
    };
    enqueue(&mut store, later);

    let claim = CalendarOutboxWrite::Claim { account_id: WORK };
    let claimed = write(&mut store, claim, NOW + 1);

    assert_eq!(claimed, CalendarOutboxOutcome::Claimed(None), "it waits");
}

#[test]
fn a_found_event_is_taken_only_by_a_sending_row_that_names_none() {
    let mut store = invited();
    let waiting = enqueue(&mut store, invitation_answer("t1", None, "m1"));
    let found = Some("found-1".to_string());
    let doubt = false;
    let release = CalendarOutboxWrite::Release {
        id: waiting,
        found,
        doubt,
    };
    write(&mut store, release, NOW);
    failed_with(
        &mut store,
        waiting,
        Failure::Permanent("gone".into()),
        "found-1",
    );
    let unsent = column::<Option<String>>(&store, waiting, "event_remote");
    assert_eq!(unsent, None, "a row not sending takes no event");
    let named = sending(&mut store, invitation_answer("t2", Some("e1"), "m1"));

    failed_with(
        &mut store,
        named,
        Failure::Permanent("refused".into()),
        "found-2",
    );

    let event = column::<Option<String>>(&store, named, "event_remote");
    assert_eq!(
        event.as_deref(),
        Some("e1"),
        "a row's event does not change"
    );
}
