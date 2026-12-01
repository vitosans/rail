//! The calendar outbox's table (migration 14): its CHECKs, and the step up from version 13.

use rusqlite::{Connection, ErrorCode, params};

use super::calendar_tests::NOW;
use super::{Store, migrations};

fn has_outbox_table(conn: &Connection) -> bool {
    let found: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'calendar_outbox'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    found == 1
}

#[test]
fn a_fresh_store_has_the_calendar_outbox() {
    let store = Store::open_in_memory().unwrap();
    assert!(has_outbox_table(store.conn()));
}

/// Migration 14 adds the calendar outbox to a version-13 store and leaves its calendar alone.
#[test]
fn migration_fourteen_adds_the_outbox_to_a_version_thirteen_store_and_keeps_its_calendar() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rail.db");
    {
        let store = Store::open_at_version(&path, 13).unwrap();
        assert!(!has_outbox_table(store.conn()), "not before version 14");
        store
            .conn()
            .execute_batch(
                "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', 'w@example.com');
                 INSERT INTO calendars (account_id, remote_id, name) VALUES (1, 'primary', 'Work');
                 INSERT INTO events (calendar_id, remote_id, summary, all_day, starts_at, ends_at,
                   status, my_response)
                   VALUES (1, 'e1', 'Standup', 0, 100, 200, 'confirmed', 'accepted');",
            )
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), migrations::LATEST_VERSION);
    assert!(has_outbox_table(store.conn()));
    let summary: String = store
        .conn()
        .query_row(
            "SELECT summary FROM events WHERE remote_id = 'e1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(summary, "Standup");
}

/// The columns of a `calendar_outbox` row that its CHECKs look at.
#[derive(Clone, Copy)]
struct RawWrite<'a> {
    kind: &'a str,
    scope: &'a str,
    event_id: Option<i64>,
    event_remote: Option<&'a str>,
    series_remote: Option<&'a str>,
    state: &'a str,
}

const RESPOND: RawWrite = RawWrite {
    kind: "respond",
    scope: "one",
    event_id: Some(7),
    event_remote: Some("e1"),
    series_remote: None,
    state: "pending",
};

const CREATE: RawWrite = RawWrite {
    kind: "create",
    event_id: None,
    event_remote: None,
    ..RESPOND
};

/// A store with account 1, written by hand.
fn store_with_an_account() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', 'w@example.com')",
            [],
        )
        .unwrap();
    store
}

/// Insert `row` for account 1 by hand, with `token` as its client token.
fn insert_raw(store: &Store, token: &str, row: RawWrite) -> rusqlite::Result<usize> {
    store.conn().execute(
        "INSERT INTO calendar_outbox (account_id, kind, scope, calendar_remote, event_id,
           event_remote, series_remote, label, payload, state, not_before, expires_at,
           client_token, created_at)
         VALUES (1, ?1, ?2, 'primary', ?3, ?4, ?5, 'Standup', '{}', ?6, ?7, ?7, ?8, ?7)",
        params![
            row.kind,
            row.scope,
            row.event_id,
            row.event_remote,
            row.series_remote,
            row.state,
            NOW,
            token
        ],
    )
}

/// True when SQLite refused the write for a constraint; anything else, an accepted row
/// included, is false.
fn refused<T>(result: rusqlite::Result<T>) -> bool {
    matches!(result, Err(e) if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation))
}

#[test]
fn a_create_names_no_stored_event_and_every_other_kind_names_one() {
    let store = store_with_an_account();
    insert_raw(&store, "a", RESPOND).expect("an answer to a stored event");
    insert_raw(&store, "b", CREATE).expect("a create");
    let create_with_an_event = RawWrite {
        event_id: Some(7),
        ..CREATE
    };
    assert!(refused(insert_raw(&store, "c", create_with_an_event)));
    let respond_without_an_event = RawWrite {
        event_id: None,
        ..RESPOND
    };
    assert!(refused(insert_raw(&store, "d", respond_without_an_event)));
}

#[test]
fn a_change_to_a_stored_event_names_its_occurrence() {
    let store = store_with_an_account();
    let no_remote = RawWrite {
        event_remote: None,
        ..RESPOND
    };
    assert!(refused(insert_raw(&store, "a", no_remote)));
}

#[test]
fn a_change_to_a_series_names_the_series() {
    let store = store_with_an_account();
    let series = RawWrite {
        scope: "series",
        series_remote: Some("weekly"),
        ..RESPOND
    };
    insert_raw(&store, "a", series).expect("a series row");
    let no_series = RawWrite {
        series_remote: None,
        ..series
    };
    assert!(refused(insert_raw(&store, "b", no_series)));
    let unknown_scope = RawWrite {
        scope: "all",
        ..series
    };
    assert!(refused(insert_raw(&store, "c", unknown_scope)));
}

#[test]
fn an_unknown_kind_or_state_is_refused() {
    let store = store_with_an_account();
    for state in ["pending", "inflight", "sent", "failed"] {
        let row = RawWrite { state, ..RESPOND };
        insert_raw(&store, state, row).expect(state);
    }
    let unknown_kind = RawWrite {
        kind: "move",
        ..RESPOND
    };
    assert!(refused(insert_raw(&store, "x", unknown_kind)));
    let unknown_state = RawWrite {
        state: "done",
        ..RESPOND
    };
    assert!(refused(insert_raw(&store, "y", unknown_state)));
}

#[test]
fn a_client_token_names_one_row() {
    let store = store_with_an_account();
    insert_raw(&store, "a", RESPOND).expect("the first row");
    assert!(refused(insert_raw(&store, "a", RESPOND)));
}
