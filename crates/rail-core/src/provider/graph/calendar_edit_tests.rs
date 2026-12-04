//! Making and deleting events through Graph against fake Microsoft Graph: the create's one POST,
//! its key, its answers and refusals, the lookup by create key, and the delete.

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::calendar::GRAPH_CALENDAR_CONSENT;
use super::calendar_body::{MARKER_ID, create_body};
use super::calendar_body_tests::{
    KEY, LOS_ANGELES, TROLL, draft, guests, morning, repeating, timed, wednesday,
};
use super::calendar_tests::{CALENDAR, calendar_at};
use super::fixtures::ROOT;
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventDraft, RepeatEnd, RepeatEvery};
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, Created, EventTarget, KeyLookup};
use crate::provider::http::IMMUTABLE_IDS;

const EVENT: &str = "AAMkADev1=";
const SERIES: &str = "AAMkADser=";
const BAD_ID: &str = "an event id is not one Rail sends to Microsoft 365";
const BAD_CALENDAR: &str = "a calendar id is not one Rail sends to Microsoft 365";
const BAD_KEY: &str = "a create key is not one Rail sends to Microsoft 365";

/// One request as the fake received it: its query decoded, its `Prefer`, and its body as sent.
#[derive(Debug, PartialEq)]
pub(super) struct Seen {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub prefer: String,
    pub body: Vec<u8>,
}

impl Seen {
    pub(super) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// Every request the fake received, in order.
pub(super) async fn seen(server: &MockServer) -> Vec<Seen> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|r| Seen {
            method: r.method.to_string(),
            path: r.url.path().to_string(),
            query: (r.url.query_pairs())
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            prefer: (r.headers.get("Prefer"))
                .map_or(String::new(), |value| value.to_str().unwrap().to_string()),
            body: r.body.clone(),
        })
        .collect()
}

/// The path of the calendar's events, as sent.
pub(super) fn events_at() -> String {
    format!("{ROOT}/me/calendars/{CALENDAR}/events")
}

/// Answer every request with `verb` to `at` with `status` and `body`.
pub(super) async fn answer(server: &MockServer, verb: &str, at: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(at))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

/// A fake that answers the create's POST with `answer`.
async fn posting(answer: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(events_at()))
        .respond_with(answer)
        .mount(&server)
        .await;
    server
}

async fn create(server: &MockServer, planning: &EventDraft) -> Result<Created, ProviderError> {
    calendar_at(server)
        .create(CALENDAR, planning, LOS_ANGELES, KEY)
        .await
}

fn graph_error(code: &str, message: &str) -> Value {
    json!({"error": {"code": code, "message": message}})
}

/// The lookup's filter for `key`.
fn filter(key: &str) -> String {
    format!("singleValueExtendedProperties/Any(ep: ep/id eq '{MARKER_ID}' and ep/value eq '{key}')")
}

fn hits(ids: &[&str]) -> Value {
    let value: Vec<Value> = ids
        .iter()
        .map(|id| json!({"id": id, "type": "singleInstance"}))
        .collect();
    json!({"value": value})
}

#[tokio::test]
async fn a_create_posts_its_body_once_and_returns_the_answer_s_id() {
    let server =
        posting(ResponseTemplate::new(201).set_body_json(json!({"id": "AAMkADnew="}))).await;

    let made = create(&server, &draft(morning())).await;

    assert_eq!(made, Ok(Created::Made(Some("AAMkADnew=".into()))));
    let requests = seen(&server).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("POST", events_at().as_str())
    );
    let expected = create_body(&draft(morning()), LOS_ANGELES, KEY).unwrap();
    assert_eq!(requests[0].json(), expected);
}

#[tokio::test]
async fn the_create_body_carries_the_marker_and_transaction_id_equals_the_create_key() {
    let server =
        posting(ResponseTemplate::new(201).set_body_json(json!({"id": "AAMkADnew="}))).await;

    create(&server, &draft(morning())).await.unwrap();

    let body = seen(&server).await[0].json();
    assert_eq!(body["transactionId"], json!(KEY));
    assert_eq!(
        body["singleValueExtendedProperties"],
        json!([{"id": "String {684bdb6a-63eb-431c-900a-23e32a9991a7} Name RailCreateKey", "value": KEY}])
    );
}

#[tokio::test]
async fn two_builds_of_the_same_row_s_create_body_are_byte_identical() {
    let server =
        posting(ResponseTemplate::new(201).set_body_json(json!({"id": "AAMkADnew="}))).await;
    let mut planning = repeating(
        draft(wednesday()),
        RepeatEvery::Weekly,
        RepeatEnd::Times { count: 4 },
    );
    planning.place = "Room 4".into();
    planning.description = "Bring the numbers".into();
    planning.guests = guests();

    create(&server, &planning).await.unwrap();
    create(&server, &planning).await.unwrap();

    let requests = seen(&server).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
}

#[tokio::test]
async fn the_create_sends_the_immutable_id_preference() {
    let server =
        posting(ResponseTemplate::new(201).set_body_json(json!({"id": "AAMkADnew="}))).await;

    create(&server, &draft(morning())).await.unwrap();

    assert!(seen(&server).await[0].prefer.contains(IMMUTABLE_IDS));
}

#[tokio::test]
async fn the_create_post_goes_out_once_on_a_503() {
    let busy = ResponseTemplate::new(503).set_body_json(graph_error("ServiceUnavailable", "busy"));
    let server = posting(busy).await;

    let made = create(&server, &draft(morning())).await;

    assert!(
        matches!(made, Err(ProviderError::Transient { .. })),
        "{made:?}"
    );
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn a_408_is_transient_after_one_post() {
    let timeout = ResponseTemplate::new(408).set_body_json(graph_error("RequestTimeout", "slow"));
    let server = posting(timeout).await;

    let made = create(&server, &draft(morning())).await;

    assert!(
        matches!(&made, Err(ProviderError::Transient { message, .. })
            if message == "Microsoft 365 is busy or unavailable (HTTP 408)"),
        "{made:?}"
    );
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn an_answer_with_no_usable_id_is_still_made_after_one_post() {
    let answers = [
        ResponseTemplate::new(201).set_body_string("not json"),
        ResponseTemplate::new(201),
        ResponseTemplate::new(201).set_body_json(json!({"subject": "Planning"})),
        ResponseTemplate::new(201).set_body_json(json!({"id": "../me/messages"})),
        ResponseTemplate::new(201).set_body_json(json!({"id": 7})),
    ];
    for answer in answers {
        let server = posting(answer).await;

        let made = create(&server, &draft(morning())).await;

        assert_eq!(made, Ok(Created::Made(None)));
        assert_eq!(seen(&server).await.len(), 1);
    }
}

#[tokio::test]
async fn a_duplicate_transaction_400_is_not_a_refusal() {
    let message = "A transaction with this ID was already processed.";
    let duplicate = graph_error("ErrorDuplicateTransactionId", message);
    let server = posting(ResponseTemplate::new(400).set_body_json(duplicate)).await;

    let made = create(&server, &draft(morning())).await;

    let refusal = ProviderError::Permanent {
        message: "Microsoft 365 refused the request (HTTP 400)".into(),
        detail: Some(format!("ErrorDuplicateTransactionId: {message}")),
    };
    assert_eq!(made, Ok(Created::Taken(refusal)));
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn another_400_stays_a_refusal() {
    let invalid = graph_error("ErrorInvalidRequest", "The request is invalid.");
    let server = posting(ResponseTemplate::new(400).set_body_json(invalid)).await;

    let made = create(&server, &draft(morning())).await;

    assert!(
        matches!(made, Err(ProviderError::Permanent { .. })),
        "{made:?}"
    );
}

#[tokio::test]
async fn zone_refusals_are_permanent_and_send_nothing() {
    let server = MockServer::start().await;
    let calendar = calendar_at(&server);
    let daily = repeating(draft(morning()), RepeatEvery::Daily, RepeatEnd::Never);
    for (planning, zone) in [(draft(wednesday()), TROLL), (daily, TROLL)] {
        let made = calendar.create(CALENDAR, &planning, zone, KEY).await;
        assert!(
            matches!(&made, Err(ProviderError::Permanent { message, detail: None })
            if message.contains("has no Microsoft 365 name")),
            "{made:?}"
        );
    }
    let fold = repeating(
        draft(timed("2026-11-01T08:30:00Z", "2026-11-01T10:00:00Z")),
        RepeatEvery::Weekly,
        RepeatEnd::Never,
    );
    let made = calendar.create(CALENDAR, &fold, LOS_ANGELES, KEY).await;
    assert!(
        matches!(&made, Err(ProviderError::Permanent { message, detail: None })
        if message.contains("happens twice")),
        "{made:?}"
    );
    assert_eq!(seen(&server).await.len(), 0);
}

#[tokio::test]
async fn a_post_refused_for_consent_names_calendar_consent_and_keeps_the_detail() {
    let message = "Access is denied. Check credentials and try again.";
    let denied = graph_error("ErrorAccessDenied", message);
    let server = posting(ResponseTemplate::new(403).set_body_json(denied)).await;

    let made = create(&server, &draft(morning())).await;

    let consent = ProviderError::Permanent {
        message: GRAPH_CALENDAR_CONSENT.to_string(),
        detail: Some(format!("ErrorAccessDenied: {message}")),
    };
    assert_eq!(made, Err(consent));
}

#[tokio::test]
async fn a_calendar_or_event_id_graph_would_not_take_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let calendar = calendar_at(&server);

    let made = calendar
        .create("../me", &draft(morning()), LOS_ANGELES, KEY)
        .await;
    assert_eq!(made, Err(ProviderError::permanent(BAD_CALENDAR)));
    let found = calendar.created("", KEY).await;
    assert_eq!(found, Err(ProviderError::permanent(BAD_CALENDAR)));
    let bad = graph_target("../me/messages", None, ChangeScope::One);
    let deleted = calendar.delete(&bad).await;
    assert_eq!(deleted, Err(ProviderError::permanent(BAD_ID)));
    assert_eq!(seen(&server).await.len(), 0);
}

#[tokio::test]
async fn the_lookup_sends_the_exact_filter_and_returns_the_id() {
    let server = MockServer::start().await;
    answer(
        &server,
        "GET",
        &events_at(),
        200,
        hits(&["AAMkADhit=", "AAMkADtwo="]),
    )
    .await;

    let found = calendar_at(&server).created(CALENDAR, KEY).await;

    assert_eq!(found, Ok(KeyLookup::Live("AAMkADhit=".into())));
    let requests = seen(&server).await;
    assert_eq!(requests.len(), 1);
    let query = vec![
        ("$filter".to_string(), filter(KEY)),
        ("$select".to_string(), "id,seriesMasterId,type".to_string()),
        ("$top".to_string(), "2".to_string()),
    ];
    assert_eq!(
        (requests[0].method.as_str(), &requests[0].query),
        ("GET", &query)
    );
}

#[tokio::test]
async fn the_lookup_sends_the_immutable_id_preference() {
    let server = MockServer::start().await;
    answer(&server, "GET", &events_at(), 200, hits(&["AAMkADhit="])).await;

    calendar_at(&server).created(CALENDAR, KEY).await.unwrap();

    assert!(seen(&server).await[0].prefer.contains(IMMUTABLE_IDS));
}

#[tokio::test]
async fn the_lookup_sends_the_marker_id_constant_byte_for_byte() {
    let server = MockServer::start().await;
    answer(&server, "GET", &events_at(), 200, hits(&["AAMkADhit="])).await;

    calendar_at(&server).created(CALENDAR, KEY).await.unwrap();

    let requests = seen(&server).await;
    let (_, sent) = requests[0]
        .query
        .iter()
        .find(|(name, _)| name == "$filter")
        .unwrap();
    let marker = "String {684bdb6a-63eb-431c-900a-23e32a9991a7} Name RailCreateKey";
    assert_eq!(MARKER_ID, marker);
    assert!(sent.contains(&format!("ep/id eq '{marker}'")), "{sent}");
}

#[tokio::test]
async fn a_miss_on_the_calendar_then_a_hit_on_every_calendar_gives_that_id() {
    let server = MockServer::start().await;
    answer(&server, "GET", &events_at(), 200, hits(&[])).await;
    answer(
        &server,
        "GET",
        &format!("{ROOT}/me/events"),
        200,
        hits(&["AAMkADmoved="]),
    )
    .await;

    let found = calendar_at(&server).created(CALENDAR, KEY).await;

    assert_eq!(found, Ok(KeyLookup::Live("AAMkADmoved=".into())));
    let requests = seen(&server).await;
    let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, [events_at(), format!("{ROOT}/me/events")]);
    assert_eq!(requests[0].query, requests[1].query);
}

#[tokio::test]
async fn a_miss_on_both_is_absent() {
    let server = MockServer::start().await;
    answer(&server, "GET", &events_at(), 200, hits(&[])).await;
    answer(&server, "GET", &format!("{ROOT}/me/events"), 200, hits(&[])).await;

    assert_eq!(
        calendar_at(&server).created(CALENDAR, KEY).await,
        Ok(KeyLookup::Absent)
    );
    assert_eq!(seen(&server).await.len(), 2);
}

#[tokio::test]
async fn a_hit_whose_id_graph_would_not_take_is_refused_not_absent() {
    let server = MockServer::start().await;
    answer(&server, "GET", &events_at(), 200, hits(&["../evil"])).await;

    let found = calendar_at(&server).created(CALENDAR, KEY).await;

    assert_eq!(found, Err(ProviderError::permanent(BAD_ID)));
}

#[tokio::test]
async fn a_lookup_refused_for_consent_names_calendar_consent() {
    let server = MockServer::start().await;
    let denied = graph_error("ErrorAccessDenied", "Access is denied.");
    answer(&server, "GET", &events_at(), 403, denied).await;

    let found = calendar_at(&server).created(CALENDAR, KEY).await;

    assert!(
        matches!(&found, Err(ProviderError::Permanent { message, .. })
        if message == GRAPH_CALENDAR_CONSENT),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_key_outside_the_create_key_alphabet_is_refused_with_no_request() {
    let server = MockServer::start().await;
    let calendar = calendar_at(&server);
    let keys = [
        String::new(),
        "0123456789abcdefghijklmno".into(),
        "0123456789abcdefghijklmnopq".into(),
        "0123456789ABCDEFGHIJKLMNOP".into(),
        "0123456789abcdefghijklmnow".into(),
        "0123456789abcdefghijklmno'".into(),
    ];
    for key in keys {
        let found = calendar.created(CALENDAR, &key).await;
        assert_eq!(found, Err(ProviderError::permanent(BAD_KEY)), "{key:?}");
    }
    assert_eq!(seen(&server).await.len(), 0);
}

fn graph_target(event: &str, series: Option<&str>, scope: ChangeScope) -> EventTarget {
    EventTarget {
        calendar_remote: CALENDAR.into(),
        event_remote: event.into(),
        series_remote: series.map(str::to_string),
        scope,
    }
}

#[tokio::test]
async fn a_delete_deletes_the_addressed_event_and_is_retried_on_a_503() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    answer(
        &server,
        "DELETE",
        &format!("{ROOT}/me/events/{EVENT}"),
        204,
        json!(null),
    )
    .await;

    let lone = graph_target(EVENT, None, ChangeScope::One);
    assert_eq!(calendar_at(&server).delete(&lone).await, Ok(()));

    let requests = seen(&server).await;
    let sent: Vec<(&str, &str)> = requests
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    let at = format!("{ROOT}/me/events/{EVENT}");
    assert_eq!(sent, [("DELETE", at.as_str()), ("DELETE", at.as_str())]);
}

#[tokio::test]
async fn a_series_delete_deletes_the_series_master() {
    let server = MockServer::start().await;
    answer(
        &server,
        "DELETE",
        &format!("{ROOT}/me/events/{SERIES}"),
        204,
        json!(null),
    )
    .await;

    let series = graph_target(EVENT, Some(SERIES), ChangeScope::Series);
    assert_eq!(calendar_at(&server).delete(&series).await, Ok(()));
    assert_eq!(
        seen(&server).await[0].path,
        format!("{ROOT}/me/events/{SERIES}")
    );
}

#[tokio::test]
async fn a_delete_of_an_event_already_gone_is_not_found() {
    for status in [404, 410] {
        let server = MockServer::start().await;
        let gone = graph_error("ErrorItemNotFound", "The specified object was not found.");
        answer(
            &server,
            "DELETE",
            &format!("{ROOT}/me/events/{EVENT}"),
            status,
            gone,
        )
        .await;

        let lone = graph_target(EVENT, None, ChangeScope::One);
        assert_eq!(
            calendar_at(&server).delete(&lone).await,
            Err(ProviderError::NotFound),
            "{status}"
        );
    }
}

#[tokio::test]
async fn a_delete_refused_for_consent_names_calendar_consent() {
    let server = MockServer::start().await;
    let denied = graph_error("ErrorAccessDenied", "Access is denied.");
    answer(
        &server,
        "DELETE",
        &format!("{ROOT}/me/events/{EVENT}"),
        403,
        denied,
    )
    .await;

    let lone = graph_target(EVENT, None, ChangeScope::One);
    let deleted = calendar_at(&server).delete(&lone).await;

    assert!(
        matches!(&deleted, Err(ProviderError::Permanent { message, .. })
        if message == GRAPH_CALENDAR_CONSENT),
        "{deleted:?}"
    );
}
