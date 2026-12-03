//! The calendar outbox as the operations show it: the depth on the status, and the queue as
//! `calendar.writes` lists it, with provider and user text only as `Untrusted` and never in
//! `Debug`.

use serde_json::json;

use super::{
    CalendarQueueDepth, CalendarRetryRequest, CalendarSyncStatus, CalendarUndoRequest,
    CalendarWritesRequest, MAX_LINE_CHARS, QueuedWrite, Untrusted, WriteScope,
};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::Answer;
use crate::store::calendar_outbox::{CalendarOutboxKind, CalendarOutboxRow, CalendarOutboxState};

#[test]
fn a_status_written_before_the_depth_was_counted_reads_as_zeros() {
    let old = json!({
        "calendars": 2,
        "events": 9,
        "passes_completed": 3,
        "pass_running": false,
        "last_success_at": 100,
        "last_error": null,
        "next_attempt_at": null,
        "needs_auth": false,
    });

    let status: CalendarSyncStatus = serde_json::from_value(old).unwrap();

    assert_eq!(status.writes, CalendarQueueDepth::default());
    assert_eq!((status.calendars, status.events), (2, 9));
}

#[test]
fn the_depth_goes_out_under_writes_and_comes_back_unchanged() {
    let status = CalendarSyncStatus {
        writes: CalendarQueueDepth {
            queued: 1,
            sending: 2,
            failed: 3,
        },
        ..CalendarSyncStatus::default()
    };

    let wire = serde_json::to_value(&status).unwrap();

    assert_eq!(
        wire["writes"],
        json!({"queued": 1, "sending": 2, "failed": 3})
    );
    let back: CalendarSyncStatus = serde_json::from_value(wire).unwrap();
    assert_eq!(back, status);
}

/// The note every row carries, which must never leave the daemon.
const NOTE: &str = "running late, sorry";
const LABEL: &str = "Lunch with Dana";
const ERROR: &str = "Google refused the change: quota for dana@example.com";
const TOKEN: &str = "tok-123";

/// A failed acceptance of a timed event, with a note.
fn row() -> CalendarOutboxRow {
    CalendarOutboxRow {
        id: 7,
        account_id: 1,
        kind: CalendarOutboxKind::Respond,
        scope: ChangeScope::Series,
        calendar_remote: "primary".into(),
        event_id: Some(3),
        event_remote: Some("lunch_1".into()),
        series_remote: Some("lunch".into()),
        label: LABEL.into(),
        starts_at: Some(1_790_000_000),
        start_date: None,
        change: Some(CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: Some(NOTE.into()),
            notify: false,
        }),
        state: CalendarOutboxState::Failed,
        not_before: 1_790_000_010,
        expires_at: 1_790_604_810,
        attempts: 2,
        inflight_at: Some(1_790_000_010),
        sent_at: None,
        rereads: 0,
        last_error: Some(ERROR.into()),
        client_token: TOKEN.into(),
        created_at: 1_790_000_000,
    }
}

#[test]
fn a_queued_write_carries_its_label_and_error_as_untrusted_and_debug_shows_neither() {
    let write = QueuedWrite::from_row(row(), "work");

    let wire = serde_json::to_value(&write).unwrap();
    let shown = format!("{write:?}");

    assert_eq!(wire["label"], json!({"untrusted": LABEL}));
    assert_eq!(wire["last_error"], json!({"untrusted": ERROR}));
    assert_eq!(wire["row"], json!({"row": 7, "client_token": TOKEN}));
    let fixed = json!({
        "account": "work", "kind": "respond", "state": "failed", "scope": "series",
        "attempts": 2, "not_before": 1_790_000_010, "expires_at": 1_790_604_810,
    });
    for (key, value) in fixed.as_object().unwrap() {
        assert_eq!(&wire[key], value, "{key}");
    }
    for text in [LABEL, "Lunch", ERROR, "quota", TOKEN] {
        assert!(!shown.contains(text), "{text} in {shown}");
    }
    assert!(
        shown.contains(&format!("label_len: {}", LABEL.len())),
        "{shown}"
    );
}

#[test]
fn the_answer_goes_out_for_a_reply_and_null_for_a_change_that_does_not_parse() {
    let reply = QueuedWrite::from_row(row(), "work");
    let unreadable = QueuedWrite::from_row(
        CalendarOutboxRow {
            change: None,
            ..row()
        },
        "work",
    );

    let reply_wire = serde_json::to_value(&reply).unwrap();
    let unreadable_wire = serde_json::to_value(&unreadable).unwrap();

    assert_eq!(reply.answer, Some(Answer::Accepted));
    assert_eq!(reply_wire["answer"], "accepted");
    assert_eq!(unreadable_wire["answer"], serde_json::Value::Null);
    for wire in [&reply_wire, &unreadable_wire] {
        let text = wire.to_string();
        assert!(!text.contains(NOTE), "{text}");
        assert!(!text.contains("notify"), "{text}");
        assert!(!text.contains("comment"), "{text}");
    }
    assert!(!format!("{reply:?}").contains(NOTE));
}

#[test]
fn starts_is_timed_or_all_day_as_the_row_was_queued() {
    let all_day = CalendarOutboxRow {
        starts_at: None,
        start_date: Some("2026-11-02".into()),
        ..row()
    };
    let neither = CalendarOutboxRow {
        starts_at: None,
        start_date: None,
        ..row()
    };

    let starts =
        |row| serde_json::to_value(QueuedWrite::from_row(row, "work")).unwrap()["starts"].clone();

    assert_eq!(
        starts(row()),
        json!({"kind": "timed", "starts_at": 1_790_000_000})
    );
    assert_eq!(
        starts(all_day),
        json!({"kind": "all_day", "start_date": "2026-11-02"})
    );
    assert_eq!(starts(neither), serde_json::Value::Null);
}

#[test]
fn a_long_label_and_error_are_cut_to_one_line_bound() {
    let long = "x".repeat(MAX_LINE_CHARS * 2);
    let write = QueuedWrite::from_row(
        CalendarOutboxRow {
            label: long.clone(),
            last_error: Some(long),
            ..row()
        },
        "work",
    );

    let cut: String = "x".repeat(MAX_LINE_CHARS - 1) + "…";
    assert_eq!(write.label.get(), &cut);
    assert_eq!(write.last_error.as_ref().map(Untrusted::get), Some(&cut));
}

#[test]
fn the_scope_goes_out_in_snake_case() {
    assert_eq!(WriteScope::from(ChangeScope::One), WriteScope::One);
    assert_eq!(WriteScope::from(ChangeScope::Series), WriteScope::Series);
    assert_eq!(serde_json::to_value(WriteScope::One).unwrap(), "one");
    assert_eq!(serde_json::to_value(WriteScope::Series).unwrap(), "series");
}

#[test]
fn the_requests_refuse_unknown_fields() {
    let writes: CalendarWritesRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!(writes.account, None);
    let unknown = json!({"account": null, "state": "failed"});
    assert!(serde_json::from_value::<CalendarWritesRequest>(unknown).is_err());
    let undo = json!({"rows": [], "all": true});
    assert!(serde_json::from_value::<CalendarUndoRequest>(undo).is_err());
    let retry = json!({"row": {"row": 1, "client_token": "t", "account": "work"}});
    assert!(serde_json::from_value::<CalendarRetryRequest>(retry).is_err());
    let every = json!({"row": {"row": 1, "client_token": "t"}, "all": true});
    assert!(serde_json::from_value::<CalendarRetryRequest>(every).is_err());
}
