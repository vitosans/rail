//! A span's list through a real daemon. Its notes fill the reply's byte budget days first:
//! every day note of the longest span is kept, and the event notes take what is left, up to
//! the last line that fits. Timed notes of one day list by their start, and the note of an
//! account only the store holds is listed as kept, with its account's name cut to one line.

use jiff::civil::Date;
use jiff::{Timestamp, ToSpan};
use rusqlite::params;

use super::calendar_notes_tests::{MONDAY, list, monday, seed_event_note, seed_note};
use super::calendar_outbox_tests::{daemon, standup};
use super::calendar_read_tests::local;
use super::reply_budget::REPLY_BUDGET_BYTES;
use crate::calendar::model::{CalendarWindow, RemoteEvent};
use crate::ops::{EventNoteLine, MAX_EVENT_DAYS, MAX_LINE_CHARS, NOTE_LINE_CHARS, NoteWhen};
use crate::provider::mock::calendar::{own_calendar, timed_event};
use crate::store::Store;
use crate::store::calendar::{CalendarOutcome, CalendarWrite};
use crate::store::notes::NoteKey;

/// How many event notes the span holds: more than the budget left after its day notes.
const EVENT_NOTES: usize = 1_000;
const HOUR: i64 = 3_600;
const TEXT: &str = "Bring the sheet.";

/// The stand-up, then `EVENT_NOTES` events on the Monday, a second apart, each titled with
/// its number and a line's worth more, so that every event note's line is long.
fn long_events() -> Vec<RemoteEvent> {
    let nine = local(monday(), 9, 0);
    let long = |n: usize| {
        let start = nine + i64::try_from(n).unwrap();
        let mut event = timed_event(&format!("e{n}"), start, start + 60);
        event.summary = format!("{n:04}{}", "x".repeat(MAX_LINE_CHARS));
        event
    };
    let mut held = vec![standup(Vec::new())];
    held.extend((0..EVENT_NOTES).map(long));
    held
}

/// The event line that comes after `last` in the reply: the next note and event, a second
/// later, with a title as long.
fn line_after(last: &EventNoteLine) -> EventNoteLine {
    let NoteWhen::Timed { starts_at } = last.when else {
        panic!("the events are timed: {:?}", last.when);
    };
    EventNoteLine {
        note_id: last.note_id + 1,
        event_id: last.event_id.map(|id| id + 1),
        when: NoteWhen::Timed {
            starts_at: starts_at + 1,
        },
        ..last.clone()
    }
}

/// A day note on each day of the longest span (about 68 KB, more than the reply's headroom)
/// and long event notes past the budget: the days come first, and the events fill the rest.
#[tokio::test]
async fn day_notes_fill_the_budget_first_and_event_notes_take_what_is_left() {
    let days: Vec<Date> = (0..MAX_EVENT_DAYS).map(|n| monday() + n.days()).collect();
    let day_text = "d".repeat(NOTE_LINE_CHARS);
    let event_text = "e".repeat(NOTE_LINE_CHARS);
    let (running, ()) = daemon(long_events(), |store, _| {
        for day in &days {
            seed_note(store, NoteKey::Day(day.to_string()), &day_text);
        }
        for n in 0..EVENT_NOTES {
            seed_event_note(store, &format!("e{n}"), &event_text);
        }
    })
    .await;
    let (from, to) = (
        monday().to_string(),
        (monday() + MAX_EVENT_DAYS.days()).to_string(),
    );
    let reply = list(&running.client, (&from, &to)).await.unwrap();
    assert_eq!(reply.days.len(), days.len(), "every day note is kept");
    assert!(reply.truncated);
    let encoded = |value: &[EventNoteLine]| serde_json::to_vec(value).unwrap().len();
    let days_len = serde_json::to_vec(&reply.days).unwrap().len();
    let events_len = encoded(&reply.events);
    assert!(
        days_len + events_len <= REPLY_BUDGET_BYTES,
        "{days_len} + {events_len} within {REPLY_BUDGET_BYTES}"
    );
    let next = line_after(reply.events.last().unwrap());
    let next_len = serde_json::to_vec(&next).unwrap().len();
    assert!(
        days_len + events_len + next_len > REPLY_BUDGET_BYTES,
        "one more line, {next_len} bytes, would not fit"
    );
}

/// Before the daemon starts: an account named `name` that only the store holds, whose calendar
/// "primary" has the event `remote` at nine on the Monday, with a note. The note's id.
fn store_only_note(store: &mut Store, name: &str, remote: &str) -> i64 {
    let nine = local(monday(), 9, 0);
    let sql = "INSERT INTO accounts (name, kind, address) VALUES (?1, 'm365', 'home@example.com')";
    store.conn().execute(sql, [name]).unwrap();
    let account_id = store.conn().last_insert_rowid();
    let calendars = vec![own_calendar("primary")];
    let list = CalendarWrite::Calendars {
        account_id,
        calendars,
    };
    let CalendarOutcome::Calendars(ids) = store.calendar_write(&list, nine).unwrap() else {
        panic!("a calendars write answers its ids");
    };
    let at = |second: i64| Timestamp::from_second(second).unwrap();
    let events = CalendarWrite::Events {
        calendar_id: ids[0],
        window: CalendarWindow {
            from: at(nine - HOUR),
            to: at(nine + HOUR),
        },
        events: vec![timed_event(remote, nine, nine + HOUR / 2)],
    };
    store.calendar_write(&events, nine).unwrap();
    let sql = "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2";
    let found = store
        .conn()
        .query_row(sql, params![ids[0], remote], |r| r.get(0));
    let id = found.unwrap();
    seed_note(store, NoteKey::Event(id), TEXT);
    store
        .note_of_event(id)
        .unwrap()
        .and_then(|n| n.note_id)
        .unwrap()
}

/// The store-only account's calendar and event have the same remote ids as the readable
/// account's stand-up, so only the account tells them apart.
#[tokio::test]
async fn a_store_only_accounts_note_on_the_same_remote_ids_is_listed_as_kept() {
    let (running, note_id) = daemon(vec![standup(Vec::new())], |store, _| {
        store_only_note(store, "home", "standup")
    })
    .await;
    let reply = list(&running.client, MONDAY).await.unwrap();
    let lines: Vec<_> = reply
        .events
        .iter()
        .map(|l| (l.note_id, l.event_id))
        .collect();
    assert_eq!(lines, [(note_id, None)]);
}

#[tokio::test]
async fn timed_notes_of_one_day_list_by_their_start_whatever_order_they_were_written() {
    let nine = local(monday(), 9, 0);
    let held = vec![
        standup(Vec::new()),
        timed_event("late", nine + 6 * HOUR, nine + 7 * HOUR),
        timed_event("early", nine + 2 * HOUR, nine + 3 * HOUR),
    ];
    let (running, ()) = daemon(held, |store, _| {
        for remote in ["late", "early"] {
            seed_event_note(store, remote, TEXT);
        }
    })
    .await;
    let reply = list(&running.client, MONDAY).await.unwrap();
    let titles: Vec<&str> = reply
        .events
        .iter()
        .map(|l| l.summary.get().as_str())
        .collect();
    assert_eq!(titles, ["Event early", "Event late"]);
}

#[tokio::test]
async fn a_kept_notes_account_name_is_cut_to_one_line() {
    let name = "a".repeat(MAX_LINE_CHARS + 10);
    let (running, _) = daemon(vec![standup(Vec::new())], |store, _| {
        store_only_note(store, &name, "dentist")
    })
    .await;
    let reply = list(&running.client, MONDAY).await.unwrap();
    let accounts: Vec<&str> = reply.events.iter().map(|l| l.account.as_str()).collect();
    let cut = format!("{}…", "a".repeat(MAX_LINE_CHARS - 1));
    assert_eq!(accounts, [cut.as_str()]);
}
