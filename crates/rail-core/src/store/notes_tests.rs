//! Notes in the store: the tables and triggers, a note's copies of its event through every way
//! a pass deletes the event, and the reads of a span. The write rule is in `notes_write_tests`.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use rusqlite::{Connection, ErrorCode, params};

use super::calendar::CalendarWrite;
use super::calendar_events_tests::{all_day, at, store_with_two_calendars, timed, write_events};
use super::calendar_tests::{NOW, calendar, write_calendars};
use super::notes::{
    DayNoteRow, EventNoteRow, NoteKey, NoteStart, NoteWrite, NoteWritten, NotesRows, StoredNote,
};
use super::{Store, migrations};
use crate::calendar::model::{RemoteCalendar, RemoteEvent};
use crate::ops::notes::digest;
use crate::ops::{CalendarNotesRequest, EventSpan, NoteBase};

const NOTES_VERSION: i64 = 16;
const HALF_HOUR: i64 = 1800;
const HOUR: i64 = 3600;
/// When a note was first written, before the passes at `NOW`.
pub(super) const SAVED_AT: i64 = NOW - HOUR;
const STANDUP: &str = "standup";
/// `timed`'s summary of the stand-up.
pub(super) const TITLE: &str = "Event standup";
pub(super) const TEXT: &str = "Bring the sheet.";
/// The text no `Debug` may show.
const SECRET: &str = "PRIVATE-NOTE-TEXT";
pub(super) const DAY: &str = "2026-12-02";
const NOTE_TABLES: [&str; 2] = ["day_notes", "event_notes"];
const NOTE_TRIGGERS: [&str; 2] = ["event_notes_follow_insert", "event_notes_follow_update"];
const NOTE_INDEXES: [&str; 2] = ["event_notes_dated", "event_notes_timed"];

/// The stand-up: 30 minutes from `NOW`.
fn standup() -> RemoteEvent {
    timed(STANDUP, NOW, NOW + HALF_HOUR)
}

/// The day `NOW` falls on, in UTC.
pub(super) fn today() -> Date {
    at(NOW).to_zoned_datetime(TimeZone::UTC).date()
}

/// `today()` as a span of one day.
fn the_day() -> EventSpan {
    let request = CalendarNotesRequest {
        from: today().to_string(),
        to: today().tomorrow().unwrap().to_string(),
        time_zone: "UTC".into(),
    };
    request.checked().unwrap()
}

pub(super) fn write_at(
    store: &mut Store,
    target: NoteKey,
    text: &str,
    base: NoteBase,
    now: i64,
) -> NoteWritten {
    let write = NoteWrite {
        target,
        text: text.into(),
        base,
    };
    store.note_write(&write, now).unwrap()
}

pub(super) fn write(store: &mut Store, target: NoteKey, text: &str, base: NoteBase) -> NoteWritten {
    write_at(store, target, text, base, NOW)
}

pub(super) fn saved(text: &str) -> NoteWritten {
    NoteWritten::Saved {
        digest: digest(text),
    }
}

pub(super) fn base(text: &str) -> NoteBase {
    NoteBase::Digest {
        digest: digest(text),
    }
}

pub(super) fn stored(
    note_id: Option<i64>,
    body: &str,
    updated_at: i64,
    summary: Option<&str>,
) -> StoredNote {
    StoredNote {
        note_id,
        body: body.into(),
        updated_at,
        summary: summary.map(Into::into),
    }
}

pub(super) fn event_id(store: &Store, calendar_id: i64, remote: &str) -> i64 {
    let sql = "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2";
    let found = store
        .conn()
        .query_row(sql, params![calendar_id, remote], |r| r.get(0));
    found.unwrap()
}

pub(super) fn note_id_of(store: &Store, event_id: i64) -> i64 {
    let note = store.note_of_event(event_id).unwrap();
    note.and_then(|note| note.note_id).unwrap()
}

/// Account 1's calendars with the stand-up in `primary`: the store, `primary`, the stand-up.
pub(super) fn store_with_standup() -> (Store, i64, i64) {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![standup()]);
    let id = event_id(&store, primary, STANDUP);
    (store, primary, id)
}

/// `today()`'s event notes over account 1's calendars: (note id, event id, summary, start).
fn listed(store: &Store) -> Vec<(i64, Option<i64>, String, NoteStart)> {
    let readable: Vec<i64> = store.calendars(1).unwrap().iter().map(|c| c.id).collect();
    let rows = store.notes_in(&the_day(), &readable).unwrap();
    let line = |n: EventNoteRow| (n.note_id, n.event_id, n.summary, n.start);
    rows.events.into_iter().map(line).collect()
}

fn names_of(conn: &Connection, kind: &str) -> Vec<String> {
    let sql = "SELECT name FROM sqlite_master WHERE type = ?1 ORDER BY name";
    let mut stmt = conn.prepare(sql).unwrap();
    let names = stmt.query_map([kind], |r| r.get(0)).unwrap();
    names.map(Result::unwrap).collect()
}

fn has_notes_schema(conn: &Connection) -> bool {
    let has = |kind, wanted: [&str; 2]| {
        let names = names_of(conn, kind);
        wanted.iter().all(|name| names.iter().any(|n| n == name))
    };
    has("table", NOTE_TABLES) && has("trigger", NOTE_TRIGGERS) && has("index", NOTE_INDEXES)
}

pub(super) fn refused(result: &rusqlite::Result<usize>) -> bool {
    matches!(result, Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::ConstraintViolation)
}

#[test]
fn a_fresh_store_has_both_note_tables_both_triggers_and_both_indexes() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(migrations::LATEST_VERSION, NOTES_VERSION);
    assert_eq!(store.schema_version().unwrap(), NOTES_VERSION);
    assert!(
        has_notes_schema(store.conn()),
        "{:?}",
        names_of(store.conn(), "trigger")
    );
}

#[test]
fn a_version_15_store_upgrades_and_keeps_its_events_and_outbox_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rail.db");
    {
        let store = Store::open_at_version(&path, NOTES_VERSION - 1).unwrap();
        assert!(!has_notes_schema(store.conn()), "not before version 16");
        store
            .conn()
            .execute_batch(
                "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', 'w@example.com');
                 INSERT INTO calendars (account_id, remote_id, name) VALUES (1, 'primary', 'Work');
                 INSERT INTO events (calendar_id, remote_id, all_day, starts_at, ends_at, status,
                   my_response) VALUES (1, 'standup', 0, 10, 20, 'confirmed', 'accepted');
                 INSERT INTO calendar_outbox (account_id, kind, calendar_remote, label, payload,
                   not_before, expires_at, client_token, created_at)
                   VALUES (1, 'create', 'primary', 'Lunch', '{}', 0, 9, 'token-1', 0);",
            )
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), NOTES_VERSION);
    assert!(has_notes_schema(store.conn()));
    let kept: (String, String) = store
        .conn()
        .query_row(
            "SELECT (SELECT group_concat(remote_id) FROM events),
                    (SELECT group_concat(label) FROM calendar_outbox)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(kept, ("standup".into(), "Lunch".into()));
}

#[test]
fn a_day_note_is_saved_replaced_and_removed_and_never_empty() {
    let mut store = Store::open_in_memory().unwrap();
    let day = || NoteKey::Day(DAY.into());
    let first = write_at(&mut store, day(), "first", NoteBase::Empty, SAVED_AT);
    assert_eq!(first, saved("first"));
    assert_eq!(
        store.day_note(DAY).unwrap(),
        Some(stored(None, "first", SAVED_AT, None))
    );
    assert_eq!(
        write(&mut store, day(), "second", base("first")),
        saved("second")
    );
    assert_eq!(
        store.day_note(DAY).unwrap(),
        Some(stored(None, "second", NOW, None))
    );
    assert_eq!(
        store.day_note("2026-12-03").unwrap(),
        None,
        "a day of its own"
    );
    assert_eq!(
        write(&mut store, day(), "", base("second")),
        NoteWritten::Removed
    );
    assert_eq!(store.day_note(DAY).unwrap(), None);
    let conn = store.conn();
    let day_sql = "INSERT INTO day_notes (day, body, updated_at) VALUES (?1, '', 1)";
    assert!(refused(&conn.execute(day_sql, [DAY])), "an empty day note");
    let event_sql = "INSERT INTO event_notes (account_id, calendar_remote, event_remote, summary,
        all_day, starts_at, body, updated_at) VALUES (1, 'primary', 'x', 'X', 0, 5, '', 1)";
    let (store, _, _) = store_with_standup();
    assert!(
        refused(&store.conn().execute(event_sql, [])),
        "an empty event note"
    );
}

/// How a pass deletes the stand-up's row: the window moves past it, its calendar leaves the
/// list, or the account's calendar is turned off.
#[derive(Debug, Clone, Copy)]
enum Gone {
    Slid,
    Unlisted,
    Forgotten,
}

fn work_calendars() -> Vec<RemoteCalendar> {
    vec![calendar("primary", "Work"), calendar("team", "Team")]
}

fn delete_standup(store: &mut Store, primary: i64, gone: Gone) {
    match gone {
        Gone::Slid => {
            write_events(store, primary, Vec::new());
        }
        Gone::Unlisted => {
            write_calendars(store, 1, vec![calendar("team", "Team")]);
        }
        Gone::Forgotten => {
            let forget = CalendarWrite::Forget { account_id: 1 };
            store.calendar_write(&forget, NOW).unwrap();
        }
    }
}

/// A pass that returns the stand-up again, renamed and an hour later; the calendar it is in now.
fn bring_back(store: &mut Store, primary: i64, gone: Gone) -> i64 {
    let calendar = match gone {
        Gone::Slid => primary,
        Gone::Unlisted | Gone::Forgotten => write_calendars(store, 1, work_calendars())[0],
    };
    let changed = RemoteEvent {
        summary: "Back".into(),
        ..timed(STANDUP, NOW + HOUR, NOW + HOUR + HALF_HOUR)
    };
    write_events(store, calendar, vec![changed]);
    calendar
}

#[test]
fn an_event_note_outlives_each_way_its_event_is_deleted_and_finds_it_again() {
    for gone in [Gone::Slid, Gone::Unlisted, Gone::Forgotten] {
        let (mut store, primary, first) = store_with_standup();
        write(&mut store, NoteKey::Event(first), TEXT, NoteBase::Empty);
        let note_id = note_id_of(&store, first);
        let start = NoteStart::Timed(at(NOW));
        delete_standup(&mut store, primary, gone);
        let kept = (note_id, None, TITLE.to_string(), start);
        assert_eq!(listed(&store), [kept], "{gone:?}");
        let calendar = bring_back(&mut store, primary, gone);
        let again = event_id(&store, calendar, STANDUP);
        assert_ne!(again, first, "{gone:?}: a new row id");
        let back = NoteStart::Timed(at(NOW + HOUR));
        let attached = (note_id, Some(again), "Back".to_string(), back);
        assert_eq!(
            listed(&store),
            [attached],
            "{gone:?}: the copies follow it back"
        );
        assert_eq!(note_id_of(&store, again), note_id, "{gone:?}");
    }
}

#[test]
fn renaming_or_moving_the_event_updates_the_copies_and_not_the_note() {
    let (mut store, primary, id) = store_with_standup();
    write_at(
        &mut store,
        NoteKey::Event(id),
        TEXT,
        NoteBase::Empty,
        SAVED_AT,
    );
    let note_id = note_id_of(&store, id);
    let renamed = RemoteEvent {
        summary: "Retro".into(),
        ..timed(STANDUP, NOW + HOUR, NOW + 2 * HOUR)
    };
    write_events(&mut store, primary, vec![renamed]);
    let moved = NoteStart::Timed(at(NOW + HOUR));
    assert_eq!(listed(&store), [(note_id, Some(id), "Retro".into(), moved)]);
    let all_day_event = all_day(STANDUP, today(), today().tomorrow().unwrap());
    write_events(&mut store, primary, vec![all_day_event]);
    let all_day_start = NoteStart::AllDay(today());
    assert_eq!(
        listed(&store),
        [(note_id, Some(id), TITLE.into(), all_day_start)]
    );
    write_events(&mut store, primary, Vec::new());
    assert_eq!(
        listed(&store),
        [(note_id, None, TITLE.into(), all_day_start)]
    );
    let note = stored(Some(note_id), TEXT, SAVED_AT, Some(TITLE));
    assert_eq!(store.event_note(note_id).unwrap(), Some(note));
}

/// Event A, with a note, and event B, without, are alone in two calendars of one account, with
/// no guests and one window: every write a pass makes besides the copy is the same for both.
#[test]
fn an_unchanged_pass_copies_nothing_and_a_rename_copies_once() {
    let (mut store, [a_calendar, b_calendar]) = store_with_two_calendars();
    let a = || timed("a", NOW, NOW + HALF_HOUR);
    let b = || timed("b", NOW, NOW + HALF_HOUR);
    write_events(&mut store, a_calendar, vec![a()]);
    write_events(&mut store, b_calendar, vec![b()]);
    let a_id = event_id(&store, a_calendar, "a");
    write(&mut store, NoteKey::Event(a_id), TEXT, NoteBase::Empty);
    let changes = |store: &mut Store, calendar: i64, event: RemoteEvent| {
        let before = store.conn().total_changes();
        write_events(store, calendar, vec![event]);
        store.conn().total_changes() - before
    };
    let unchanged = (
        changes(&mut store, a_calendar, a()),
        changes(&mut store, b_calendar, b()),
    );
    assert_eq!(unchanged.0, unchanged.1, "the guarded body did not run");
    let renamed = |event: RemoteEvent| RemoteEvent {
        summary: "Renamed".into(),
        ..event
    };
    let a_renamed = changes(&mut store, a_calendar, renamed(a()));
    let b_renamed = changes(&mut store, b_calendar, renamed(b()));
    assert_eq!(a_renamed, b_renamed + 1, "one event_notes row");
    let copied = store.event_note(note_id_of(&store, a_id)).unwrap();
    assert_eq!(copied.and_then(|note| note.summary), Some("Renamed".into()));
}

#[test]
fn deleting_the_account_row_deletes_its_event_notes_and_keeps_day_notes() {
    let (mut store, _, id) = store_with_standup();
    write(&mut store, NoteKey::Event(id), TEXT, NoteBase::Empty);
    write(&mut store, NoteKey::Day(DAY.into()), TEXT, NoteBase::Empty);
    let note_id = note_id_of(&store, id);
    store
        .conn()
        .execute("DELETE FROM accounts WHERE id = 1", [])
        .unwrap();
    assert_eq!(store.event_note(note_id).unwrap(), None);
    assert_eq!(
        store.day_note(DAY).unwrap(),
        Some(stored(None, TEXT, NOW, None))
    );
}

#[test]
fn a_span_lists_its_day_notes_and_the_notes_of_readable_events_that_meet_it() {
    let (mut store, primary, _) = store_with_standup();
    let yesterday = today().yesterday().unwrap();
    let after = today().tomorrow().unwrap().tomorrow().unwrap();
    write_events(&mut store, primary, vec![all_day("long", yesterday, after)]);
    let long = event_id(&store, primary, "long");
    write(&mut store, NoteKey::Event(long), TEXT, NoteBase::Empty);
    for day in [yesterday, today(), today().tomorrow().unwrap()] {
        write(
            &mut store,
            NoteKey::Day(day.to_string()),
            &format!("on {day}"),
            NoteBase::Empty,
        );
    }
    let rows = store.notes_in(&the_day(), &[primary]).unwrap();
    let days: Vec<(String, String)> = rows.days.into_iter().map(|d| (d.day, d.body)).collect();
    assert_eq!(days, [(today().to_string(), format!("on {}", today()))]);
    let events: Vec<_> = rows
        .events
        .iter()
        .map(|n| (n.event_id, &n.account, &n.body))
        .collect();
    assert_eq!(
        events,
        [(Some(long), &"work".to_string(), &TEXT.to_string())],
        "started before"
    );
    let unreadable = store.notes_in(&the_day(), &[]).unwrap();
    assert!(
        unreadable.events.is_empty(),
        "kept, and its copy starts before the span"
    );
}

#[test]
fn no_debug_shows_a_notes_text_a_title_or_an_account() {
    let note = stored(Some(5), SECRET, 7, Some(SECRET));
    let write = NoteWrite {
        target: NoteKey::Note(5),
        text: SECRET.into(),
        base: NoteBase::Any,
    };
    let event = EventNoteRow {
        note_id: 5,
        event_id: None,
        account: SECRET.into(),
        summary: SECRET.into(),
        start: NoteStart::Timed(at(NOW)),
        body: SECRET.into(),
    };
    let day = DayNoteRow {
        day: DAY.into(),
        body: SECRET.into(),
    };
    let rows = NotesRows {
        days: vec![day],
        events: vec![event],
    };
    let printed = [
        format!("{note:?}"),
        format!("{write:?}"),
        format!("{:?}", NoteWritten::Stale(Some(note.clone()))),
        format!("{rows:?}"),
    ];
    let length = SECRET.len().to_string();
    for shown in &printed {
        assert!(!shown.contains(SECRET), "{shown}");
        assert!(shown.contains(&length), "a length shows instead: {shown}");
    }
}
