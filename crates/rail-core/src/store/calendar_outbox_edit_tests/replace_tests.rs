//! The replace that swaps a queued row for its replacement in one transaction: the key a new
//! event keeps, each refusal writing nothing, a repeated token, and the undo of the new row.

use super::super::Store;
use super::super::calendar::CalendarWrite;
use super::super::calendar_events_tests::store_with_two_calendars;
use super::super::calendar_outbox::{
    CalendarOutboxOutcome, CalendarOutboxRow, CalendarOutboxWrite, EditRefusal, NewCalendarWrite,
    ReplaceOutcome,
};
use super::super::calendar_outbox_claim_tests::{claimed_id, enqueue, rows, write};
use super::super::calendar_outbox_event_tests::{
    create, delete, draft, half_hour, key, retitled, update,
};
use super::super::calendar_outbox_undo_tests::exists;
use super::super::calendar_tests::NOW;
use super::{busy, claimed_create, fail, refused};
use crate::calendar::change::ChangeScope;
use crate::ops::RowToken;

fn token(row: i64, client_token: &str) -> RowToken {
    RowToken {
        row,
        client_token: client_token.into(),
    }
}

/// Queue `new` in place of `replaces` at `NOW`.
fn replace(store: &mut Store, new: NewCalendarWrite, replaces: RowToken) -> ReplaceOutcome {
    let write_replace = CalendarOutboxWrite::Replace {
        new: Box::new(new),
        replaces,
    };
    match write(store, write_replace, NOW) {
        CalendarOutboxOutcome::Replaced(outcome) => outcome,
        other => panic!("a replace answers what it did, not {other:?}"),
    }
}

/// Account 1's new event saved again with `token` and a key of its own, `key(2)`.
fn saved_again(token: &str) -> NewCalendarWrite {
    create(token, &key(2), draft(half_hour(NOW + 7200)))
}

/// Every row of account 1, by id: what a refused replace must leave as it was.
fn snapshot(store: &Store) -> Vec<CalendarOutboxRow> {
    store.calendar_writes(&[1]).unwrap()
}

#[test]
fn replace_keeps_the_key() {
    let (mut store, _) = store_with_two_calendars();
    let old = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );

    let outcome = replace(&mut store, saved_again("t2"), token(old, "t1"));

    let listed = store.calendar_writes(&[1]).unwrap();
    assert_eq!(listed.len(), 1, "one row is left");
    let new = &listed[0];
    assert_eq!(outcome, ReplaceOutcome::Queued { row: new.id });
    assert_ne!(new.id, old);
    assert_eq!(new.client_token, "t2");
    assert_eq!(new.create_key, Some(key(1)), "the replaced row's key");
    assert_eq!(new.event_remote, Some(key(1)), "and its chosen id");
    assert_eq!(new.change, Some(saved_again("t2").change));
}

/// A Microsoft 365 new event names no event until it is sent: the replacement keeps the key
/// and names none either.
#[test]
fn replace_keeps_a_key_that_names_no_event() {
    let (mut store, _) = store_with_two_calendars();
    let unnamed = NewCalendarWrite {
        event_remote: None,
        ..create("t1", &key(1), draft(half_hour(NOW + 3600)))
    };
    let old = enqueue(&mut store, unnamed);

    let outcome = replace(&mut store, saved_again("t2"), token(old, "t1"));

    let listed = snapshot(&store);
    let kept: Vec<_> = (listed.iter())
        .map(|row| {
            (
                row.client_token.as_str(),
                &row.create_key,
                &row.event_remote,
            )
        })
        .collect();
    assert_eq!(kept, [("t2", &Some(key(1)), &None)]);
    assert_eq!(outcome, ReplaceOutcome::Queued { row: listed[0].id });
}

#[test]
fn a_failed_change_is_replaced_by_one_of_the_same_event() {
    let (mut store, _) = store_with_two_calendars();
    let old = enqueue(
        &mut store,
        update("t1", ("e1", None), ChangeScope::One, retitled("a", "b")),
    );
    assert_eq!(claimed_id(&mut store, NOW), Some(old));
    fail(&mut store, old, refused("conflict"), false);
    let again = update("t2", ("e1", None), ChangeScope::One, retitled("a", "c"));

    let outcome = replace(&mut store, again.clone(), token(old, "t1"));

    let listed = store.calendar_writes(&[1]).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(outcome, ReplaceOutcome::Queued { row: listed[0].id });
    assert_eq!(listed[0].change, Some(again.change));
    assert_eq!(listed[0].create_key, None);
}

#[test]
fn a_replace_of_another_kind_or_calendar_is_refused_and_writes_nothing() {
    let (mut store, _) = store_with_two_calendars();
    let edit = retitled("a", "b");
    let changed = enqueue(
        &mut store,
        update("t2", ("e1", None), ChangeScope::One, edit),
    );
    assert_eq!(claimed_id(&mut store, NOW), Some(changed));
    fail(&mut store, changed, refused("conflict"), false);
    let created = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    let before = snapshot(&store);
    let in_team = NewCalendarWrite {
        calendar_remote: "team".into(),
        ..saved_again("t4")
    };
    let other_event = NewCalendarWrite {
        event_id: Some(8),
        ..update("t7", ("e2", None), ChangeScope::One, retitled("a", "c"))
    };
    let cases = [
        (
            update("t3", ("e1", None), ChangeScope::One, retitled("a", "c")),
            token(created, "t1"),
        ),
        (saved_again("t5"), token(changed, "t2")),
        (in_team, token(created, "t1")),
        (other_event, token(changed, "t2")),
        (
            delete("t6", ("e1", None), ChangeScope::One),
            token(created, "t1"),
        ),
    ];

    for (new, replaces) in cases {
        let outcome = replace(&mut store, new, replaces);
        assert_eq!(outcome, ReplaceOutcome::Refused(EditRefusal::NotHere));
    }

    assert_eq!(snapshot(&store), before, "both rows as they were");
}

#[test]
fn a_replace_whose_row_was_claimed_in_between_is_refused_and_writes_nothing() {
    let (mut store, id) = claimed_create();
    let before = snapshot(&store);

    let outcome = replace(&mut store, saved_again("t2"), token(id, "t1"));

    assert_eq!(outcome, ReplaceOutcome::Refused(EditRefusal::Sending));
    assert_eq!(snapshot(&store), before);
}

#[test]
fn a_replace_of_a_create_in_doubt_is_refused_and_writes_nothing() {
    let (mut store, id) = claimed_create();
    fail(&mut store, id, busy(), true);
    let before = snapshot(&store);

    let outcome = replace(&mut store, saved_again("t2"), token(id, "t1"));

    assert_eq!(outcome, ReplaceOutcome::Refused(EditRefusal::Unsettled));
    assert_eq!(snapshot(&store), before);
}

#[test]
fn a_replace_of_a_gone_row_or_with_another_token_is_missing_and_writes_nothing() {
    let (mut store, _) = store_with_two_calendars();
    let old = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    let before = snapshot(&store);

    let wrong_token = replace(&mut store, saved_again("t2"), token(old, "t9"));
    let unknown = replace(&mut store, saved_again("t2"), token(old + 100, "t1"));

    assert_eq!(
        (wrong_token, unknown),
        (ReplaceOutcome::Missing, ReplaceOutcome::Missing)
    );
    assert_eq!(snapshot(&store), before);
}

/// A replace that is sent again answers the row its first run made and takes nothing more,
/// even when it now names another row.
#[test]
fn a_repeated_token_with_replaces_deletes_nothing_more() {
    let (mut store, _) = store_with_two_calendars();
    let first = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    let other = enqueue(
        &mut store,
        create("t3", &key(3), draft(half_hour(NOW + 3600))),
    );
    let first_run = replace(&mut store, saved_again("t2"), token(first, "t1"));
    let row = snapshot(&store).last().map_or(0, |row| row.id);
    assert_eq!(first_run, ReplaceOutcome::Queued { row }, "the newest row");

    let again = replace(&mut store, saved_again("t2"), token(first, "t1"));
    let elsewhere = replace(&mut store, saved_again("t2"), token(other, "t3"));

    assert_eq!(again, ReplaceOutcome::Queued { row });
    assert_eq!(elsewhere, ReplaceOutcome::Queued { row });
    assert_eq!(rows(&store), 2, "the replacement and the other row");
    assert!(exists(&store, other));
}

/// The replace is one transaction: when the new row cannot be written, the old one stays.
#[test]
fn the_replace_deletes_and_inserts_in_one_transaction() {
    let (mut store, _) = store_with_two_calendars();
    let old = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    let unwritable = NewCalendarWrite {
        event_id: Some(5),
        ..saved_again("t2")
    };
    let before = snapshot(&store);
    let write_replace = CalendarOutboxWrite::Replace {
        new: Box::new(unwritable),
        replaces: token(old, "t1"),
    };

    let result = store.calendar_write(&CalendarWrite::Outbox(write_replace), NOW);

    assert!(
        result.is_err(),
        "a new event naming a stored one breaks a CHECK"
    );
    assert_eq!(snapshot(&store), before, "the old row stays");
}

#[test]
fn an_undo_of_the_new_row_leaves_neither_row() {
    let (mut store, _) = store_with_two_calendars();
    let old = enqueue(
        &mut store,
        create("t1", &key(1), draft(half_hour(NOW + 3600))),
    );
    let outcome = replace(&mut store, saved_again("t2"), token(old, "t1"));
    let row = snapshot(&store).last().map_or(0, |row| row.id);
    assert_eq!(outcome, ReplaceOutcome::Queued { row });
    assert_ne!(row, old);

    let undo = CalendarOutboxWrite::Undo {
        rows: vec![token(row, "t2")],
    };
    let outcome = write(&mut store, undo, NOW + 1);

    assert!(
        matches!(&outcome, CalendarOutboxOutcome::Undone { undone, .. } if undone == &[row]),
        "{outcome:?}"
    );
    assert_eq!(rows(&store), 0);
}
