//! The Google Calendar client the factory builds: one that mails an answer to an invitation its
//! calendar does not hold through the account's Gmail, in Gmail's dialect and on Gmail's quota,
//! against a fake of both.

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mail_parser::MessageParser;
use reqwest::StatusCode;
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::manager::ProviderRequest;
use super::providers::google_calendar_for;
use crate::auth::ItemIdCache;
use crate::config::{AccountConfig, Config};
use crate::paths::Paths;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, InvitationOutcome, InvitationSent};
use crate::provider::gcal::fixtures::{invitation, invitation_request};
use crate::provider::gmail::COST_MESSAGE_SEND;
use crate::provider::http::{ApiClient, api_http_client};
use crate::provider::tokens::FixedTokens;
use crate::test_support::sample_account;

/// Where Gmail takes a send, on the fake.
const SEND_PATH: &str = "/gmail/v1/users/me/messages/send";

/// The account `account` against the fake at `root`, its calendar and Gmail both there.
fn request(account: AccountConfig, paths: Paths, root: &str) -> ProviderRequest {
    ProviderRequest {
        paths,
        config: Config::default(),
        account,
        ids: ItemIdCache::default(),
        token_url: Some(format!("{root}/token")),
        gmail_url: Some(format!("{root}/gmail/v1/users/me/")),
        graph_url: Some(format!("{root}/v1.0/")),
        gcal_url: Some(format!("{root}/calendar/v3/")),
        observer: Arc::new(|_| {}),
    }
}

async fn serve(server: &MockServer, verb: &str, at: &str, status: StatusCode, body: Value) {
    Mock::given(method(verb))
        .and(path(at))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

/// The calendar client the factory builds for an account with its calendar on and a sender
/// name, against `server` and its files under `files`; and the Gmail client it was built from.
/// The calendar holds no event for the invitation.
async fn built(server: &MockServer, files: &Path) -> (Arc<dyn CalendarProvider>, ApiClient) {
    let lookup = "/calendar/v3/calendars/primary/events";
    serve(server, "GET", lookup, StatusCode::OK, json!({})).await;
    let account = AccountConfig {
        calendar: true,
        from_name: Some("Dana Reyes".into()),
        ..sample_account()
    };
    let syncing = request(account, Paths::all_in(files), &server.uri());
    let base = Url::parse(&server.uri()).unwrap();
    let mail = ApiClient::new(api_http_client().unwrap(), base, FixedTokens::new(["t"]));
    let calendar = google_calendar_for(&syncing, &mail).unwrap();
    (calendar.expect("its calendar is on"), mail)
}

/// The sends Gmail received.
async fn sends(server: &MockServer) -> Vec<Value> {
    let received = server.received_requests().await.unwrap();
    received
        .iter()
        .filter(|r| r.url.path() == SEND_PATH)
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn a_google_calendar_client_mails_an_answer_through_the_accounts_gmail() {
    let server = MockServer::start().await;
    let sent = json!({"id": "s1", "threadId": "t1"});
    serve(&server, "POST", SEND_PATH, StatusCode::OK, sent).await;
    let tmp = tempfile::tempdir().unwrap();
    let (calendar, mail) = built(&server, tmp.path()).await;
    let reply = invitation();
    let outcome = calendar
        .answer_invitation(&invitation_request(&reply))
        .await;
    let mailed = InvitationOutcome {
        found: None,
        result: Ok(InvitationSent::Emailed),
    };
    assert_eq!(outcome, mailed);
    let body = sends(&server).await.remove(0);
    let raw = URL_SAFE_NO_PAD
        .decode(body["raw"].as_str().unwrap())
        .unwrap();
    let message = MessageParser::default().parse(&raw).unwrap();
    let from = message.from().and_then(|from| from.first()).unwrap();
    assert_eq!(from.address(), Some("me@example.com"));
    assert_eq!(from.name(), Some("Dana Reyes"));
    assert_eq!(
        mail.units_taken(),
        u64::from(COST_MESSAGE_SEND),
        "the send spends Gmail's quota, and the lookup the calendar's own"
    );
}

#[tokio::test]
async fn gmail_refusing_the_factorys_mail_with_409_is_gmails_refusal_and_not_a_conflict() {
    let server = MockServer::start().await;
    let said = json!({"error": {"code": 409, "message": "Gmail says no", "errors": [
        {"reason": "conflict", "message": "Gmail says no"}
    ]}});
    serve(&server, "POST", SEND_PATH, StatusCode::CONFLICT, said).await;
    let tmp = tempfile::tempdir().unwrap();
    let (calendar, _) = built(&server, tmp.path()).await;
    let reply = invitation();
    let outcome = calendar
        .answer_invitation(&invitation_request(&reply))
        .await;
    assert_eq!(outcome.found, None);
    let error = outcome.result.unwrap_err();
    assert_ne!(error, ProviderError::Conflict);
    let words = match &error {
        ProviderError::Permanent { message, .. } => message.as_str(),
        other => panic!("not a refusal: {other:?}"),
    };
    assert_eq!(words, "Gmail refused the request (HTTP 409)");
    assert_eq!(sends(&server).await.len(), 1, "not sent again");
}
