//! Meeting messages against fake Graph: the event behind an invitation read through one
//! `$expand` GET with the UTC preference, each `meetingMessageType`, a plain message that costs
//! no second GET, a failed or skipped GET, a series, and the times Rail cannot place.

use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::date;
use serde_json::{Value, json};
use wiremock::matchers::{headers, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::GraphProvider;
use super::body::{BODY_FIELDS, HTML_BODY};
use super::calendar::UTC_TIMES;
use super::fixtures::{Graph, ROOT};
use crate::calendar::ics::MAX_ATTENDEES;
use crate::calendar::invitation::{InvitationFacts, InviteMethod, InviteStart};
use crate::provider::http::IMMUTABLE_IDS;
use crate::provider::mock::calendar::MockCalendar;
use crate::provider::{Body, Provider};
use crate::store::invitations_tests::{
    answer, answer_by_mail, answered, one_message, parsed, store_body,
};

const REQUEST: &str = "#microsoft.graph.eventMessageRequest";
const EVENT_MESSAGE: &str = "#microsoft.graph.eventMessage";
const EXPAND: &str = "microsoft.graph.eventMessage/event";

/// A provider whose calendar is on.
fn calendar_on(g: &Graph) -> GraphProvider {
    g.provider()
        .with_calendar(Some(Arc::new(MockCalendar::new())))
}

/// Serve message `m1` of `odata_type` (`None`: a plain message) as a body fetch answers it.
async fn serve_body(g: &Graph, odata_type: Option<&str>) {
    let mut answer = json!({"id": "m1", "hasAttachments": false,
                            "body": {"contentType": "html", "content": "<p>Join us</p>"}});
    if let Some(kind) = odata_type {
        answer["@odata.type"] = json!(kind);
    }
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/messages/m1")))
        .and(query_param("$select", BODY_FIELDS))
        .and(headers("Prefer", vec![IMMUTABLE_IDS, HTML_BODY]))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .expect(1)
        .mount(&g.server)
        .await;
}

/// Answer the `$expand` GET with `status` and `answer`, asked for exactly `times` times when
/// given.
async fn serve_meeting(g: &Graph, status: u16, answer: Value, times: Option<u64>) {
    let mock = Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/messages/m1")))
        .and(query_param("$expand", EXPAND))
        .and(headers("Prefer", vec![IMMUTABLE_IDS, UTC_TIMES]))
        .respond_with(ResponseTemplate::new(status).set_body_json(answer));
    let mock = match times {
        Some(times) => mock.expect(times),
        None => mock,
    };
    mock.mount(&g.server).await;
}

/// A timed meeting on 2025-10-08 08:30-09:30 UTC that happens once.
fn event() -> Value {
    json!({
        "id": "AAMkAD-event",
        "subject": "Budget\u{7} sync",
        "isAllDay": false,
        "start": {"dateTime": "2025-10-08T08:30:00.0000000", "timeZone": "UTC"},
        "end": {"dateTime": "2025-10-08T09:30:00.0000000", "timeZone": "UTC"},
        "originalStartTimeZone": "W. Europe Standard Time",
        "seriesMasterId": null,
        "type": "singleInstance",
        "organizer": {"emailAddress": {"name": "Sam", "address": "Sam@Example.com"}},
        "attendees": [
            {"type": "required", "emailAddress": {"address": "work@example.com"}},
            {"type": "optional", "emailAddress": {"address": "not an address"}},
            {"type": "optional", "emailAddress": {"address": "ana@example.com"}}
        ]
    })
}

/// The `$expand` answer for a `kind` meeting message about `event`, its `isOutOfDate` set to
/// `out_of_date` (`None`: left out).
fn meeting(kind: &str, event: &Value, out_of_date: Option<bool>) -> Value {
    let mut answer = json!({"id": "m1", "meetingMessageType": kind, "event": event});
    if let Some(flag) = out_of_date {
        answer["isOutOfDate"] = json!(flag);
    }
    answer
}

async fn read(provider: &GraphProvider) -> Body {
    provider.body("m1").await.unwrap()
}

fn instant(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// What `event()` says, asked for by a `meetingRequest`.
fn facts() -> InvitationFacts {
    InvitationFacts {
        organizer: Some("sam@example.com".into()),
        attendees: vec!["work@example.com".into(), "ana@example.com".into()],
        summary: Some("Budget sync".into()),
        starts: Some(InviteStart::Instant {
            start: instant("2025-10-08T08:30:00Z"),
            end: instant("2025-10-08T09:30:00Z"),
        }),
        event_remote: Some("AAMkAD-event".into()),
        outdated: true,
        ..InvitationFacts::new(InviteMethod::Request)
    }
}

/// The invitation `event` gives a `meetingRequest`.
async fn facts_of(event: Value) -> Option<InvitationFacts> {
    let g = Graph::start().await;
    serve_body(&g, Some(REQUEST)).await;
    serve_meeting(&g, 200, meeting("meetingRequest", &event, Some(true)), None).await;
    read(&calendar_on(&g)).await.invitation
}

#[tokio::test]
async fn an_invitation_reads_its_meeting_through_one_expand_get() {
    let g = Graph::start().await;
    serve_body(&g, Some(REQUEST)).await;
    serve_meeting(
        &g,
        200,
        meeting("meetingRequest", &event(), Some(true)),
        Some(1),
    )
    .await;
    let body = read(&calendar_on(&g)).await;
    assert_eq!(body.invitation, Some(facts()));
    assert!(!body.invitation_unknown);
    assert_eq!(body.text, "Join us");
}

#[tokio::test]
async fn each_meeting_message_type_gives_its_invitation_or_none() {
    let request_only = Some(InvitationFacts::new(InviteMethod::Request));
    let cancel = Some(InvitationFacts {
        method: InviteMethod::Cancel,
        ..facts()
    });
    let cases = [
        (REQUEST, json!("meetingRequest"), Some(facts()), false),
        (EVENT_MESSAGE, json!("meetingCancelled"), cancel, false),
        (EVENT_MESSAGE, json!("meetingAccepted"), None, false),
        (REQUEST, json!("none"), None, false),
        (REQUEST, Value::Null, request_only, false),
        (EVENT_MESSAGE, Value::Null, None, true),
    ];
    for (odata_type, kind, expected, unknown) in cases {
        let g = Graph::start().await;
        serve_body(&g, Some(odata_type)).await;
        let mut answer = meeting("", &event(), Some(true));
        answer["meetingMessageType"] = kind.clone();
        serve_meeting(&g, 200, answer, Some(1)).await;
        let body = read(&calendar_on(&g)).await;
        let label = format!("{odata_type} {kind}");
        assert_eq!(body.invitation, expected, "{label}");
        assert_eq!(body.invitation_unknown, unknown, "{label}");
    }
}

#[tokio::test]
async fn a_message_not_about_a_meeting_costs_no_second_get() {
    for odata_type in [None, Some("#microsoft.graph.message")] {
        let g = Graph::start().await;
        serve_body(&g, odata_type).await;
        serve_meeting(
            &g,
            200,
            meeting("meetingRequest", &event(), Some(true)),
            Some(0),
        )
        .await;
        let body = read(&calendar_on(&g)).await;
        assert_eq!(body.invitation, None, "{odata_type:?}");
        assert!(!body.invitation_unknown, "{odata_type:?}");
    }
}

#[tokio::test]
async fn a_null_event_or_one_rail_would_not_address_keeps_no_event_id() {
    let only_type = InvitationFacts {
        outdated: true,
        ..InvitationFacts::new(InviteMethod::Request)
    };
    assert_eq!(facts_of(Value::Null).await, Some(only_type));
    let mut unsafe_id = event();
    unsafe_id["id"] = json!("../me/drive");
    let expected = InvitationFacts {
        event_remote: None,
        ..facts()
    };
    assert_eq!(facts_of(unsafe_id).await, Some(expected));
}

#[tokio::test]
async fn a_failed_skipped_or_mismatched_expand_falls_back_and_keeps_the_body() {
    let request_only = Some(InvitationFacts::new(InviteMethod::Request));
    let other_message = json!({"id": "m2", "meetingMessageType": "meetingRequest"});
    let cases = [
        (REQUEST, Some((503, json!({})))),
        (REQUEST, Some((200, other_message.clone()))),
        (REQUEST, None),
        (EVENT_MESSAGE, Some((503, json!({})))),
        (EVENT_MESSAGE, Some((200, other_message))),
        (EVENT_MESSAGE, None),
    ];
    for (odata_type, answer) in cases {
        let g = Graph::start().await;
        serve_body(&g, Some(odata_type)).await;
        let label = format!("{odata_type} {answer:?}");
        let provider = if let Some((status, answer)) = answer {
            serve_meeting(&g, status, answer, None).await;
            calendar_on(&g)
        } else {
            serve_meeting(
                &g,
                200,
                meeting("meetingRequest", &event(), Some(true)),
                Some(0),
            )
            .await;
            g.provider()
        };
        let body = read(&provider).await;
        assert_eq!(body.text, "Join us", "{label}");
        if odata_type == REQUEST {
            assert_eq!(body.invitation, request_only, "{label}");
            assert!(!body.invitation_unknown, "{label}");
        } else {
            assert_eq!(body.invitation, None, "{label}");
            assert!(body.invitation_unknown, "{label}");
        }
    }
}

#[tokio::test]
async fn a_refetch_whose_expand_fails_keeps_the_stored_invitation() {
    let g = Graph::start().await;
    let mut store = one_message();
    serve_body(&g, Some(EVENT_MESSAGE)).await;
    serve_meeting(
        &g,
        200,
        meeting("meetingCancelled", &event(), Some(true)),
        Some(1),
    )
    .await;
    store_body(&mut store, read(&calendar_on(&g)).await);
    answer_by_mail(&store);
    g.reset().await;
    serve_body(&g, Some(EVENT_MESSAGE)).await;
    serve_meeting(&g, 503, json!({}), None).await;
    store_body(&mut store, read(&calendar_on(&g)).await);
    let row = parsed(&store, "m1").map(|row| (row.0, row.8));
    assert_eq!(row, Some(("cancel".into(), Some("AAMkAD-event".into()))));
    assert_eq!(answer(&store, "m1"), Some(answered()));
}

#[tokio::test]
async fn an_occurrence_or_a_series_master_is_recurring_and_a_single_instance_is_not() {
    let with = |master: Value, kind: &str| {
        let mut event = event();
        event["seriesMasterId"] = master;
        event["type"] = json!(kind);
        event
    };
    let cases = [
        (with(json!("AAMkAD-master"), "occurrence"), true),
        (with(Value::Null, "seriesMaster"), true),
        (with(Value::Null, "singleInstance"), false),
    ];
    for (event, recurring) in cases {
        let label = event["type"].clone();
        let facts = facts_of(event).await;
        assert_eq!(facts.map(|f| f.recurring), Some(recurring), "{label}");
    }
}

#[tokio::test]
async fn an_all_day_meeting_gives_its_dates_and_one_rail_cannot_place_keeps_no_start() {
    let all_day = |start: &str, end: &str| {
        let mut event = event();
        event["isAllDay"] = json!(true);
        event["start"] = json!({"dateTime": start, "timeZone": "UTC"});
        event["end"] = json!({"dateTime": end, "timeZone": "UTC"});
        event
    };
    let day = InviteStart::Date {
        start: date(2025, 10, 8),
        end: date(2025, 10, 9),
    };
    let midnight = all_day("2025-10-08T00:00:00.0000000", "2025-10-09T00:00:00.0000000");
    // The UTC preference moved this one off midnight: Graph must be asked again in its zone.
    let moved = all_day("2025-10-07T22:00:00.0000000", "2025-10-08T22:00:00.0000000");
    let mut not_utc = event();
    not_utc["start"]["timeZone"] = json!("Pacific Standard Time");
    let cases = [(midnight, Some(day)), (moved, None), (not_utc, None)];
    for (event, starts) in cases {
        let label = event["start"].clone();
        let facts = facts_of(event).await;
        assert_eq!(facts.map(|f| f.starts), Some(starts), "{label}");
    }
}

/// The attendees read from an event listing `bad` entries without an address Rail keeps, then
/// `good` addresses.
async fn attendees_read(bad: usize, good: usize) -> Vec<String> {
    let mut many = event();
    let bad = (0..bad).map(|_| json!({"emailAddress": {"address": "not an address"}}));
    let good = (0..good).map(|n| json!({"emailAddress": {"address": format!("a{n}@example.com")}}));
    many["attendees"] = json!(bad.chain(good).collect::<Vec<Value>>());
    facts_of(many)
        .await
        .map(|f| f.attendees)
        .unwrap_or_default()
}

#[tokio::test]
async fn attendees_are_read_up_to_their_cap() {
    /// Entries without an address Rail keeps, listed first in one case.
    const BAD: usize = 10;
    let read = attendees_read(0, MAX_ATTENDEES + 1).await;
    assert_eq!(read.len(), MAX_ATTENDEES);
    assert_eq!(read.last().map(String::as_str), Some("a499@example.com"));
    // The cap counts entries read, good or not.
    let read = attendees_read(BAD, MAX_ATTENDEES + 1 - BAD).await;
    assert_eq!(read.len(), MAX_ATTENDEES - BAD);
    assert_eq!(read.last().map(String::as_str), Some("a489@example.com"));
}

#[tokio::test]
async fn is_out_of_date_is_read_as_given_and_false_when_missing_or_null() {
    let request = |outdated| InvitationFacts {
        outdated,
        ..facts()
    };
    let cancel = |outdated| InvitationFacts {
        method: InviteMethod::Cancel,
        outdated,
        ..facts()
    };
    // The flag as sent: `None` leaves it out.
    let cases = [
        (REQUEST, "meetingRequest", Some(json!(true)), request(true)),
        (
            REQUEST,
            "meetingRequest",
            Some(json!(false)),
            request(false),
        ),
        (REQUEST, "meetingRequest", None, request(false)),
        (REQUEST, "meetingRequest", Some(Value::Null), request(false)),
        (
            EVENT_MESSAGE,
            "meetingCancelled",
            Some(Value::Null),
            cancel(false),
        ),
    ];
    for (odata_type, kind, flag, expected) in cases {
        let g = Graph::start().await;
        serve_body(&g, Some(odata_type)).await;
        let mut answer = meeting(kind, &event(), None);
        if let Some(flag) = &flag {
            answer["isOutOfDate"] = flag.clone();
        }
        serve_meeting(&g, 200, answer, Some(1)).await;
        let body = read(&calendar_on(&g)).await;
        assert_eq!(body.invitation, Some(expected), "{kind} {flag:?}");
        assert!(!body.invitation_unknown, "{kind} {flag:?}");
    }
}
