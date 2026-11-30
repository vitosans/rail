//! Fake Google Calendar: JSON in the shapes of the Calendar API v3 reference, with fake data,
//! served by wiremock under `/calendar/v3/`.

use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::GoogleCalendar;
use crate::calendar::model::CalendarWindow;
use crate::provider::http::{ApiClient, Dialect, Quota, RetryPolicy, api_http_client};
use crate::provider::tokens::FixedTokens;

pub(crate) const API_PATH: &str = "/calendar/v3";

pub(crate) struct Gcal {
    pub server: MockServer,
}

impl Gcal {
    pub(crate) async fn start() -> Self {
        Self {
            server: MockServer::start().await,
        }
    }

    pub(crate) fn base(&self) -> String {
        format!("{}{API_PATH}/", self.server.uri())
    }

    pub(crate) fn provider(&self) -> GoogleCalendar {
        GoogleCalendar::new(self.api(Dialect::GoogleCalendar))
    }

    /// A client for the fake in `dialect`: quick retries, no quota.
    pub(crate) fn api(&self, dialect: Dialect) -> ApiClient {
        ApiClient::new(
            api_http_client().unwrap(),
            Url::parse(&self.base()).unwrap(),
            FixedTokens::new(["test-access"]),
        )
        .with_policy(RetryPolicy::quick())
        .with_quota(Quota::unlimited())
        .with_dialect(dialect)
    }

    /// Serve `items` as the one page of the calendar list.
    pub(crate) async fn mount_calendars(&self, items: Value) {
        Mock::given(method("GET"))
            .and(path(format!("{API_PATH}/users/me/calendarList")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "kind": "calendar#calendarList",
                "items": items,
            })))
            .mount(&self.server)
            .await;
    }

    /// Serve the calendar list as two pages: `first` with the token `p2`, then `second`
    /// (whose own next token is `then`).
    pub(crate) async fn mount_list_pages(&self, first: Value, second: Value, then: Option<&str>) {
        let list = format!("{API_PATH}/users/me/calendarList");
        Mock::given(method("GET"))
            .and(path(list.clone()))
            .and(query_param_is_missing("pageToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "kind": "calendar#calendarList",
                "nextPageToken": "p2",
                "items": first,
            })))
            .mount(&self.server)
            .await;
        Mock::given(method("GET"))
            .and(path(list))
            .and(query_param("pageToken", "p2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "kind": "calendar#calendarList",
                "nextPageToken": then,
                "items": second,
            })))
            .mount(&self.server)
            .await;
    }

    /// Serve a calendar list that never ends: page `n` points to page `n + 1`.
    pub(crate) async fn mount_endless_list(&self) {
        Mock::given(method("GET"))
            .and(path(format!("{API_PATH}/users/me/calendarList")))
            .respond_with(Endless)
            .mount(&self.server)
            .await;
    }

    /// The query of every request the fake has received.
    pub(crate) async fn queries(&self) -> Vec<String> {
        let requests = self.server.received_requests().await.unwrap();
        requests
            .iter()
            .map(|r| r.url.query().unwrap_or_default().to_string())
            .collect()
    }

    /// Answer the next `times` calendar-list requests (all of them with `None`) with `status`
    /// and `body`, ahead of any list mounted after it.
    pub(crate) async fn refuse_list(&self, status: u16, body: Value, times: Option<u64>) {
        let refusal = Mock::given(method("GET"))
            .and(path(format!("{API_PATH}/users/me/calendarList")))
            .respond_with(ResponseTemplate::new(status).set_body_json(body));
        match times {
            Some(n) => refusal.up_to_n_times(n).mount(&self.server).await,
            None => refusal.mount(&self.server).await,
        }
    }

    /// Serve `calendar`'s events as two pages: `first` with the token `e2`, then `second`.
    pub(crate) async fn mount_event_pages(&self, calendar: &str, first: Value, second: Value) {
        let events = format!("{API_PATH}/calendars/{calendar}/events");
        Mock::given(method("GET"))
            .and(path(events.clone()))
            .and(query_param_is_missing("pageToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "timeZone": "UTC",
                "nextPageToken": "e2",
                "items": first,
            })))
            .mount(&self.server)
            .await;
        Mock::given(method("GET"))
            .and(path(events))
            .and(query_param("pageToken", "e2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "timeZone": "UTC",
                "items": second,
            })))
            .mount(&self.server)
            .await;
    }

    /// The path of every request the fake has received, as sent (percent-encoded).
    pub(crate) async fn paths(&self) -> Vec<String> {
        let requests = self.server.received_requests().await.unwrap();
        requests.iter().map(|r| r.url.path().to_string()).collect()
    }

    /// How many requests the fake has received.
    pub(crate) async fn requests(&self) -> usize {
        self.server.received_requests().await.unwrap().len()
    }

    /// Serve `items` as the one page of `calendar`'s events (`calendar` as it appears in the
    /// request path, encoded).
    pub(crate) async fn mount_events(&self, calendar: &str, items: Value) {
        Mock::given(method("GET"))
            .and(path(format!("{API_PATH}/calendars/{calendar}/events")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "kind": "calendar#events",
                "timeZone": "UTC",
                "items": items,
            })))
            .mount(&self.server)
            .await;
    }
}

/// Pages that each name a next one.
struct Endless;

impl Respond for Endless {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let page: u32 = request
            .url
            .query_pairs()
            .find(|(key, _)| key == "pageToken")
            .and_then(|(_, token)| token.parse().ok())
            .unwrap_or(0);
        ResponseTemplate::new(200).set_body_json(json!({
            "kind": "calendar#calendarList",
            "nextPageToken": (page + 1).to_string(),
            "items": [owned(&format!("c{page}@group.calendar.google.com"), "Page")],
        }))
    }
}

/// A calendar the user owns.
pub(crate) fn owned(id: &str, summary: &str) -> Value {
    json!({
        "kind": "calendar#calendarListEntry",
        "id": id,
        "summary": summary,
        "accessRole": "owner",
    })
}

/// The window the tests read: December 2026, in UTC.
pub(crate) fn december() -> CalendarWindow {
    CalendarWindow {
        from: "2026-12-01T00:00:00Z".parse().unwrap(),
        to: "2027-01-01T00:00:00Z".parse().unwrap(),
    }
}

/// Google's error envelope with `reason` in `errors[]`, the Calendar API's own shape.
pub(crate) fn errors_shape(status: u16, reason: &str, message: &str) -> Value {
    json!({"error": {
        "code": status,
        "message": message,
        "errors": [{"domain": "global", "reason": reason, "message": message}],
    }})
}

/// Google's error envelope with `reason` in `details[]` (AIP-193's `ErrorInfo`).
pub(crate) fn details_shape(status: u16, reason: &str, message: &str) -> Value {
    json!({"error": {
        "code": status,
        "message": message,
        "status": "PERMISSION_DENIED",
        "details": [{
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            "reason": reason,
            "domain": "googleapis.com",
        }],
    }})
}

/// A one-hour timed event on 2 December 2026 at 09:00 in UTC-08:00.
pub(crate) fn timed_event(id: &str) -> Value {
    json!({
        "kind": "calendar#event",
        "id": id,
        "etag": format!("\"etag-{id}\""),
        "status": "confirmed",
        "summary": format!("summary {id}"),
        "start": {"dateTime": "2026-12-02T09:00:00-08:00"},
        "end": {"dateTime": "2026-12-02T10:00:00-08:00"},
    })
}

/// `event` with `fields` set over its own.
pub(crate) fn with(mut event: Value, fields: Value) -> Value {
    let Value::Object(fields) = fields else {
        panic!("the fields to set are not a JSON object: {fields}");
    };
    for (key, value) in fields {
        event[key] = value;
    }
    event
}
