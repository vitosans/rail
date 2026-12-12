//! The calendar outbox's table (migration 14): its CHECKs, and the step up from version 13.

use rusqlite::{Connection, ErrorCode, params};

use super::calendar_tests::{NOW, column_names};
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

#[test]
fn the_migration_adds_create_key_landed_doubt_at_and_key_reused_null_and_zero_for_existing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rail.db");
    {
        let store = Store::open_at_version(&path, 14).unwrap();
        store.conn().execute_batch(WORK_ACCOUNT).unwrap();
        insert_raw(&store, "a", CREATE).unwrap();
        insert_raw(&store, "b", RESPOND).unwrap();
    }
    let store = Store::open(&path).unwrap();
    let names = column_names(store.conn(), "calendar_outbox");
    let last = &names[names.len().saturating_sub(4)..];
    assert_eq!(last, ["create_key", "landed", "doubt_at", "key_reused"]);
    let unset = "SELECT count(*) FROM calendar_outbox
        WHERE create_key IS NULL AND landed IS NULL AND doubt_at IS NULL AND key_reused = 0";
    let count: i64 = store.conn().query_row(unset, [], |r| r.get(0)).unwrap();
    assert_eq!(count, 2, "both rows read NULL, NULL, NULL and 0");
}

/// Account 1, as a version-14 store gets it by hand.
const WORK_ACCOUNT: &str =
    "INSERT INTO accounts (name, kind, address) VALUES ('work', 'gmail', 'w@example.com')";

type Text<'a> = Option<&'a str>;
/// A row's kind and calendar, then its `create_key`, `landed`, `doubt_at` and `key_reused`.
type Keyed<'a> = (&'a str, &'a str, Text<'a>, Text<'a>, Option<i64>, i64);

/// A create row whose one try ended without an answer.
const IN_DOUBT: Keyed = ("create", "primary", Some("k0"), Some("maybe"), Some(NOW), 0);
/// An update of a stored event, with no create-key column set.
const UPDATE: Keyed = ("update", "primary", None, None, None, 0);

/// Insert `row` for account 1 by hand, with `token` as its client token; a row other than a
/// create names stored event 7.
fn insert_keyed(store: &Store, token: &str, row: Keyed) -> rusqlite::Result<usize> {
    let (kind, cal, key, landed, doubt, reused) = row;
    let event = (kind != "create").then_some(7);
    let remote = event.map(|_| "e1");
    store.conn().execute(
        "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, event_id, event_remote,
           label, payload, not_before, expires_at, client_token, created_at, create_key, landed,
           doubt_at, key_reused)
         VALUES (1, ?1, ?2, ?3, ?4, 'Standup', '{}', ?5, ?5, ?6, ?5, ?7, ?8, ?9, ?10)",
        params![
            kind, cal, event, remote, NOW, token, key, landed, doubt, reused
        ],
    )
}

#[test]
fn the_check_refuses_a_create_key_or_landed_on_a_non_create_row() {
    let store = store_with_an_account();
    insert_keyed(&store, "a", IN_DOUBT).expect("a create in doubt");
    insert_keyed(&store, "b", UPDATE).expect("an update with no create-key column set");
    let refusals: [(&str, Keyed); 4] = [
        ("c", ("update", "primary", Some("k1"), None, None, 0)),
        ("d", ("update", "primary", None, Some("maybe"), None, 0)),
        ("e", ("update", "primary", None, None, Some(NOW), 0)),
        ("f", ("update", "primary", None, None, None, 1)),
    ];
    for (token, row) in refusals {
        assert!(refused(insert_keyed(&store, token, row)), "row {token}");
    }
    let unlisted = ("create", "primary", Some("k2"), Some("later"), None, 0);
    assert!(refused(insert_keyed(&store, "g", unlisted)));
    for (token, landed) in [("h", "check"), ("i", "no"), ("j", "gone"), ("k", "found")] {
        let reserved = ("create", "primary", Some(token), Some(landed), None, 0);
        insert_keyed(&store, token, reserved).expect(landed);
    }
    let keyed_update = "UPDATE calendar_outbox SET create_key = 'k9' WHERE client_token = 'b'";
    assert!(refused(store.conn().execute(keyed_update, [])));
}

#[test]
fn a_second_live_row_with_the_same_create_key_is_refused() {
    let store = store_with_an_account();
    insert_keyed(&store, "a", IN_DOUBT).expect("the first create");
    assert!(refused(insert_keyed(&store, "b", IN_DOUBT)));
    let elsewhere = ("create", "team", Some("k0"), None, None, 0);
    insert_keyed(&store, "c", elsewhere).expect("the same key in another calendar");
    let other_key = ("create", "primary", Some("k3"), None, None, 0);
    insert_keyed(&store, "d", other_key).expect("another key");
    let move_first =
        "INSERT INTO accounts (name, kind, address) VALUES ('home', 'gmail', 'h@x.com');
        UPDATE calendar_outbox SET account_id = 2 WHERE client_token = 'a'";
    store.conn().execute_batch(move_first).unwrap();
    insert_keyed(&store, "e", IN_DOUBT).expect("the same key in another account");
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

/// The columns of a row that the CHECKs on a message look at.
#[derive(Clone, Copy)]
struct MessageWrite<'a> {
    kind: &'a str,
    event_id: Option<i64>,
    event_remote: Option<&'a str>,
    message_id: Option<i64>,
}

/// An answer to the invitation in message 40 that names no stored event yet.
const TO_A_MESSAGE: MessageWrite = MessageWrite {
    kind: "respond",
    event_id: None,
    event_remote: None,
    message_id: Some(40),
};

/// Insert `row` for account 1 by hand, with `token` as its client token and a UID.
fn insert_with_message(store: &Store, token: &str, row: MessageWrite) -> rusqlite::Result<usize> {
    store.conn().execute(
        "INSERT INTO calendar_outbox (account_id, kind, calendar_remote, event_id, event_remote,
           label, payload, not_before, expires_at, client_token, created_at, message_id, ical_uid)
         VALUES (1, ?1, 'primary', ?2, ?3, 'Standup', '{}', ?4, ?4, ?5, ?4, ?6, 'u@example.com')",
        params![
            row.kind,
            row.event_id,
            row.event_remote,
            NOW,
            token,
            row.message_id
        ],
    )
}

#[test]
fn an_answer_to_a_message_may_name_no_stored_event_or_name_one_fully() {
    let store = store_with_an_account();
    let miss = insert_with_message(&store, "a", TO_A_MESSAGE);
    assert!(miss.is_ok(), "an answer to a message alone: {miss:?}");
    let hit = MessageWrite {
        event_id: Some(7),
        event_remote: Some("e1"),
        ..TO_A_MESSAGE
    };
    let hit = insert_with_message(&store, "b", hit);
    assert!(
        hit.is_ok(),
        "an answer to a message's stored event: {hit:?}"
    );
    let no_occurrence = MessageWrite {
        event_id: Some(7),
        ..TO_A_MESSAGE
    };
    assert!(refused(insert_with_message(&store, "c", no_occurrence)));
}

#[test]
fn only_an_answer_names_a_message() {
    let store = store_with_an_account();
    let update = MessageWrite {
        kind: "update",
        event_id: Some(7),
        event_remote: Some("e1"),
        message_id: None,
    };
    let plain = insert_with_message(&store, "a", update);
    assert!(plain.is_ok(), "an update of a stored event: {plain:?}");
    for (token, kind) in [("b", "update"), ("c", "delete")] {
        let with_message = MessageWrite {
            kind,
            message_id: Some(40),
            ..update
        };
        assert!(
            refused(insert_with_message(&store, token, with_message)),
            "{kind}"
        );
    }
    let create = MessageWrite {
        kind: "create",
        ..TO_A_MESSAGE
    };
    assert!(refused(insert_with_message(&store, "d", create)));
}

#[test]
fn a_fresh_store_finds_rows_by_message() {
    let store = Store::open_in_memory().unwrap();
    let found: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'calendar_outbox_message'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(found, 1);
}
