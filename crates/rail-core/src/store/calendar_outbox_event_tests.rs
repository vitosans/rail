//! New events, changes and deletions in the calendar outbox: a row keeps its change, the
//! queue lists it with no answer, a read marks its event with the row's token, and no `Debug`
//! shows its text. The builders here are the event kinds' rows for the other store tests.

use jiff::civil::date;

use super::Store;
use super::calendar_events_tests::{at, full, store_with_two_calendars, write_events};
use super::calendar_outbox::{CalendarOutboxKind, CalendarOutboxRow, NewCalendarWrite};
use super::calendar_outbox_claim_tests::{answer, enqueue};
use super::calendar_tests::NOW;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{EventChanges, EventDraft, EventTimes, Guest, TextChange};
use crate::calendar::model::Role;
use crate::ops::{QueuedWrite, RowToken, Untrusted, WriteKind, WriteMark, WriteState};

/// The zone every queued change here was written in.
pub(super) const ZONE: &str = "America/Los_Angeles";
pub(super) const TITLE: &str = "Budget sync";
pub(super) const PLACE: &str = "Room 4";
pub(super) const DESCRIPTION: &str = "Agenda in the doc.";
pub(super) const GUEST: &str = "dana@example.com";
/// The event file a create keeps.
pub(super) const TEXT: &str = "Title: Budget sync\nWhere: Room 4\n\nAgenda in the doc.\n";
const HALF_HOUR: i64 = 1800;

/// Half an hour from `starts_at`.
pub(super) fn half_hour(starts_at: i64) -> EventTimes {
    EventTimes::Timed {
        starts_at,
        ends_at: starts_at + HALF_HOUR,
    }
}

/// A new event at `times` with a title, a place, a description and one guest.
pub(super) fn draft(times: EventTimes) -> EventDraft {
    EventDraft {
        title: TITLE.into(),
        place: PLACE.into(),
        times,
        description: DESCRIPTION.into(),
        guests: vec![Guest {
            address: GUEST.into(),
            name: Some("Dana Reyes".into()),
            role: Role::Required,
        }],
        meeting: None,
        repeat: None,
    }
}

/// The create key numbered `n`: 26 characters from `a`-`v` and `0`-`9`, as a key is drawn.
pub(super) fn key(n: u32) -> String {
    format!("k{n:025}")
}

/// Account 1's new Google event `draft` in its calendar `primary`, queued with `token` and the
/// create key `key`, which is also the event's chosen id, and due now. A Microsoft 365 one
/// names no event until it is sent.
pub(super) fn create(token: &str, key: &str, draft: EventDraft) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Create {
            draft,
            zone: ZONE.into(),
            text: TEXT.into(),
        },
        event_id: None,
        event_remote: Some(key.into()),
        series_remote: None,
        label: TITLE.into(),
        create_key: Some(key.into()),
        ..answer(token, "", None)
    }
}

/// Account 1's `changes` to occurrence `event` of `series` (when given), for `scope`, from
/// the version `e1`, queued with `token` and due now.
pub(super) fn update(
    token: &str,
    (event, series): (&str, Option<&str>),
    scope: ChangeScope,
    changes: EventChanges,
) -> NewCalendarWrite {
    let base_etag = (scope == ChangeScope::One).then(|| "e1".to_string());
    NewCalendarWrite {
        change: CalendarChange::Update {
            base_etag,
            changes,
            zone: ZONE.into(),
        },
        scope,
        ..answer(token, event, series)
    }
}

/// Account 1's deletion of occurrence `event` of `series` (when given), for `scope`, queued
/// with `token` and due now.
pub(super) fn delete(
    token: &str,
    (event, series): (&str, Option<&str>),
    scope: ChangeScope,
) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Delete,
        scope,
        ..answer(token, event, series)
    }
}

/// A title change from what the event showed to `after`.
pub(super) fn retitled(before: &str, after: &str) -> EventChanges {
    EventChanges {
        title: Some(TextChange {
            before: Untrusted::new(before.into()),
            after: after.into(),
        }),
        ..EventChanges::default()
    }
}

fn listed(store: &Store) -> Vec<CalendarOutboxRow> {
    store.calendar_writes(&[1]).unwrap()
}

#[test]
fn a_queued_new_event_reads_back_with_its_saved_file() {
    let (mut store, _) = store_with_two_calendars();
    let new = create("t1", &key(1), draft(half_hour(NOW)));
    let row = enqueue(&mut store, new.clone());

    let read = listed(&store);

    assert_eq!(read.len(), 1);
    let read = &read[0];
    assert_eq!((read.id, read.kind), (row, CalendarOutboxKind::Create));
    assert_eq!((read.event_id, &read.event_remote), (None, &Some(key(1))));
    assert_eq!(read.change, Some(new.change));
}

#[test]
fn debug_of_a_queued_change_and_of_its_row_shows_no_title_file_place_or_address() {
    let (mut store, _) = store_with_two_calendars();
    let new = create("t1", &key(1), draft(half_hour(NOW)));
    enqueue(&mut store, new.clone());

    let shown = format!("{new:?} {:?}", listed(&store));

    let leaked: Vec<&str> = ([TITLE, TEXT, PLACE, DESCRIPTION, GUEST].into_iter())
        .filter(|text| shown.contains(text))
        .collect();
    assert_eq!(leaked, Vec::<&str>::new(), "{shown}");
    assert!(shown.contains("kind: Create"), "{shown}");
}

#[test]
fn the_queue_lists_a_new_event_a_change_and_a_deletion_with_no_answer() {
    let (mut store, _) = store_with_two_calendars();
    enqueue(&mut store, create("t1", &key(1), draft(half_hour(NOW))));
    let one = ("e1", Some("weekly"));
    enqueue(
        &mut store,
        update("t2", one, ChangeScope::One, retitled("Planning", TITLE)),
    );
    enqueue(&mut store, delete("t3", ("e2", None), ChangeScope::One));

    let queued: Vec<(WriteKind, Option<_>)> = (listed(&store).into_iter())
        .map(|row| QueuedWrite::from_row(row, "work"))
        .map(|write| (write.kind, write.answer))
        .collect();

    let kinds = [WriteKind::Create, WriteKind::Update, WriteKind::Delete];
    assert_eq!(queued, kinds.map(|kind| (kind, None)));
}

#[test]
fn a_read_marks_an_event_with_its_rows_token_and_debug_of_the_mark_hides_it() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let token = "token-of-the-change";
    let change = update(
        token,
        ("e1", Some("weekly")),
        ChangeScope::One,
        retitled("Planning", TITLE),
    );
    let row = enqueue(&mut store, change);

    let shown = store
        .events_shown(
            at(NOW - 3600),
            at(NOW + 3600),
            date(2026, 1, 1),
            date(2027, 1, 1),
            &[primary],
        )
        .unwrap();

    let mark = shown[0].write.clone().expect("the change marks its event");
    let expected = WriteMark {
        row: RowToken {
            row,
            client_token: token.into(),
        },
        kind: WriteKind::Update,
        state: WriteState::Queued,
    };
    assert_eq!(mark, expected);
    let debug = format!("{mark:?}");
    assert!(!debug.contains(token), "{debug}");
    assert_eq!(
        debug,
        format!("WriteMark {{ row: {row}, kind: Update, state: Queued, .. }}")
    );
}
