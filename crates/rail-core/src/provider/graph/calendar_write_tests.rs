//! Answering an invitation through Graph against fake Microsoft Graph: the read of the answer
//! Graph has, the action posted, its body, and the answers that need no post.

use reqwest::StatusCode;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::GraphCalendar;
use super::calendar::GRAPH_CALENDAR_CONSENT;
use super::calendar_tests::CALENDAR;
use super::fixtures::{ROOT, api_at};
use crate::calendar::change::ChangeScope;
use crate::calendar::model::Answer;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, EventTarget};
use crate::provider::http::Dialect;

const EVENT: &str = "AAMkADev1=";
const SERIES: &str = "AAMkADser=";
const BAD_ID: &str = "an event id is not one Rail sends to Microsoft 365";

/// One request as the fake received it: its query decoded, its body parsed when it has one.
#[derive(Debug, PartialEq)]
struct Seen {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    body: Option<Value>,
}

/// The read of the answer Graph has for the event `id`.
fn read_of(id: &str) -> Seen {
    Seen {
        method: "GET".into(),
        path: format!("{ROOT}/me/events/{id}"),
        query: vec![("$select".into(), "responseStatus,responseRequested".into())],
        body: None,
    }
}

/// The post of `action` on the event `id` with `body`.
fn post_of(id: &str, action: &str, body: Value) -> Seen {
    Seen {
        method: "POST".into(),
        path: format!("{ROOT}/me/events/{id}/{action}"),
        query: Vec::new(),
        body: Some(body),
    }
}

async fn seen(server: &MockServer) -> Vec<Seen> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|r| Seen {
            method: r.method.to_string(),
            path: r.url.path().to_string(),
            query: r
                .url
                .query_pairs()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            body: serde_json::from_slice(&r.body).ok(),
        })
        .collect()
}

fn writer_at(server: &MockServer) -> GraphCalendar {
    let api = api_at(&format!("{}{ROOT}/", server.uri()));
    GraphCalendar::new(api.with_dialect(Dialect::GraphCalendar))
}

/// The occurrence `event`, answered on its own.
fn target(event: &str) -> EventTarget {
    EventTarget {
        calendar_remote: CALENDAR.into(),
        event_remote: event.into(),
        series_remote: None,
        scope: ChangeScope::One,
    }
}

/// Graph's answer for the user, and `responseRequested` when given (the key left out else).
fn has(response: &str, requested: Option<bool>) -> Value {
    let mut event = json!({
        "id": EVENT,
        "responseStatus": {"response": response, "time": "0001-01-01T00:00:00Z"},
    });
    if let Some(requested) = requested {
        event["responseRequested"] = json!(requested);
    }
    event
}

/// A fake that serves `answer` for the event `id` and takes every post with `status`.
async fn fake(id: &str, answer: Value, status: StatusCode) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/events/{id}")))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(answer))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn every_answer_reads_graphs_own_first_then_posts_its_action() {
    let actions = [
        (Answer::Accepted, "accept"),
        (Answer::Tentative, "tentativelyAccept"),
        (Answer::Declined, "decline"),
    ];
    for (answer, action) in actions {
        let server = fake(EVENT, has("notResponded", Some(true)), StatusCode::ACCEPTED).await;

        let sent = writer_at(&server)
            .respond(&target(EVENT), answer, None, true, false)
            .await;

        assert_eq!(sent, Ok(()), "{action}");
        let posted = post_of(EVENT, action, json!({"sendResponse": true}));
        assert_eq!(seen(&server).await, [read_of(EVENT), posted], "{action}");
    }
}

#[tokio::test]
async fn the_organizer_is_told_only_when_asked_and_when_the_organizer_asked_for_answers() {
    let cases = [
        (Some(false), true, false),
        (Some(true), true, true),
        (None, true, true),
        (Some(true), false, false),
        (None, false, false),
    ];
    for (requested, notify, told) in cases {
        let server = fake(EVENT, has("notResponded", requested), StatusCode::ACCEPTED).await;

        let sent = writer_at(&server)
            .respond(&target(EVENT), Answer::Accepted, None, notify, false)
            .await;

        assert_eq!(sent, Ok(()));
        let posted = post_of(EVENT, "accept", json!({"sendResponse": told}));
        let case = format!("requested {requested:?}, notify {notify}");
        assert_eq!(seen(&server).await, [read_of(EVENT), posted], "{case}");
    }
}

#[tokio::test]
async fn a_note_is_sent_as_the_comment_word_for_word() {
    let note = "Away \"that\" week \\ back on the 9th";
    let server = fake(EVENT, has("notResponded", Some(true)), StatusCode::ACCEPTED).await;

    let sent = writer_at(&server)
        .respond(&target(EVENT), Answer::Declined, Some(note), true, false)
        .await;

    assert_eq!(sent, Ok(()));
    let posted = post_of(
        EVENT,
        "decline",
        json!({"sendResponse": true, "comment": note}),
    );
    assert_eq!(seen(&server).await, [read_of(EVENT), posted]);
}

#[tokio::test]
async fn an_answer_graph_already_has_with_no_note_is_not_posted() {
    let held = [
        (Answer::Accepted, "accepted"),
        (Answer::Tentative, "tentativelyAccepted"),
        (Answer::Declined, "declined"),
    ];
    for (answer, word) in held {
        let server = fake(EVENT, has(word, Some(true)), StatusCode::ACCEPTED).await;

        let sent = writer_at(&server)
            .respond(&target(EVENT), answer, None, true, false)
            .await;

        assert_eq!(sent, Ok(()), "{word}");
        assert_eq!(seen(&server).await, [read_of(EVENT)], "{word}");
    }
}

#[tokio::test]
async fn the_same_answer_with_a_note_is_posted() {
    let server = fake(EVENT, has("accepted", Some(true)), StatusCode::ACCEPTED).await;

    let sent = writer_at(&server)
        .respond(
            &target(EVENT),
            Answer::Accepted,
            Some("running late"),
            true,
            false,
        )
        .await;

    assert_eq!(sent, Ok(()));
    let body = json!({"sendResponse": true, "comment": "running late"});
    assert_eq!(
        seen(&server).await,
        [read_of(EVENT), post_of(EVENT, "accept", body)]
    );
}

/// The answer Graph holds is `held`; `Accepted` is sent with a note and `check_first`.
/// Returns what the fake saw.
async fn sent_with_a_note(held: &str, check_first: bool) -> Vec<Seen> {
    let server = fake(EVENT, has(held, Some(true)), StatusCode::ACCEPTED).await;
    let note = Some("running late");

    let sent = writer_at(&server)
        .respond(&target(EVENT), Answer::Accepted, note, true, check_first)
        .await;

    assert_eq!(sent, Ok(()), "held {held}, check_first {check_first}");
    seen(&server).await
}

#[tokio::test]
async fn a_send_that_may_be_a_repeat_takes_the_held_answer_as_its_own_even_with_a_note() {
    let body = json!({"sendResponse": true, "comment": "running late"});
    let posted = [read_of(EVENT), post_of(EVENT, "accept", body)];

    assert_eq!(sent_with_a_note("accepted", true).await, [read_of(EVENT)]);
    assert_eq!(sent_with_a_note("accepted", false).await, posted);
}

#[tokio::test]
async fn a_send_that_may_be_a_repeat_still_posts_an_answer_graph_does_not_hold() {
    let body = json!({"sendResponse": true, "comment": "running late"});

    let seen = sent_with_a_note("notResponded", true).await;

    assert_eq!(seen, [read_of(EVENT), post_of(EVENT, "accept", body)]);
}

#[tokio::test]
async fn a_series_answer_reads_and_posts_to_the_series_master() {
    let server = fake(
        SERIES,
        has("notResponded", Some(true)),
        StatusCode::ACCEPTED,
    )
    .await;
    let series = EventTarget {
        series_remote: Some(SERIES.into()),
        scope: ChangeScope::Series,
        ..target(EVENT)
    };

    let sent = writer_at(&server)
        .respond(&series, Answer::Tentative, None, true, false)
        .await;

    assert_eq!(sent, Ok(()));
    let posted = post_of(SERIES, "tentativelyAccept", json!({"sendResponse": true}));
    assert_eq!(seen(&server).await, [read_of(SERIES), posted]);
}

#[tokio::test]
async fn a_post_that_meets_an_outage_is_sent_once() {
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let server = fake(EVENT, has("notResponded", Some(true)), unavailable).await;

    let sent = writer_at(&server)
        .respond(&target(EVENT), Answer::Accepted, None, true, false)
        .await;

    assert!(
        matches!(sent, Err(ProviderError::Transient { .. })),
        "{sent:?}"
    );
    let posted = post_of(EVENT, "accept", json!({"sendResponse": true}));
    assert_eq!(seen(&server).await, [read_of(EVENT), posted]);
}

#[tokio::test]
async fn an_event_id_graph_would_not_take_in_a_path_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let writer = writer_at(&server);
    for id in ["", "a/b", "../me", "a?b", "a#b"] {
        let sent = writer
            .respond(&target(id), Answer::Accepted, None, true, false)
            .await;
        assert_eq!(sent, Err(ProviderError::permanent(BAD_ID)), "{id:?}");
    }
    let no_series = EventTarget {
        scope: ChangeScope::Series,
        ..target(EVENT)
    };
    let sent = writer
        .respond(&no_series, Answer::Accepted, None, true, false)
        .await;
    assert!(
        matches!(sent, Err(ProviderError::Permanent { .. })),
        "{sent:?}"
    );
    assert_eq!(seen(&server).await, []);
}

#[tokio::test]
async fn an_event_gone_before_the_read_is_not_found_and_nothing_is_posted() {
    for status in [StatusCode::NOT_FOUND, StatusCode::GONE] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({"error": {
                    "code": "ErrorItemNotFound",
                    "message": "The specified object was not found in the store.",
                }})),
            )
            .mount(&server)
            .await;

        let sent = writer_at(&server)
            .respond(&target(EVENT), Answer::Declined, None, true, false)
            .await;

        assert_eq!(sent, Err(ProviderError::NotFound), "{status}");
        assert_eq!(seen(&server).await, [read_of(EVENT)], "{status}");
    }
}

#[tokio::test]
async fn a_post_refused_for_access_names_calendar_consent_and_keeps_the_detail() {
    let server = MockServer::start().await;
    let unanswered = has("notResponded", Some(true));
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(unanswered))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(StatusCode::FORBIDDEN).set_body_json(json!({"error": {
                "code": "ErrorAccessDenied",
                "message": "Access is denied. Check credentials and try again.",
            }})),
        )
        .mount(&server)
        .await;

    let sent = writer_at(&server)
        .respond(&target(EVENT), Answer::Accepted, None, true, false)
        .await;

    let consent = ProviderError::Permanent {
        message: GRAPH_CALENDAR_CONSENT.to_string(),
        detail: Some(
            "ErrorAccessDenied: Access is denied. Check credentials and try again.".to_string(),
        ),
    };
    assert_eq!(sent, Err(consent));
}

#[tokio::test]
async fn an_accepted_invitation_declined_with_no_note_posts_the_decline_without_a_comment() {
    let server = fake(EVENT, has("accepted", Some(true)), StatusCode::ACCEPTED).await;

    let sent = writer_at(&server)
        .respond(&target(EVENT), Answer::Declined, None, true, false)
        .await;

    assert_eq!(sent, Ok(()));
    let posted = post_of(EVENT, "decline", json!({"sendResponse": true}));
    assert_eq!(seen(&server).await, [read_of(EVENT), posted]);
}

#[tokio::test]
async fn a_read_with_no_answer_or_a_null_answer_still_posts_the_answer() {
    let reads = [
        json!({"responseRequested": true}),
        json!({"responseStatus": null, "responseRequested": true}),
    ];
    for read in reads {
        let server = fake(EVENT, read.clone(), StatusCode::ACCEPTED).await;

        let sent = writer_at(&server)
            .respond(&target(EVENT), Answer::Accepted, None, true, false)
            .await;

        assert_eq!(sent, Ok(()), "{read}");
        let posted = post_of(EVENT, "accept", json!({"sendResponse": true}));
        assert_eq!(seen(&server).await, [read_of(EVENT), posted], "{read}");
    }
}

/// A fake whose read of the event `id` finds it gone, and that takes any post.
async fn gone(id: &str) -> MockServer {
    let server = MockServer::start().await;
    let not_found = json!({"error": {
        "code": "ErrorItemNotFound",
        "message": "The specified object was not found in the store.",
    }});
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/events/{id}")))
        .respond_with(ResponseTemplate::new(StatusCode::NOT_FOUND).set_body_json(not_found))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(StatusCode::ACCEPTED))
        .mount(&server)
        .await;
    server
}

/// Microsoft 365 takes a declined meeting off the attendee's calendar, so a decline that may
/// be a repeat and finds the event gone is taken as sent, and nothing is posted.
#[tokio::test]
async fn a_decline_that_may_be_a_repeat_and_finds_the_event_gone_is_taken_as_sent() {
    let server = gone(EVENT).await;

    let sent = writer_at(&server)
        .respond(&target(EVENT), Answer::Declined, None, true, true)
        .await;

    assert_eq!(sent, Ok(()));
    assert_eq!(seen(&server).await, [read_of(EVENT)], "nothing posted");
}

/// Only a decline takes the event off the calendar: another answer that may be a repeat and
/// finds the event gone is not found, and nothing is posted.
#[tokio::test]
async fn another_answer_that_may_be_a_repeat_and_finds_the_event_gone_is_not_found() {
    for answer in [Answer::Accepted, Answer::Tentative] {
        let server = gone(EVENT).await;

        let sent = writer_at(&server)
            .respond(&target(EVENT), answer, None, true, true)
            .await;

        assert_eq!(sent, Err(ProviderError::NotFound), "{answer:?}");
        assert_eq!(seen(&server).await, [read_of(EVENT)], "{answer:?}");
    }
}
