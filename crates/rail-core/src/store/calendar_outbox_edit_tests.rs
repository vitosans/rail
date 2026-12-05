//! The rule for which queued changes a save may take the place of, or give back to be edited:
//! each kind and state for each taker, the doubt on a new event, and the replace that swaps a
//! row for its replacement in one transaction, keeping a new event's key (`replace_tests`).

mod replace_tests;

use super::Store;
use super::calendar_events_tests::store_with_two_calendars;
use super::calendar_outbox::{
    CalendarOutboxKind, CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxState,
    CalendarOutboxWrite, EditBy, EditRefusal, MAX_WRITE_AGE, edit_rule,
};
use super::calendar_outbox_claim_tests::{answer, claimed_id, enqueue, write};
use super::calendar_outbox_edit::row_editable;
use super::calendar_outbox_event_tests::{create, delete, draft, half_hour, key, retitled, update};
use super::calendar_tests::NOW;
use super::outbox::Failure;
use crate::calendar::change::{CREATE_GONE, ChangeScope};
use crate::config::AccountKind;
use crate::ops::{RowToken, edit_words};

const CHANGE: EditBy<'static> = EditBy::Change;
/// A new event of account 1's calendar `primary`, saved again.
const SAVED_AGAIN: EditBy<'static> = EditBy::ReplaceCreate {
    account_id: 1,
    calendar_remote: "primary",
};
/// A change to stored event 7, saved again.
const CHANGED_AGAIN: EditBy<'static> = EditBy::ReplaceUpdate { event_id: 7 };
const TAKERS: [EditBy<'static>; 3] = [CHANGE, SAVED_AGAIN, CHANGED_AGAIN];
/// When a try settles in these tests.
const SETTLED: i64 = NOW + 5;

/// Account 1's row of `kind` in `state`, as the store reads one: a new event of `primary`, or
/// a change to stored event 7.
fn row(kind: CalendarOutboxKind, state: CalendarOutboxState, in_doubt: bool) -> CalendarOutboxRow {
    let new = match kind {
        CalendarOutboxKind::Respond => answer("t1", "e1", None),
        CalendarOutboxKind::Create => create("t1", &key(1), draft(half_hour(NOW))),
        CalendarOutboxKind::Update => {
            update("t1", ("e1", None), ChangeScope::One, retitled("a", "b"))
        }
        CalendarOutboxKind::Delete => delete("t1", ("e1", None), ChangeScope::One),
    };
    CalendarOutboxRow {
        id: 12,
        account_id: new.account_id,
        kind,
        scope: new.scope,
        calendar_remote: new.calendar_remote,
        event_id: new.event_id,
        event_remote: new.event_remote,
        series_remote: new.series_remote,
        label: new.label,
        starts_at: new.starts_at,
        start_date: new.start_date,
        change: Some(new.change),
        state,
        not_before: NOW,
        expires_at: NOW + 1,
        attempts: 0,
        inflight_at: None,
        sent_at: None,
        rereads: 0,
        last_error: None,
        client_token: new.client_token,
        created_at: NOW,
        message_id: None,
        ical_uid: None,
        create_key: new.create_key,
        in_doubt,
    }
}

/// What each taker gets for `row`: `calendar.change`, a new event saved again, a change saved
/// again.
fn judged(row: &CalendarOutboxRow) -> [Result<(), EditRefusal>; 3] {
    TAKERS.map(|by| edit_rule(row, by))
}

#[test]
fn each_kind_and_state_meets_the_rule_for_each_taker() {
    use CalendarOutboxKind::{Create, Delete, Respond, Update};
    use CalendarOutboxState::{Failed, Inflight, Pending, Sent};
    use EditRefusal::{MayHaveAdded, NotHere, Sending, Unsettled};
    let not_here = [Err(NotHere); 3];
    // What the two takers of a new event get, then what a change saved again gets.
    let create = |refusal: Result<(), EditRefusal>| [refusal, refusal, Err(NotHere)];
    let update = |refusal: Result<(), EditRefusal>| [refusal, Err(NotHere), refusal];
    let cases = [
        (row(Respond, Pending, false), not_here),
        (row(Respond, Failed, false), not_here),
        (row(Respond, Inflight, false), not_here),
        (row(Respond, Sent, false), not_here),
        (row(Delete, Pending, false), not_here),
        (row(Delete, Failed, false), not_here),
        (row(Delete, Inflight, false), not_here),
        (row(Delete, Sent, false), not_here),
        (row(Create, Pending, false), create(Ok(()))),
        (row(Create, Failed, false), create(Ok(()))),
        (row(Create, Inflight, false), create(Err(Sending))),
        (row(Create, Sent, false), create(Err(Sending))),
        (row(Create, Pending, true), create(Err(Unsettled))),
        (row(Create, Failed, true), create(Err(MayHaveAdded))),
        (row(Update, Pending, false), not_here),
        (row(Update, Inflight, false), update(Err(Sending))),
        (row(Update, Sent, false), update(Err(Sending))),
        (row(Update, Failed, false), update(Ok(()))),
    ];
    for (row, expected) in cases {
        assert_eq!(judged(&row), expected, "{row:?}");
        assert_eq!(
            row_editable(&row),
            expected[0],
            "the listing agrees: {row:?}"
        );
    }
}

/// A row that is the wrong kind and claimed gets the first words; so does one of another
/// account, calendar or event than the taker's.
#[test]
fn another_kind_account_calendar_or_event_comes_before_anything_else() {
    use CalendarOutboxKind::{Create, Update};
    use CalendarOutboxState::{Failed, Sent};
    let other_account = CalendarOutboxRow {
        account_id: 2,
        ..row(Create, Failed, false)
    };
    let other_calendar = CalendarOutboxRow {
        calendar_remote: "team".into(),
        ..row(Create, Failed, false)
    };
    let other_event = CalendarOutboxRow {
        event_id: Some(8),
        ..row(Update, Failed, false)
    };
    let cases = [
        (row(Create, Sent, false), CHANGED_AGAIN),
        (row(Update, Sent, false), SAVED_AGAIN),
        (row(Create, Failed, true), CHANGED_AGAIN),
        (other_account, SAVED_AGAIN),
        (other_calendar, SAVED_AGAIN),
        (other_event, CHANGED_AGAIN),
    ];
    for (row, by) in cases {
        assert_eq!(
            edit_rule(&row, by),
            Err(EditRefusal::NotHere),
            "{row:?} {by:?}"
        );
    }
}

/// A change this build cannot read cannot be given back, whatever its state, and the listing
/// says so too.
#[test]
fn a_change_whose_payload_cannot_be_read_is_not_editable() {
    use CalendarOutboxState::{Failed, Inflight, Sent};
    for kind in [CalendarOutboxKind::Create, CalendarOutboxKind::Update] {
        for state in [Failed, Inflight, Sent] {
            let unread = CalendarOutboxRow {
                change: None,
                ..row(kind, state, false)
            };
            let refused = Err(EditRefusal::NotHere);
            assert_eq!(edit_rule(&unread, CHANGE), refused, "{unread:?}");
            assert_eq!(row_editable(&unread), refused, "{unread:?}");
        }
    }
}

/// No outbox write's `Debug` shows a client token: a replace shows its new row and the replaced
/// row's id, an undo its rows' ids, a retry its row's id.
#[test]
fn no_write_shows_a_client_token_in_its_debug() {
    let token = |row, client_token: &str| RowToken {
        row,
        client_token: client_token.into(),
    };
    let new = Box::new(create("secret-new", &key(1), draft(half_hour(NOW))));
    let writes = [
        (
            CalendarOutboxWrite::Replace {
                new,
                replaces: token(7, "secret-replaced"),
            },
            "replaces: 7",
        ),
        (
            CalendarOutboxWrite::Undo {
                rows: vec![token(8, "secret-undone")],
            },
            "rows: [8]",
        ),
        (
            CalendarOutboxWrite::Retry {
                id: 9,
                client_token: "secret-retried".into(),
            },
            "id: 9",
        ),
    ];
    for (write, ids) in writes {
        let shown = format!("{write:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains(ids), "{shown}");
    }
}

/// A store with account 1's new event queued, its row claimed now.
fn claimed_create() -> (Store, i64) {
    let (mut store, _) = store_with_two_calendars();
    let id = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    (store, id)
}

/// Settle row `id` with `failure`, in doubt or not.
fn fail(store: &mut Store, id: i64, failure: Failure, doubt: bool) {
    let fail = CalendarOutboxWrite::Fail {
        id,
        failure,
        found: None,
        doubt,
    };
    assert!(matches!(
        write(store, fail, SETTLED),
        CalendarOutboxOutcome::Failed { .. }
    ));
}

fn refused(error: &str) -> Failure {
    Failure::Permanent(error.into())
}

fn busy() -> Failure {
    Failure::Transient {
        error: "busy".into(),
        retry_at: SETTLED + 60,
    }
}

fn read(store: &Store, id: i64) -> CalendarOutboxRow {
    store.calendar_row(id).unwrap().expect("the row is there")
}

/// What `calendar.change` and a new event saved again get for row `id`.
fn both(store: &Store, id: i64) -> [Result<(), EditRefusal>; 2] {
    let row = read(store, id);
    [edit_rule(&row, CHANGE), edit_rule(&row, SAVED_AGAIN)]
}

#[test]
fn the_editable_rule_takes_a_tried_create_with_no_doubt() {
    let (mut store, id) = claimed_create();
    fail(
        &mut store,
        id,
        refused("Google Calendar refused the event"),
        false,
    );

    let row = read(&store, id);

    assert_eq!((row.inflight_at, row.in_doubt), (Some(NOW), false));
    assert_eq!(both(&store, id), [Ok(()), Ok(())]);
}

#[test]
fn it_refuses_a_create_in_doubt_with_the_new_words() {
    let (mut store, id) = claimed_create();
    fail(
        &mut store,
        id,
        refused("Google Calendar did not answer"),
        true,
    );

    let refusal = Err(EditRefusal::MayHaveAdded);
    assert_eq!(both(&store, id), [refusal, refusal]);
    let words = edit_words(EditRefusal::MayHaveAdded, id, AccountKind::Gmail);
    let end = format!("retry it, or take it back with rail calendar undo r{id}.");
    assert!(words.ends_with(&end), "{words}");
}

#[test]
fn a_pending_create_in_doubt_is_refused_with_words_that_claim_no_send() {
    let (mut store, id) = claimed_create();
    fail(&mut store, id, busy(), true);
    assert_eq!(read(&store, id).state, CalendarOutboxState::Pending);

    let refusal = Err(EditRefusal::Unsettled);
    assert_eq!(both(&store, id), [refusal, refusal]);
    for (kind, service) in [
        (AccountKind::Gmail, "Google Calendar"),
        (AccountKind::M365, "Microsoft 365"),
    ] {
        let words = edit_words(EditRefusal::Unsettled, id, kind);
        let expected = format!(
            "Rail could not tell whether an earlier try reached {service}, so this change \
             cannot be edited; take it back, or wait while Rail looks for it."
        );
        assert_eq!(words, expected);
    }
}

#[test]
fn a_failed_create_in_doubt_retried_is_still_refused_with_words_that_claim_no_send() {
    let (mut store, id) = claimed_create();
    fail(&mut store, id, refused("timed out"), true);
    let retry = CalendarOutboxWrite::Retry {
        id,
        client_token: "t1".into(),
    };
    assert_eq!(
        write(&mut store, retry, SETTLED),
        CalendarOutboxOutcome::Retried(true)
    );
    let row = read(&store, id);
    assert_eq!((row.state, row.attempts), (CalendarOutboxState::Pending, 0));

    let refusal = Err(EditRefusal::Unsettled);
    assert_eq!(both(&store, id), [refusal, refusal]);
}

#[test]
fn a_gone_create_is_refused_with_its_own_words() {
    let (mut store, id) = claimed_create();
    fail(&mut store, id, refused(CREATE_GONE), true);

    let refusal = Err(EditRefusal::Gone);
    assert_eq!(both(&store, id), [refusal, refusal]);
    let words = edit_words(EditRefusal::Gone, id, AccountKind::Gmail);
    assert!(
        words.contains(&format!("rail calendar undo r{id} ")),
        "{words}"
    );
}

#[test]
fn a_failed_create_that_never_was_claimed_is_taken_by_both() {
    let (mut store, _) = store_with_two_calendars();
    let id = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    let week = i64::try_from(MAX_WRITE_AGE.as_secs()).unwrap();
    assert_eq!(
        claimed_id(&mut store, NOW + week),
        None,
        "it expires unclaimed"
    );
    let row = read(&store, id);
    assert_eq!(
        (row.state, row.attempts, row.inflight_at),
        (CalendarOutboxState::Failed, 0, None)
    );

    assert_eq!(both(&store, id), [Ok(()), Ok(())]);
}

#[test]
fn each_refusal_has_the_words_both_front_ends_show() {
    let cases = [
        (
            EditRefusal::NotHere,
            "Change r12 cannot be edited here.".to_string(),
        ),
        (
            EditRefusal::Sending,
            "Rail has sent that change, or is sending it now; edit the event again once the \
             next sync shows it."
                .to_string(),
        ),
        (
            EditRefusal::Unsettled,
            crate::ops::doubt_unsettled(AccountKind::M365),
        ),
        (EditRefusal::MayHaveAdded, crate::ops::may_have_added(12)),
        (EditRefusal::Gone, crate::ops::added_then_gone(12)),
    ];
    for (refusal, words) in cases {
        assert_eq!(edit_words(refusal, 12, AccountKind::M365), words);
    }
}

#[test]
fn a_row_is_read_by_id_and_by_its_token() {
    let (mut store, _) = store_with_two_calendars();
    let id = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );

    let found = store
        .calendar_row(id)
        .unwrap()
        .map(|row| (row.id, row.client_token));

    assert_eq!(found, Some((id, "t1".to_string())));
    assert_eq!(store.calendar_row(id + 1).unwrap().map(|row| row.id), None);
    assert_eq!(store.calendar_row_queued_with("t1").unwrap(), Some(id));
    assert_eq!(store.calendar_row_queued_with("t2").unwrap(), None);
}

/// Whether account `who`'s event `e1` of series `weekly` in calendar `calendar` has a deletion
/// waiting.
fn waiting(store: &Store, who: i64, calendar: &str) -> bool {
    store
        .delete_waiting(who, calendar, "e1", Some("weekly"))
        .unwrap()
}

#[test]
fn a_deletion_waits_while_it_is_queued_sending_or_sent_and_covers_its_series() {
    let (mut store, _) = store_with_two_calendars();
    assert!(!waiting(&store, 1, "primary"), "nothing queued");
    let id = enqueue(&mut store, delete("t1", ("e1", None), ChangeScope::One));
    assert!(waiting(&store, 1, "primary"), "queued");
    assert!(!waiting(&store, 2, "primary"), "another account's event");
    assert!(!waiting(&store, 1, "team"), "another calendar's event");
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    assert!(waiting(&store, 1, "primary"), "sending");
    fail(&mut store, id, refused("refused"), false);
    assert!(
        !waiting(&store, 1, "primary"),
        "a failed deletion waits for nothing"
    );

    let series = delete("t2", ("e0", Some("weekly")), ChangeScope::Series);
    let id = enqueue(&mut store, series);
    assert!(
        waiting(&store, 1, "primary"),
        "the whole series' deletion covers it"
    );
    assert!(
        !store.delete_waiting(1, "primary", "e1", None).unwrap(),
        "not an event of no series"
    );
    assert_eq!(claimed_id(&mut store, NOW), Some(id));
    let sent = CalendarOutboxWrite::Sent { id, found: None };
    write(&mut store, sent, NOW);
    assert!(waiting(&store, 1, "primary"), "sent and not shown yet");
}

/// A deletion of one occurrence covers only that occurrence, not its series.
#[test]
fn a_deletion_of_one_occurrence_does_not_cover_the_rest_of_its_series() {
    let (mut store, _) = store_with_two_calendars();
    enqueue(
        &mut store,
        delete("t1", ("e0", Some("weekly")), ChangeScope::One),
    );
    assert!(!waiting(&store, 1, "primary"));
    assert!(
        store
            .delete_waiting(1, "primary", "e0", Some("weekly"))
            .unwrap()
    );
}
