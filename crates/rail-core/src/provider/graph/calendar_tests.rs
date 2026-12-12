//! Calendar reads through Graph against fake Microsoft Graph.

use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::GraphCalendar;
use super::calendar::GRAPH_CALENDAR_CONSENT;
use super::fixtures::{ROOT, api_at};
use crate::calendar::model::{CalendarWindow, RemoteCalendar};
use crate::provider::ProviderError;
use crate::provider::calendar::CalendarProvider;
use crate::provider::http::Dialect;

pub(super) const CALENDAR: &str = "AAMkADcal1=";

pub(super) fn december() -> CalendarWindow {
    CalendarWindow {
        from: "2026-12-01T00:00:00Z".parse().unwrap(),
        to: "2027-01-01T00:00:00Z".parse().unwrap(),
    }
}

pub(super) fn calendar_at(server: &MockServer) -> GraphCalendar {
    GraphCalendar::new(
        api_at(&format!("{}{ROOT}/", server.uri())).with_dialect(Dialect::GraphCalendar),
    )
}

#[tokio::test]
async fn access_denied_on_a_calendar_read_names_calendar_consent_and_keeps_the_detail() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"error": {
            "code": "ErrorAccessDenied",
            "message": "Access is denied. Check credentials and try again.",
        }})))
        .mount(&server)
        .await;
    let calendar = calendar_at(&server);
    let consent = ProviderError::Permanent {
        message: GRAPH_CALENDAR_CONSENT.to_string(),
        detail: Some(
            "ErrorAccessDenied: Access is denied. Check credentials and try again.".to_string(),
        ),
    };
    assert_eq!(calendar.calendars().await, Err(consent.clone()));
    assert_eq!(calendar.events(CALENDAR, december()).await, Err(consent));
    let paths: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(
        paths,
        [
            format!("{ROOT}/me/calendars"),
            format!("{ROOT}/me/calendars/{CALENDAR}/calendarView"),
        ]
    );
}

#[tokio::test]
async fn another_403_keeps_graphs_own_words() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/calendars")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"error": {
            "code": "ErrorItemNotFound",
            "message": "The specified object was not found in the store.",
        }})))
        .mount(&server)
        .await;
    let error = calendar_at(&server).calendars().await.unwrap_err();
    assert_eq!(
        error,
        ProviderError::Permanent {
            message: "Microsoft 365 refused the request (HTTP 403)".to_string(),
            detail: Some(
                "ErrorItemNotFound: The specified object was not found in the store.".to_string()
            ),
        }
    );
}

const CALENDAR_FIELDS: &str =
    "id,name,hexColor,isDefaultCalendar,canEdit,canShare,allowedOnlineMeetingProviders";

pub(super) fn graph_calendar(id: &str, name: &str, default: bool, can_share: bool) -> Value {
    json!({
        "id": id,
        "name": name,
        "hexColor": "",
        "isDefaultCalendar": default,
        "canEdit": can_share,
        "canShare": can_share,
    })
}

/// The calendar list in two pages: `first` linking to `$skip=1`, then `second` with `next`.
async fn mount_two_pages(server: &MockServer, first: Value, second: Value, next: Option<String>) {
    let calendars = format!("{ROOT}/me/calendars");
    Mock::given(method("GET"))
        .and(path(calendars.clone()))
        .and(query_param_is_missing("$skip"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": first,
            "@odata.nextLink": format!("{}{calendars}?$skip=1", server.uri()),
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(calendars))
        .and(query_param("$skip", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": second,
            "@odata.nextLink": next,
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn the_default_calendar_and_ones_the_user_can_share_are_kept() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/calendars")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "AAMkdefault=", "name": "Calendar", "hexColor": "#FF8C00",
             "isDefaultCalendar": true, "canEdit": true, "canShare": true},
            {"id": "AAMkmade=", "name": "Projects", "hexColor": "",
             "isDefaultCalendar": false, "canEdit": true, "canShare": true},
            {"id": "AAMkshared=", "name": "Boss", "hexColor": "#000000",
             "isDefaultCalendar": false, "canEdit": true, "canShare": false},
            {"id": "AAMkodd=", "name": "Odd", "hexColor": "orange",
             "isDefaultCalendar": false, "canEdit": false, "canShare": true},
        ]})))
        .mount(&server)
        .await;
    let calendars = calendar_at(&server).calendars().await.unwrap();
    let kept = |remote_id: &str, name: &str, can_write: bool| RemoteCalendar {
        remote_id: remote_id.to_string(),
        name: name.to_string(),
        color: None,
        is_primary: false,
        can_write,
        can_meet: false,
        selected: true,
        time_zone: None,
    };
    let default = RemoteCalendar {
        color: Some("#FF8C00".to_string()),
        is_primary: true,
        ..kept("AAMkdefault=", "Calendar", true)
    };
    assert_eq!(
        calendars,
        [
            default,
            kept("AAMkmade=", "Projects", true),
            kept("AAMkodd=", "Odd", false),
        ]
    );
    let requests = server.received_requests().await.unwrap();
    let select: Vec<String> = requests[0]
        .url
        .query_pairs()
        .filter(|(key, _)| key == "$select")
        .map(|(_, value)| value.into_owned())
        .collect();
    assert_eq!(select, [CALENDAR_FIELDS]);
}

#[tokio::test]
async fn a_calendar_can_meet_when_its_meeting_providers_hold_teams() {
    let server = MockServer::start().await;
    let offering = |id: &str, providers: Value| {
        let mut calendar = graph_calendar(id, "Work", false, true);
        calendar["allowedOnlineMeetingProviders"] = providers;
        calendar
    };
    let calendars = json!([
        offering("AAMkteams=", json!(["unknown", "teamsForBusiness"])),
        offering("AAMkskype=", json!(["skypeForConsumer"])),
        graph_calendar("AAMknone=", "Work", false, true),
    ]);
    mount_two_pages(&server, calendars, json!([]), None).await;
    let listed = calendar_at(&server).calendars().await.unwrap();
    let can_meet: Vec<bool> = listed.iter().map(|c| c.can_meet).collect();
    assert_eq!(can_meet, [true, false, false]);
}

#[tokio::test]
async fn two_calendar_pages_are_joined_through_the_next_link() {
    let server = MockServer::start().await;
    mount_two_pages(
        &server,
        json!([graph_calendar("AAMkone=", "One", true, true)]),
        json!([graph_calendar("AAMktwo=", "Two", false, true)]),
        None,
    )
    .await;
    let calendars = calendar_at(&server).calendars().await.unwrap();
    let ids: Vec<&str> = calendars.iter().map(|c| c.remote_id.as_str()).collect();
    assert_eq!(ids, ["AAMkone=", "AAMktwo="]);
}

#[tokio::test]
async fn a_repeated_next_link_fails_the_whole_list() {
    let server = MockServer::start().await;
    let again = format!("{}{ROOT}/me/calendars?$skip=1", server.uri());
    mount_two_pages(
        &server,
        json!([graph_calendar("AAMkone=", "One", true, true)]),
        json!([graph_calendar("AAMktwo=", "Two", false, true)]),
        Some(again),
    )
    .await;
    let read = calendar_at(&server).calendars().await;
    assert!(
        matches!(read, Err(ProviderError::Permanent { .. })),
        "{read:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_failed_second_page_fails_the_whole_list() {
    let server = MockServer::start().await;
    let calendars = format!("{ROOT}/me/calendars");
    Mock::given(method("GET"))
        .and(path(calendars.clone()))
        .and(query_param_is_missing("$skip"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": [graph_calendar("AAMkone=", "One", true, true)],
            "@odata.nextLink": format!("{}{calendars}?$skip=1", server.uri()),
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(calendars))
        .and(query_param("$skip", "1"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let read = calendar_at(&server).calendars().await;
    assert!(
        matches!(read, Err(ProviderError::Transient { .. })),
        "{read:?}"
    );
}
