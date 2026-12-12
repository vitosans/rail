//! A sibling client (`ApiClient::sibling`): what it shares with its parent and what it keeps
//! its own.

use super::*;
use crate::provider::tokens::FixedTokens;
use std::sync::Mutex;
use wiremock::matchers::{bearer_token, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true}))
}

fn base(server: &MockServer, root: &str) -> Url {
    Url::parse(&format!("{}/{root}/", server.uri())).unwrap()
}

/// The mail client of an account whose tokens are `tokens`, under `/gmail/`.
fn mail(server: &MockServer, tokens: Arc<FixedTokens>) -> ApiClient {
    ApiClient::new(api_http_client().unwrap(), base(server, "gmail"), tokens)
        .with_policy(RetryPolicy::quick())
        .with_quota(Quota::unlimited())
}

async fn get(api: &ApiClient) -> Result<serde_json::Value, ProviderError> {
    api.get_json("thing", &[], 1).await
}

#[tokio::test]
async fn a_token_refused_on_both_clients_is_refreshed_once() {
    let server = MockServer::start().await;
    // The refusal comes late, so both requests go out with the old token before either sees it.
    Mock::given(bearer_token("old"))
        .respond_with(ResponseTemplate::new(401).set_delay(Duration::from_millis(100)))
        .mount(&server)
        .await;
    Mock::given(bearer_token("new"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let tokens = FixedTokens::new(["old", "new"]);
    let parent = mail(&server, tokens.clone());
    let calendar = parent.sibling(
        base(&server, "calendar"),
        Dialect::GoogleCalendar,
        SiblingQuota::Own(Quota::unlimited()),
    );
    let (mail_answer, calendar_answer) = tokio::join!(get(&parent), get(&calendar));
    assert!(mail_answer.is_ok() && calendar_answer.is_ok());
    assert_eq!(tokens.refreshes(), 1, "one refresh for the account");
}

#[tokio::test]
async fn a_graph_sibling_waits_for_the_parents_four_permits() {
    let server = MockServer::start().await;
    let parent = mail(&server, FixedTokens::new(["t"]))
        .with_dialect(Dialect::Graph)
        .with_concurrency(4);
    let calendar = parent.sibling(
        base(&server, "calendar"),
        Dialect::Graph,
        SiblingQuota::Shared,
    );
    let held: Vec<_> = futures_util::future::join_all((0..4).map(|_| parent.permit(1)))
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    let fifth = tokio::time::timeout(Duration::from_millis(50), calendar.permit(1)).await;
    assert!(fifth.is_err(), "the sibling waits on the parent's limiter");
    drop(held);
    let freed = tokio::time::timeout(Duration::from_secs(1), calendar.permit(1)).await;
    assert!(
        matches!(freed, Ok(Ok(Some(_)))),
        "a freed permit serves the sibling"
    );
}

#[tokio::test]
async fn a_shared_quota_is_spent_by_both_and_an_own_one_by_the_sibling_alone() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let parent = mail(&server, FixedTokens::new(["t"]));
    let shared = parent.sibling(
        base(&server, "shared"),
        Dialect::Graph,
        SiblingQuota::Shared,
    );
    let own = parent.sibling(
        base(&server, "own"),
        Dialect::GoogleCalendar,
        SiblingQuota::Own(Quota::unlimited()),
    );
    get(&shared).await.unwrap();
    assert_eq!(
        parent.units_taken(),
        1,
        "the shared sibling spent the parent's"
    );
    get(&own).await.unwrap();
    assert_eq!(parent.units_taken(), 1, "the own sibling did not");
    assert_eq!(own.units_taken(), 1);
}

#[tokio::test]
async fn each_client_names_a_refusal_in_its_own_dialect() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": {"code": 403, "message": "no",
                      "errors": [{"domain": "global", "reason": "forbidden"}]}
        })))
        .mount(&server)
        .await;
    let parent = mail(&server, FixedTokens::new(["t"]));
    let calendar = parent.sibling(
        base(&server, "calendar"),
        Dialect::GoogleCalendar,
        SiblingQuota::Own(Quota::unlimited()),
    );
    let words = |error: ProviderError| match error {
        ProviderError::Permanent { message, .. } => message,
        other => panic!("not a refusal: {other:?}"),
    };
    assert_eq!(
        words(get(&parent).await.unwrap_err()),
        "Gmail refused the request (HTTP 403)"
    );
    assert_eq!(
        words(get(&calendar).await.unwrap_err()),
        "Google Calendar refused the request (HTTP 403)"
    );
}

#[tokio::test]
async fn the_siblings_retries_never_reach_the_parents_observer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ok())
        .mount(&server)
        .await;
    let waits = Arc::new(Mutex::new(Vec::new()));
    let seen = waits.clone();
    let parent = mail(&server, FixedTokens::new(["t"]))
        .with_observer(Arc::new(move |wait| seen.lock().unwrap().push(wait)));
    let calendar = parent.sibling(
        base(&server, "calendar"),
        Dialect::GoogleCalendar,
        SiblingQuota::Own(Quota::unlimited()),
    );
    get(&calendar).await.unwrap();
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "retried"
    );
    assert!(
        waits.lock().unwrap().is_empty(),
        "the mail's status saw none"
    );
}
