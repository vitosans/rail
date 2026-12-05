//! The calendar outbox as the operations show it: the depth on the status, and the queue as
//! `calendar.writes` lists it, with provider and user text only as `Untrusted` and never in
//! `Debug`.

use serde_json::json;

use super::{
    CalendarInvitationsResponse, CalendarQueueDepth, CalendarRespondRequest, CalendarRetryRequest,
    CalendarSyncStatus, CalendarUndoRequest, CalendarUndoResponse, CalendarWritesRequest,
    ErrorCode, EventChanges, EventSummary, EventWhen, InvitationAnswer, InvitationStart,
    InvitationSummary, MAX_CLIENT_TOKEN_CHARS, MAX_LINE_CHARS, MAX_NOTE_CHARS,
    MAX_RESPOND_TOKEN_CHARS, OCCURRENCE_TOKEN_SUFFIX, QueuedWrite, RespondOutcome, RespondTarget,
    RowToken, Untrusted, WriteScope, checked_note, respond_refusal,
};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::model::{Answer, EventStatus, Response};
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
            invitation: None,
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
        message_id: None,
        ical_uid: None,
        create_key: None,
        in_doubt: false,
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

/// The words of a refused note, in both front ends.
const BAD_NOTE: &str = "A note is one line of at most 500 characters.";

#[test]
fn a_note_is_trimmed_and_an_empty_one_is_none() {
    assert_eq!(checked_note(None), Ok(None));
    assert_eq!(checked_note(Some("")), Ok(None));
    assert_eq!(checked_note(Some(" \t \n ")), Ok(None));
    assert_eq!(
        checked_note(Some("  running late\t\n")),
        Ok(Some("running late".to_string()))
    );
}

#[test]
fn a_note_past_500_characters_or_with_a_control_character_inside_is_refused() {
    assert_eq!(MAX_NOTE_CHARS, 500);
    let longest = "é".repeat(MAX_NOTE_CHARS);
    assert_eq!(checked_note(Some(&longest)), Ok(Some(longest.clone())));
    let too_long = "é".repeat(MAX_NOTE_CHARS + 1);
    assert_eq!(checked_note(Some(&too_long)), Err(BAD_NOTE));
    for inside in [
        "late\tagain",
        "late\nagain",
        "late\ragain",
        "late\u{7}again",
        "late\u{2028}again",
        "late\u{2029}again",
    ] {
        assert_eq!(checked_note(Some(inside)), Err(BAD_NOTE), "{inside:?}");
    }
}

/// A confirmed event the account was invited to and has not answered, at one time.
fn invitation() -> EventSummary {
    EventSummary {
        id: 812,
        calendar_id: 1,
        summary: Untrusted::new("Budget sync".to_string()),
        location: None,
        when: EventWhen::Timed {
            starts_at: 1_790_000_000,
            ends_at: 1_790_001_800,
            time_zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::NeedsAction,
        organizer: None,
        join_url: None,
        recurring: false,
        write: None,
    }
}

const ORGANIZER: &str = "You organize this event, so there is nothing to answer.";
const NOT_A_GUEST: &str = "You are not a guest of this event, so there is nothing to answer.";
const WAS_CANCELLED: &str = "This event was cancelled.";
const DOES_NOT_REPEAT: &str = "This event does not repeat.";

/// The invitation with `my_response`, `status` and `recurring` as given.
fn refusable(my_response: Response, status: EventStatus, recurring: bool) -> EventSummary {
    EventSummary {
        status,
        my_response,
        recurring,
        ..invitation()
    }
}

/// Each event, whether the answer is for its series, and the refusal it gets.
fn refusal_cases() -> [(EventSummary, bool, Option<&'static str>); 10] {
    let (confirmed, cancelled) = (EventStatus::Confirmed, EventStatus::Cancelled);
    let (organizer, guest) = (Response::Organizer, Response::None);
    [
        (
            refusable(organizer, confirmed, true),
            false,
            Some(ORGANIZER),
        ),
        (
            refusable(organizer, cancelled, false),
            true,
            Some(ORGANIZER),
        ),
        (refusable(guest, confirmed, true), false, Some(NOT_A_GUEST)),
        (refusable(guest, cancelled, false), true, Some(NOT_A_GUEST)),
        (
            refusable(Response::Accepted, cancelled, false),
            true,
            Some(WAS_CANCELLED),
        ),
        (
            refusable(Response::NeedsAction, cancelled, false),
            false,
            Some(WAS_CANCELLED),
        ),
        (
            refusable(Response::NeedsAction, confirmed, false),
            true,
            Some(DOES_NOT_REPEAT),
        ),
        (
            refusable(Response::NeedsAction, confirmed, false),
            false,
            None,
        ),
        (
            refusable(Response::NeedsAction, confirmed, true),
            true,
            None,
        ),
        (
            refusable(Response::Declined, EventStatus::Tentative, false),
            false,
            None,
        ),
    ]
}

#[test]
fn each_refusal_has_its_words_and_the_first_that_applies_is_given() {
    for (n, (event, series, words)) in refusal_cases().into_iter().enumerate() {
        assert_eq!(respond_refusal(&event, series), words, "case {n}");
    }
}

fn respond(client_token: &str, note: Option<&str>) -> CalendarRespondRequest {
    CalendarRespondRequest {
        target: RespondTarget::Event {
            id: 812,
            series: false,
        },
        answer: Answer::Accepted,
        note: note.map(str::to_string),
        grace: true,
        client_token: client_token.into(),
    }
}

#[test]
fn the_token_leaves_room_for_the_second_rows_suffix() {
    assert_eq!(MAX_RESPOND_TOKEN_CHARS, 60);
    assert_eq!(
        MAX_RESPOND_TOKEN_CHARS + OCCURRENCE_TOKEN_SUFFIX.len(),
        MAX_CLIENT_TOKEN_CHARS
    );
}

#[test]
fn a_respond_request_takes_a_token_of_60_characters_and_a_good_note_and_quotes_neither() {
    let longest = "t".repeat(MAX_RESPOND_TOKEN_CHARS);
    assert_eq!(
        respond(&longest, Some(" late ")).checked(),
        Ok(Some("late".into()))
    );
    let note = "a\tsecret";
    let refusals = [
        (
            respond(&"t".repeat(61), None),
            "A client token is at most 60 characters.",
        ),
        (
            respond("bad token!", None),
            "a client token is 1 to 64 letters, digits, '-' or '_'",
        ),
        (
            respond("", None),
            "a client token is 1 to 64 letters, digits, '-' or '_'",
        ),
        (respond("tok-1", Some(note)), BAD_NOTE),
    ];
    for (request, words) in refusals {
        let refused = request.checked().unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
        assert_eq!(refused.message, words);
        let shown = format!("{refused:?}");
        for secret in ["bad token", "secret", "ttttt"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    }
}

/// The daemon makes a series answer's second token by adding the suffix, so no client token
/// may end in it.
#[test]
fn a_respond_token_may_not_end_in_the_second_rows_suffix_and_is_not_quoted() {
    for token in ["tok-1-one", "-one"] {
        let refused = respond(token, None).checked().unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{token}");
        assert_eq!(refused.message, "A client token may not end in -one.");
        assert!(!format!("{refused:?}").contains("tok-1"), "{refused:?}");
    }
    assert_eq!(respond("tok-one-1", None).checked(), Ok(None));
}

#[test]
fn a_respond_requests_debug_shows_neither_its_note_nor_its_token() {
    let shown = format!("{:?}", respond("tok-1234", Some("running late, sorry")));
    for secret in ["running", "sorry", "tok-1234"] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
    assert!(shown.contains("note_chars: Some(19)"), "{shown}");
    assert!(shown.contains("Accepted"), "{shown}");
}

#[test]
fn an_invitation_summarys_debug_holds_neither_its_organizer_nor_its_address_to_answer() {
    let summary = InvitationSummary {
        message: 7,
        account: "work".into(),
        summary: Untrusted::new("Budget sync".into()),
        organizer: Some(Untrusted::new("sam@example.com".into())),
        starts: None,
        recurring: false,
        outdated: false,
        event: None,
        answer: InvitationAnswer::NeedsReply,
        email_to: Some(Untrusted::new("lee@example.org".into())),
        warning: None,
        event_summary: None,
        event_starts: None,
        organizer_unverified: false,
    };
    let shown = format!("{summary:?}");
    for secret in ["sam@example.com", "lee@example.org", "Budget sync"] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
    assert!(shown.contains("has_email_to: true"), "{shown}");
}

/// The stored event's summary and a text start come from outside Rail: the `Debug` says only
/// that they are there, and whether the organizer went unverified.
#[test]
fn an_invitation_summarys_debug_says_only_whether_it_has_a_stored_event() {
    let summary = InvitationSummary {
        message: 7,
        account: "work".into(),
        summary: Untrusted::new("Budget sync".into()),
        organizer: None,
        starts: None,
        recurring: false,
        outdated: false,
        event: Some(812),
        answer: InvitationAnswer::NeedsReply,
        email_to: None,
        warning: None,
        event_summary: Some(Untrusted::new("Q3 budget review".into())),
        event_starts: Some(InvitationStart::Text {
            text: Untrusted::new("09:00 Pacific Standard Time".into()),
        }),
        organizer_unverified: true,
    };

    let shown = format!("{summary:?}");

    for secret in ["Q3 budget review", "Pacific"] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
    for said in [
        "has_event_summary: true",
        "has_event_starts: true",
        "organizer_unverified: true",
    ] {
        assert!(shown.contains(said), "{said} not in {shown}");
    }
}

/// A reply from a daemon that did not say whether a calendar is on reads as none on.
#[test]
fn an_invitations_reply_without_calendar_on_reads_as_none_on() {
    let wire = json!({"invitations": [], "truncated": false});

    let reply: CalendarInvitationsResponse = serde_json::from_value(wire).unwrap();

    assert!(!reply.calendar_on);
}

#[test]
fn a_respond_request_names_its_target_and_refuses_unknown_fields() {
    let wire = json!({
        "target": {"kind": "event", "id": 812, "series": true},
        "answer": "tentative",
        "client_token": "tok-1",
    });

    let request: CalendarRespondRequest = serde_json::from_value(wire.clone()).unwrap();

    assert_eq!(
        request.target,
        RespondTarget::Event {
            id: 812,
            series: true
        }
    );
    assert_eq!(request.answer, Answer::Tentative);
    assert_eq!((request.note, request.grace), (None, false));
    let mut extra = wire.clone();
    extra["notify"] = json!(false);
    assert!(serde_json::from_value::<CalendarRespondRequest>(extra).is_err());
    let mut odd_target = wire;
    odd_target["target"]["message"] = json!(4);
    assert!(serde_json::from_value::<CalendarRespondRequest>(odd_target).is_err());
}

/// The sorted names in a JSON array of strings, or the sorted keys of a JSON object.
fn sorted(value: &serde_json::Value) -> Vec<&str> {
    let mut names: Vec<&str> = match value {
        serde_json::Value::Array(items) => items.iter().filter_map(|i| i.as_str()).collect(),
        serde_json::Value::Object(map) => map.keys().map(String::as_str).collect(),
        _ => Vec::new(),
    };
    names.sort_unstable();
    names
}

/// An invitation target names its message, and `series` may be left out; the schema shows
/// that shape, only `kind` and `message` required.
#[test]
fn an_invitation_target_names_its_message_and_may_leave_out_series() {
    let wire = json!({
        "target": {"kind": "invitation", "message": 4},
        "answer": "accepted",
        "client_token": "tok-1",
    });

    let request = serde_json::from_value::<CalendarRespondRequest>(wire);
    let schema = schemars::schema_for!(RespondTarget).to_value();

    let target = request.map(|request| request.target).ok();
    let invitation = RespondTarget::Invitation {
        message: 4,
        series: false,
    };
    assert_eq!(target, Some(invitation));
    let kinds = schema["oneOf"].as_array().cloned().unwrap_or_default();
    let shape = (kinds.iter())
        .find(|kind| kind["properties"]["kind"]["const"] == "invitation")
        .map(|kind| (sorted(&kind["properties"]), sorted(&kind["required"])));
    let expected = (vec!["kind", "message", "series"], vec!["kind", "message"]);
    assert_eq!(shape, Some(expected), "{schema}");
}

#[test]
fn an_outcome_names_itself_and_leaves_out_an_occurrence_it_has_not() {
    let token = |row: i64, client_token: &str| RowToken {
        row,
        client_token: client_token.into(),
    };
    let one = RespondOutcome::Queued {
        row: token(14, "tok"),
        occurrence: None,
    };
    let two = RespondOutcome::Queued {
        row: token(14, "tok"),
        occurrence: Some(token(15, "tok-one")),
    };

    let wires = [&one, &two, &RespondOutcome::Already].map(|o| serde_json::to_value(o).unwrap());

    assert_eq!(
        wires[0],
        json!({"outcome": "queued", "row": {"row": 14, "client_token": "tok"}})
    );
    assert_eq!(
        wires[1]["occurrence"],
        json!({"row": 15, "client_token": "tok-one"})
    );
    assert_eq!(wires[2], json!({"outcome": "already"}));
    for (wire, outcome) in wires.into_iter().zip([one, two, RespondOutcome::Already]) {
        assert_eq!(
            serde_json::from_value::<RespondOutcome>(wire).unwrap(),
            outcome
        );
    }
}

#[test]
fn an_undo_answer_without_in_doubt_reads_as_empty() {
    let old = json!({"undone": [3], "too_late": [4]});

    let answer: CalendarUndoResponse = serde_json::from_value(old).unwrap();

    let read = (answer.undone, answer.too_late, answer.in_doubt);
    assert_eq!(read, (vec![3], vec![4], Vec::new()));
}

/// A failed change is given back for editing and an answer never is; `Debug` says which, and
/// a listing from before reads as not editable.
#[test]
fn a_listed_change_says_whether_it_is_given_back_for_editing() {
    let update = CalendarChange::Update {
        base_etag: None,
        changes: EventChanges::default(),
        zone: "UTC".into(),
    };
    let failed_update = CalendarOutboxRow {
        kind: CalendarOutboxKind::Update,
        change: Some(update),
        ..row()
    };

    let answer = QueuedWrite::from_row(row(), "work");
    let change = QueuedWrite::from_row(failed_update, "work");

    assert_eq!((answer.editable, change.editable), (false, true));
    assert!(
        format!("{change:?}").contains("editable: true"),
        "{change:?}"
    );
    let mut wire = serde_json::to_value(&change).unwrap();
    wire.as_object_mut().unwrap().remove("editable");
    let old: QueuedWrite = serde_json::from_value(wire).unwrap();
    assert!(!old.editable);
}
