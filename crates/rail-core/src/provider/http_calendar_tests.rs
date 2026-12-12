//! The calendar's dialects (a changed copy is a conflict, a gone one is not found; Graph's
//! calendar keeps immutable ids), mail's dialects left as they were, and `If-Match`.

use super::*;
use crate::provider::graph::errors::{CONSENT_MESSAGE, on_delta};
use crate::provider::tokens::FixedTokens;
use serde_json::{Value, json};
use wiremock::matchers::{bearer_token, headers, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CONFLICT: StatusCode = StatusCode::CONFLICT;
const GONE: StatusCode = StatusCode::GONE;
const PRECONDITION_FAILED: StatusCode = StatusCode::PRECONDITION_FAILED;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
/// An entity tag as Google sends one, quotes included.
const TAG: &str = "\"3381234567890000\"";

fn client(server: &MockServer, dialect: Dialect) -> ApiClient {
    signed_in(server, dialect, FixedTokens::new(["t"]))
}

fn signed_in(
    server: &MockServer,
    dialect: Dialect,
    tokens: std::sync::Arc<FixedTokens>,
) -> ApiClient {
    let base = Url::parse(&format!("{}/api/", server.uri())).unwrap();
    ApiClient::new(api_http_client().unwrap(), base, tokens)
        .with_policy(RetryPolicy::quick())
        .with_quota(Quota::unlimited())
        .with_dialect(dialect)
}

/// The `If-Match` of each request `server` received, in order (`None`: no such header).
async fn if_matches(server: &MockServer) -> Vec<Option<String>> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|request| {
            let value = request.headers.get("if-match");
            value.map(|value| value.to_str().unwrap().to_string())
        })
        .collect()
}

/// A refusal in the envelope `dialect` reads.
fn envelope(dialect: Dialect, status: StatusCode) -> Value {
    match dialect {
        Dialect::Google | Dialect::GoogleCalendar => json!({"error": {
            "code": status.as_u16(), "message": "Google says no",
            "errors": [{"domain": "global", "reason": "conditionNotMet"}],
        }}),
        Dialect::Graph | Dialect::GraphCalendar => json!({"error": {
            "code": "ErrorIrresolvableConflict", "message": "Graph says no",
        }}),
    }
}

/// What a GET answered with `status` (always) gives in `dialect`, and how many tries it took.
async fn refused(dialect: Dialect, status: StatusCode) -> (ProviderError, usize) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(status).set_body_json(envelope(dialect, status)))
        .mount(&server)
        .await;
    let error = client(&server, dialect)
        .get_json::<Value>("thing", &[], 1)
        .await
        .unwrap_err();
    (error, server.received_requests().await.unwrap().len())
}

#[tokio::test]
async fn each_calendar_dialect_reads_a_changed_copy_as_a_conflict_and_a_gone_one_as_not_found() {
    let rows = [
        (CONFLICT, ProviderError::Conflict),
        (PRECONDITION_FAILED, ProviderError::Conflict),
        (GONE, ProviderError::NotFound),
    ];
    for dialect in [Dialect::GoogleCalendar, Dialect::GraphCalendar] {
        for (status, expected) in rows.clone() {
            let (error, tries) = refused(dialect, status).await;
            assert_eq!(error, expected, "{dialect:?} HTTP {status}");
            assert_eq!(tries, 1, "{dialect:?} HTTP {status} is not retried");
        }
    }
}

#[tokio::test]
async fn mails_dialects_keep_their_refusals_for_409_410_and_412() {
    for status in [CONFLICT, GONE, PRECONDITION_FAILED] {
        let (gmail, _) = refused(Dialect::Google, status).await;
        assert_eq!(
            gmail,
            ProviderError::Permanent {
                message: format!("Gmail refused the request (HTTP {})", status.as_u16()),
                detail: Some("Google says no".to_string()),
            }
        );
        let (graph, _) = refused(Dialect::Graph, status).await;
        assert_eq!(
            graph,
            ProviderError::Permanent {
                message: format!(
                    "Microsoft 365 refused the request (HTTP {})",
                    status.as_u16()
                ),
                detail: Some("ErrorIrresolvableConflict: Graph says no".to_string()),
            }
        );
    }
    let (gone, _) = refused(Dialect::Graph, GONE).await;
    assert_eq!(
        on_delta(gone),
        ProviderError::CursorExpired,
        "a delta still reads mail's 410"
    );
}

#[tokio::test]
async fn the_graph_calendar_dialect_reads_every_other_answer_as_graph_does() {
    assert_eq!(Dialect::GraphCalendar.name(), Dialect::Graph.name());
    let server = MockServer::start().await;
    Mock::given(path("/api/denied"))
        .respond_with(
            ResponseTemplate::new(StatusCode::FORBIDDEN).set_body_json(json!({"error": {
                "code": "ErrorAccessDenied", "message": "Access is denied.",
            }})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/api/missing"))
        .respond_with(ResponseTemplate::new(StatusCode::NOT_FOUND))
        .mount(&server)
        .await;
    Mock::given(path("/api/busy"))
        .respond_with(ResponseTemplate::new(UNAVAILABLE))
        .mount(&server)
        .await;
    Mock::given(path("/api/bad"))
        .respond_with(ResponseTemplate::new(StatusCode::BAD_REQUEST))
        .mount(&server)
        .await;
    let api = client(&server, Dialect::GraphCalendar);
    let get = |thing: &'static str| api.get_json::<Value>(thing, &[], 1);
    assert_eq!(
        get("denied").await.unwrap_err(),
        ProviderError::Permanent {
            message: CONSENT_MESSAGE.to_string(),
            detail: Some("ErrorAccessDenied: Access is denied.".to_string()),
        }
    );
    assert_eq!(get("missing").await.unwrap_err(), ProviderError::NotFound);
    assert_eq!(
        get("busy").await.unwrap_err(),
        ProviderError::Transient {
            message: "Microsoft 365 is busy or unavailable (HTTP 503)".to_string(),
            detail: None,
            retry_after: None,
        }
    );
    assert_eq!(
        get("bad").await.unwrap_err(),
        ProviderError::permanent("Microsoft 365 refused the request (HTTP 400)")
    );
}

#[tokio::test]
async fn a_graph_calendar_request_asks_for_immutable_ids_before_its_own_preferences() {
    let server = MockServer::start().await;
    Mock::given(path("/api/plain"))
        .and(headers("Prefer", vec![IMMUTABLE_IDS]))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/api/zoned"))
        .and(headers(
            "Prefer",
            vec![IMMUTABLE_IDS, "outlook.timezone=\"UTC\""],
        ))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    let api = client(&server, Dialect::GraphCalendar);
    api.get_json::<Value>("plain", &[], 1).await.unwrap();
    api.get_json_with::<Value>("zoned", &[], 1, &["outlook.timezone=\"UTC\""])
        .await
        .unwrap();
}

#[tokio::test]
async fn a_conditional_request_sends_its_tag_and_body_on_every_try() {
    let server = MockServer::start().await;
    Mock::given(bearer_token("tok-1"))
        .respond_with(ResponseTemplate::new(StatusCode::UNAUTHORIZED))
        .mount(&server)
        .await;
    Mock::given(bearer_token("tok-2"))
        .respond_with(ResponseTemplate::new(UNAVAILABLE))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(bearer_token("tok-2"))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(json!({"id": "e1"})))
        .mount(&server)
        .await;
    let tokens = FixedTokens::new(["tok-1", "tok-2"]);
    let api = signed_in(&server, Dialect::GoogleCalendar, tokens);
    let body = json!({"attendees": [{"email": "me@example.com", "self": true}]});
    let patch = reqwest::Method::PATCH;
    let answer = api
        .request_if_match(patch, "events/e1", Some(&body), TAG, 1, true)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&answer).unwrap(),
        json!({"id": "e1"})
    );
    assert_eq!(
        if_matches(&server).await,
        vec![Some(TAG.to_string()); 3],
        "the first try, the try after the refresh, and the retry after the 503"
    );
    for request in server.received_requests().await.unwrap() {
        assert_eq!(request.method.as_str(), "PATCH");
        assert_eq!(request.url.path(), "/api/events/e1");
        assert_eq!(
            serde_json::from_slice::<Value>(&request.body).unwrap(),
            body
        );
    }
}

#[tokio::test]
async fn a_request_with_no_tag_sends_no_if_match() {
    let server = MockServer::start().await;
    Mock::given(path("/api/events/e1"))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(json!({})))
        .mount(&server)
        .await;
    let api = client(&server, Dialect::GoogleCalendar);
    let patch = reqwest::Method::PATCH;
    api.request_bytes(patch, "events/e1", Some(&json!({})), 1, true)
        .await
        .unwrap();
    api.get_json::<Value>("events/e1", &[], 1).await.unwrap();
    api.post_json_bytes("events/e1", None, 1, false)
        .await
        .unwrap();
    assert_eq!(if_matches(&server).await, vec![None, None, None]);
}

#[tokio::test]
async fn a_conditional_request_without_retries_is_tried_once() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(UNAVAILABLE))
        .mount(&server)
        .await;
    let api = client(&server, Dialect::GraphCalendar);
    let post = reqwest::Method::POST;
    let error = api
        .request_if_match(post, "events/e1/accept", None, TAG, 1, false)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ProviderError::Transient { .. }),
        "{error:?}"
    );
    assert_eq!(if_matches(&server).await, vec![Some(TAG.to_string())]);
}

#[tokio::test]
async fn a_tag_that_cannot_be_a_header_is_refused_before_any_request() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(json!({})))
        .mount(&server)
        .await;
    let api = client(&server, Dialect::GoogleCalendar);
    for tag in ["\"line\nbreak\"", "\"nul\0\""] {
        let patch = reqwest::Method::PATCH;
        let result = api
            .request_if_match(patch, "events/e1", None, tag, 1, true)
            .await;
        assert_eq!(
            result,
            Err(ProviderError::permanent(
                "the provider gave this item a version tag Rail cannot send back"
            )),
            "{tag:?}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
