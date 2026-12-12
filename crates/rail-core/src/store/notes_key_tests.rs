//! The three parts of a note's key: an event's remote id names it only within its account and
//! its calendar, so one remote id in three calendars holds three notes that never mix, and a
//! new event in a noted event's calendar leaves that note alone. A key that holds no note takes
//! one from a write whose base is `Any`.

use rusqlite::params;

use super::Store;
use super::calendar_events_tests::{store_with_two_calendars, timed, write_events};
use super::calendar_tests::{NOW, calendar, write_calendars};
use super::notes::{NoteKey, NoteWritten};
use super::notes_tests::{DAY, TEXT, base, event_id, note_id_of, saved, stored, write};
use crate::calendar::model::RemoteEvent;
use crate::ops::NoteBase;

const HOUR: i64 = 3600;
const HALF_HOUR: i64 = 1800;
/// The remote id every calendar's event shares.
const SHARED: &str = "shared";
/// `timed`'s summary of the shared event.
const SHARED_TITLE: &str = "Event shared";
/// Each copy's note: account 1's `primary`, account 1's `team`, account 2's `primary`.
const TEXTS: [&str; 3] = ["work primary", "work team", "home primary"];

fn shared(start: i64) -> RemoteEvent {
    timed(SHARED, start, start + HALF_HOUR)
}

/// The shared event in account 1's `primary` and `team` and in account 2's `primary`, each
/// with its own note from `TEXTS`: the store and the three calendars.
fn store_with_three_copies() -> (Store, [i64; 3]) {
    let (mut store, [primary, team]) = store_with_two_calendars();
    let home = write_calendars(&mut store, 2, vec![calendar("primary", "Home")])[0];
    let calendars = [primary, team, home];
    for (calendar, text) in calendars.into_iter().zip(TEXTS) {
        write_events(&mut store, calendar, vec![shared(NOW)]);
        let id = event_id(&store, calendar, SHARED);
        write(&mut store, NoteKey::Event(id), text, NoteBase::Empty);
    }
    (store, calendars)
}

/// Each calendar's shared event, by its row id now.
fn events(store: &Store, calendars: [i64; 3]) -> [i64; 3] {
    calendars.map(|calendar| event_id(store, calendar, SHARED))
}

/// A note's copies of its event: (summary, start in Unix seconds).
fn copy(store: &Store, note_id: i64) -> (String, i64) {
    let sql = "SELECT summary, starts_at FROM event_notes WHERE id = ?1";
    let read = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
    store.conn().query_row(sql, params![note_id], read).unwrap()
}

#[test]
fn one_remote_id_in_three_calendars_keeps_three_notes_apart() {
    let (mut store, calendars) = store_with_three_copies();
    let events = events(&store, calendars);
    let notes = events.map(|id| store.note_of_event(id).unwrap().unwrap());
    assert_eq!(notes.each_ref().map(|note| note.body.as_str()), TEXTS);
    let mut ids: Vec<i64> = notes.iter().filter_map(|note| note.note_id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3, "each copy's own note: {ids:?}");
    let removed = write(&mut store, NoteKey::Event(events[1]), "", base(TEXTS[1]));
    assert_eq!(removed, NoteWritten::Removed);
    let left = events.map(|id| store.note_of_event(id).unwrap().map(|note| note.body));
    assert_eq!(
        left,
        [Some(TEXTS[0].into()), None, Some(TEXTS[2].into())],
        "the other two stay"
    );
}

#[test]
fn a_pass_over_one_calendar_changes_only_its_own_notes_copy() {
    let (mut store, calendars) = store_with_three_copies();
    let notes = events(&store, calendars).map(|id| note_id_of(&store, id));
    let copies = |store: &Store| notes.map(|note| copy(store, note));
    let first = (SHARED_TITLE.to_string(), NOW);
    let moved = RemoteEvent {
        summary: "Moved".into(),
        ..shared(NOW + HOUR)
    };
    write_events(&mut store, calendars[0], vec![moved]);
    let moved = ("Moved".to_string(), NOW + HOUR);
    assert_eq!(
        copies(&store),
        [moved.clone(), first.clone(), first.clone()],
        "a rename and a move"
    );
    write_events(&mut store, calendars[1], Vec::new());
    let back = RemoteEvent {
        summary: "Back".into(),
        ..shared(NOW + 2 * HOUR)
    };
    write_events(&mut store, calendars[1], vec![back]);
    let back = ("Back".to_string(), NOW + 2 * HOUR);
    assert_eq!(
        copies(&store),
        [moved, back, first],
        "left out, then back changed"
    );
}

/// Both accounts have a calendar `primary` holding the shared event, so only the account tells
/// their notes apart: when the event comes back to account 1's, account 2's copy stays.
#[test]
fn an_event_back_in_one_accounts_primary_leaves_the_other_accounts_copy() {
    let (mut store, calendars) = store_with_three_copies();
    let [work, _, home] = events(&store, calendars).map(|id| note_id_of(&store, id));
    write_events(&mut store, calendars[0], Vec::new());
    let back = RemoteEvent {
        summary: "Back".into(),
        ..shared(NOW + HOUR)
    };
    write_events(&mut store, calendars[0], vec![back]);
    assert_eq!(copy(&store, work), ("Back".to_string(), NOW + HOUR));
    assert_eq!(
        copy(&store, home),
        (SHARED_TITLE.to_string(), NOW),
        "account 2's copy"
    );
}

/// Removing account 1's note on the shared event of its `primary` leaves account 2's note on
/// the shared event of its own `primary`.
#[test]
fn removing_one_accounts_primary_note_leaves_the_other_accounts() {
    let (mut store, calendars) = store_with_three_copies();
    let events = events(&store, calendars);
    let removed = write(&mut store, NoteKey::Event(events[0]), "", base(TEXTS[0]));
    assert_eq!(removed, NoteWritten::Removed);
    let left = events.map(|id| store.note_of_event(id).unwrap().map(|note| note.body));
    assert_eq!(
        left,
        [None, Some(TEXTS[1].into()), Some(TEXTS[2].into())],
        "account 2's note stays"
    );
}

#[test]
fn a_new_event_in_a_noted_events_calendar_leaves_the_note_alone() {
    let (mut store, calendars) = store_with_three_copies();
    let note = note_id_of(&store, events(&store, calendars)[0]);
    let added = timed("added", NOW + 2 * HOUR, NOW + 3 * HOUR);
    write_events(&mut store, calendars[0], vec![shared(NOW), added]);
    assert_eq!(copy(&store, note), (SHARED_TITLE.to_string(), NOW));
    let added = event_id(&store, calendars[0], "added");
    assert_eq!(
        store.note_of_event(added).unwrap(),
        None,
        "the new event has none"
    );
}

#[test]
fn a_base_of_any_makes_a_note_where_there_is_none() {
    let mut store = Store::open_in_memory().unwrap();
    let written = write(&mut store, NoteKey::Day(DAY.into()), TEXT, NoteBase::Any);
    assert_eq!(written, saved(TEXT));
    assert_eq!(
        store.day_note(DAY).unwrap(),
        Some(stored(None, TEXT, NOW, None))
    );
}
