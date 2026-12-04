//! Answering an invitation in mail through fake Microsoft Graph: the event the message expands
//! to, the event the invitation named when Graph gives none, and the refusal when neither is
//! known.

use reqwest::StatusCode;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::GraphCalendar;
use super::calendar_tests::CALENDAR;
use super::fixtures::{ROOT, api_at};
use crate::calendar::change::InvitationReply;
use crate::calendar::model::Answer;
use crate::error::ErrorClass;
use crate::provider::ProviderError;
use crate::provider::calendar::{
    CalendarProvider, InvitationOutcome, InvitationRequest, InvitationSent,
};
use crate::provider::http::Dialect;

const MESSAGE: &str = "AAMkADmsg1=";
const EVENT: &str = "AAMkADev1=";
const NAMED: &str = "AAMkADnamed=";
/// Rail's words for an id it does not send to Microsoft 365.
const BAD_ID: &str = "an id is not one Rail sends to Microsoft 365";
const NOT_ON_CALENDAR: &str = "Microsoft 365 did not put this invitation on your calendar, so Rail cannot answer it. An administrator may have turned that off; answer it in Outlook.";

fn writer_at(server: &MockServer) -> GraphCalendar {
    let api = api_at(&format!("{}{ROOT}/", server.uri()));
    GraphCalendar::new(api.with_dialect(Dialect::GraphCalendar))
}

/// An invitation in the message `MESSAGE` that named the event `named` when it was read.
fn invitation(named: Option<&str>) -> InvitationReply {
    InvitationReply {
        message_remote: MESSAGE.into(),
        thread_remote: None,
        invitation_id: None,
        uid: None,
        sequence: 0,
        recurrence_id: None,
        organizer: Some("boss@example.org".into()),
        attendee: Some("me@example.com".into()),
        summary: Some("Planning".into()),
        event_remote: named.map(str::to_string),
        reply_id: "<reply-1@example.com>".into(),
    }
}

/// `answer` to `reply` from the calendar `CALENDAR`, `check_first` as given.
fn request(reply: &InvitationReply, answer: Answer, check_first: bool) -> InvitationRequest<'_> {
    InvitationRequest {
        calendar_remote: CALENDAR,
        reply,
        label: "Planning",
        starts_at: None,
        start_date: None,
        answer,
        comment: None,
        notify: true,
        check_first,
    }
}

/// The message read answered with `status` and `body`.
async fn serve_message(server: &MockServer, status: StatusCode, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/messages/{MESSAGE}")))
        .and(query_param("$expand", "microsoft.graph.eventMessage/event"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

/// The event `id`, not yet answered, and every post taken.
async fn serve_answerable(server: &MockServer, id: &str) {
    let held = json!({"id": id, "responseStatus": {"response": "notResponded"}});
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/events/{id}")))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(held))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(StatusCode::ACCEPTED))
        .mount(server)
        .await;
}

/// The event `EVENT`, not yet answered, whose `action` is taken only with `body`.
async fn serve_action_taking(server: &MockServer, action: &str, body: Value) {
    let held = json!({"id": EVENT, "responseStatus": {"response": "notResponded"}});
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/events/{EVENT}")))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(held))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{ROOT}/me/events/{EVENT}/{action}")))
        .and(body_json(body))
        .respond_with(ResponseTemplate::new(StatusCode::ACCEPTED))
        .mount(server)
        .await;
}

/// Each request as `METHOD path`, in order.
async fn requests(server: &MockServer) -> Vec<String> {
    let received = server.received_requests().await.unwrap();
    received
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}

fn through(id: &str) -> InvitationOutcome {
    InvitationOutcome {
        found: Some(id.into()),
        result: Ok(InvitationSent::Calendar {
            event_remote: id.into(),
        }),
    }
}

#[tokio::test]
async fn the_event_the_message_expands_to_is_answered() {
    let server = MockServer::start().await;
    let expanded = json!({"id": MESSAGE, "event": {"id": EVENT}});
    serve_message(&server, StatusCode::OK, expanded).await;
    serve_answerable(&server, EVENT).await;
    let reply = invitation(Some(NAMED));
    let outcome = writer_at(&server)
        .answer_invitation(&request(&reply, Answer::Accepted, false))
        .await;
    assert_eq!(outcome, through(EVENT));
    let seen = [
        format!("GET {ROOT}/me/messages/{MESSAGE}"),
        format!("GET {ROOT}/me/events/{EVENT}"),
        format!("POST {ROOT}/me/events/{EVENT}/accept"),
    ];
    assert_eq!(requests(&server).await, seen);
}

#[tokio::test]
async fn without_an_event_from_graph_the_one_the_invitation_named_is_answered() {
    let answers = [
        (StatusCode::OK, json!({"id": MESSAGE, "event": null})),
        (StatusCode::OK, json!({"id": MESSAGE})),
        (
            StatusCode::OK,
            json!({"id": "AAMkADother=", "event": {"id": EVENT}}),
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"error": {"code": "ErrorItemNotFound"}}),
        ),
    ];
    for (status, body) in answers {
        let server = MockServer::start().await;
        serve_message(&server, status, body.clone()).await;
        serve_answerable(&server, NAMED).await;
        let reply = invitation(Some(NAMED));
        let outcome = writer_at(&server)
            .answer_invitation(&request(&reply, Answer::Accepted, false))
            .await;
        assert_eq!(outcome, through(NAMED), "{status} {body}");
    }
}

#[tokio::test]
async fn without_an_event_from_graph_or_the_invitation_the_answer_is_refused() {
    let server = MockServer::start().await;
    serve_message(
        &server,
        StatusCode::OK,
        json!({"id": MESSAGE, "event": null}),
    )
    .await;
    let reply = invitation(None);
    let outcome = writer_at(&server)
        .answer_invitation(&request(&reply, Answer::Accepted, false))
        .await;
    let refused = InvitationOutcome {
        found: None,
        result: Err(ProviderError::permanent(NOT_ON_CALENDAR)),
    };
    assert_eq!(outcome, refused);
    assert_eq!(requests(&server).await.len(), 1, "only the message read");
}

#[tokio::test]
async fn a_repeat_is_answered_as_a_repeat() {
    let server = MockServer::start().await;
    let expanded = json!({"id": MESSAGE, "event": {"id": EVENT}});
    serve_message(&server, StatusCode::OK, expanded).await;
    let reply = invitation(None);
    let first = writer_at(&server)
        .answer_invitation(&request(&reply, Answer::Declined, false))
        .await;
    assert_eq!(first.result, Err(ProviderError::NotFound));
    let repeat = writer_at(&server)
        .answer_invitation(&request(&reply, Answer::Declined, true))
        .await;
    assert_eq!(
        repeat,
        through(EVENT),
        "a declined event gone is taken as sent"
    );
}

#[tokio::test]
async fn the_event_found_is_returned_when_its_answer_fails_for_now() {
    let server = MockServer::start().await;
    let expanded = json!({"id": MESSAGE, "event": {"id": EVENT}});
    serve_message(&server, StatusCode::OK, expanded).await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/events/{EVENT}")))
        .respond_with(ResponseTemplate::new(StatusCode::SERVICE_UNAVAILABLE))
        .mount(&server)
        .await;
    let reply = invitation(None);
    let outcome = writer_at(&server)
        .answer_invitation(&request(&reply, Answer::Accepted, false))
        .await;
    assert_eq!(outcome.found.as_deref(), Some(EVENT));
    let error = outcome.result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Transient, "{error:?}");
}

#[test]
fn the_calendar_docs_carry_the_words_an_invitation_off_the_calendar_is_refused_with() {
    let docs = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/calendar.md"
    ))
    .expect("docs/calendar.md at the workspace root");
    assert!(
        docs.contains(NOT_ON_CALENDAR),
        "docs/calendar.md lacks `{NOT_ON_CALENDAR}`"
    );
}

#[tokio::test]
async fn a_message_id_rail_does_not_send_is_refused_before_any_request() {
    for named in [None, Some(NAMED)] {
        let server = MockServer::start().await;
        serve_answerable(&server, NAMED).await;
        let reply = InvitationReply {
            message_remote: "a/b?c".into(),
            ..invitation(named)
        };
        let outcome = writer_at(&server)
            .answer_invitation(&request(&reply, Answer::Accepted, false))
            .await;
        let refused = InvitationOutcome {
            found: None,
            result: Err(ProviderError::permanent(BAD_ID)),
        };
        assert_eq!(outcome, refused, "{named:?}");
        assert!(requests(&server).await.is_empty(), "{named:?}");
    }
}

#[tokio::test]
async fn an_expanded_event_id_rail_does_not_send_gives_way_to_the_one_the_invitation_named() {
    let server = MockServer::start().await;
    let expanded = json!({"id": MESSAGE, "event": {"id": "bad/id"}});
    serve_message(&server, StatusCode::OK, expanded).await;
    serve_answerable(&server, NAMED).await;
    let reply = invitation(Some(NAMED));
    let outcome = writer_at(&server)
        .answer_invitation(&request(&reply, Answer::Accepted, false))
        .await;
    assert_eq!(outcome, through(NAMED));
    let seen = requests(&server).await;
    assert!(!seen.iter().any(|r| r.contains("bad/id")), "{seen:?}");
}

#[tokio::test]
async fn a_tentative_answer_with_a_note_posts_both_and_a_response_only_when_asked() {
    for notify in [true, false] {
        let server = MockServer::start().await;
        let expanded = json!({"id": MESSAGE, "event": {"id": EVENT}});
        serve_message(&server, StatusCode::OK, expanded).await;
        let body = json!({"sendResponse": notify, "comment": "see you"});
        serve_action_taking(&server, "tentativelyAccept", body).await;
        let reply = invitation(None);
        let asked = InvitationRequest {
            comment: Some("see you"),
            notify,
            ..request(&reply, Answer::Tentative, false)
        };
        let outcome = writer_at(&server).answer_invitation(&asked).await;
        assert_eq!(outcome, through(EVENT), "notify {notify}");
    }
}
