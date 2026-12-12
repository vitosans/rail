//! Event reads through Graph's calendar view against fake Microsoft Graph.

use reqwest::StatusCode;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::calendar_tests::{CALENDAR, calendar_at, december, graph_calendar};
use super::fixtures::ROOT;
use crate::calendar::model::{Attendee, EventStatus, EventTime, RemoteEvent, Response, Role};
use crate::provider::ProviderError;
use crate::provider::calendar::CalendarProvider;
use crate::provider::gcal::fixtures::with;
use crate::test_support::logged;

const EVENT_FIELDS: &str = "id,seriesMasterId,iCalUId,subject,location,body,isAllDay,start,end,originalStartTimeZone,isCancelled,isOrganizer,responseStatus,organizer,attendees,onlineMeeting";
/// The `Prefer` header of every page of a view.
const VIEW_PREFER: &str =
    "IdType=\"ImmutableId\", outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"";
const PACIFIC: &str = "Pacific Standard Time";

fn view_path() -> String {
    format!("{ROOT}/me/calendars/{CALENDAR}/calendarView")
}

/// A timed event of a view in Graph's shape under the UTC header, accepted by the account.
pub(super) fn graph_event(id: &str) -> Value {
    json!({
        "@odata.etag": "W/\"DwAAABYAAAA\"",
        "id": id,
        "seriesMasterId": null,
        "iCalUId": "040000008200E00074C5B7101A82E008",
        "subject": "Planning",
        "location": {"displayName": "Room 4"},
        "body": {"contentType": "text", "content": "Agenda\n- budget"},
        "isAllDay": false,
        "start": {"dateTime": "2026-12-03T17:00:00.0000000", "timeZone": "UTC"},
        "end": {"dateTime": "2026-12-03T17:30:00.0000000", "timeZone": "UTC"},
        "originalStartTimeZone": "UTC",
        "isCancelled": false,
        "isOrganizer": false,
        "responseStatus": {"response": "accepted", "time": "2026-11-20T10:00:00Z"},
        "organizer": {"emailAddress": {"name": "Ada Lovelace", "address": "Ada@Example.com"}},
        "attendees": [],
        "onlineMeeting": null,
    })
}

/// An all-day event with its ends as Graph sent them under the UTC header.
fn all_day_event(id: &str, start: &str, end: &str, zone: Value) -> Value {
    let mut fields = json!({
        "isAllDay": true,
        "start": {"dateTime": start, "timeZone": "UTC"},
        "end": {"dateTime": end, "timeZone": "UTC"},
    });
    fields["originalStartTimeZone"] = zone;
    with(graph_event(id), fields)
}

/// A Pacific all-day event, the 24th to the 26th, that the UTC header moved to 08:00 UTC.
pub(super) fn moved_event(id: &str, zone: Value) -> Value {
    all_day_event(
        id,
        "2026-12-24T08:00:00.0000000",
        "2026-12-26T08:00:00.0000000",
        zone,
    )
}

/// `graph_event`'s time with `zone`.
fn planning_time(zone: Option<&str>) -> EventTime {
    EventTime::Timed {
        start: "2026-12-03T17:00:00Z".parse().unwrap(),
        end: "2026-12-03T17:30:00Z".parse().unwrap(),
        zone: zone.map(str::to_string),
    }
}

/// `graph_event(id)` as Rail keeps it.
fn expected_event(id: &str) -> RemoteEvent {
    RemoteEvent {
        remote_id: id.to_string(),
        series_remote: None,
        ical_uid: Some("040000008200E00074C5B7101A82E008".to_string()),
        etag: Some("W/\"DwAAABYAAAA\"".to_string()),
        summary: "Planning".to_string(),
        location: Some("Room 4".to_string()),
        body: Some("Agenda\n- budget".to_string()),
        time: planning_time(Some("UTC")),
        status: EventStatus::Confirmed,
        my_response: Response::Accepted,
        organizer_name: Some("Ada Lovelace".to_string()),
        organizer_address: Some("ada@example.com".to_string()),
        join_url: None,
        attendees: Vec::new(),
    }
}

fn christmas() -> EventTime {
    EventTime::AllDay {
        start: "2026-12-24".parse().unwrap(),
        end: "2026-12-26".parse().unwrap(),
    }
}

/// Serve `events` as the one page of the view of `CALENDAR`.
async fn mount_view(server: &MockServer, events: Value) {
    Mock::given(method("GET"))
        .and(path(view_path()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": events})))
        .mount(server)
        .await;
}

/// The view in two pages: `first`, linking to `$skiptoken=p2`, then `second`.
async fn mount_view_pages(server: &MockServer, first: Value, second: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(view_path()))
        .and(query_param_is_missing("$skiptoken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": first,
            "@odata.nextLink": format!("{}{}?$skiptoken=p2", server.uri(), view_path()),
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(view_path()))
        .and(query_param("$skiptoken", "p2"))
        .respond_with(second)
        .mount(server)
        .await;
}

/// Answer the re-read of event `id` with `response`.
async fn mount_reread(server: &MockServer, id: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/events/{id}")))
        .respond_with(response)
        .mount(server)
        .await;
}

/// A re-read's answer: the event's ends in the zone it asked for.
fn reread_answer(id: &str, start: &str, end: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "@odata.etag": "W/\"DwAAABYAAAA\"",
        "id": id,
        "start": {"dateTime": start, "timeZone": PACIFIC},
        "end": {"dateTime": end, "timeZone": PACIFIC},
    }))
}

fn prefer_of(request: &Request) -> &str {
    request
        .headers
        .get("Prefer")
        .map_or("", |value| value.to_str().unwrap())
}

fn query_of(request: &Request, key: &str) -> Vec<String> {
    request
        .url
        .query_pairs()
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .collect()
}

async fn read_view(server: &MockServer) -> Vec<RemoteEvent> {
    calendar_at(server)
        .events(CALENDAR, december())
        .await
        .unwrap()
}

#[tokio::test]
async fn every_view_page_asks_for_utc_times_text_bodies_and_immutable_ids() {
    let server = MockServer::start().await;
    let second = json!({"value": [graph_event("AAMktwo=")]});
    mount_view_pages(
        &server,
        json!([graph_event("AAMkone=")]),
        ResponseTemplate::new(200).set_body_json(second),
    )
    .await;
    let events = read_view(&server).await;
    let ids: Vec<&str> = events.iter().map(|e| e.remote_id.as_str()).collect();
    assert_eq!(ids, ["AAMkone=", "AAMktwo="]);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(prefer_of(request), VIEW_PREFER, "{}", request.url);
    }
    let first = &requests[0];
    assert_eq!(query_of(first, "startDateTime"), ["2026-12-01T00:00:00Z"]);
    assert_eq!(query_of(first, "endDateTime"), ["2027-01-01T00:00:00Z"]);
    assert_eq!(query_of(first, "$top"), ["1000"]);
    assert_eq!(query_of(first, "$select"), [EVENT_FIELDS]);
}

#[tokio::test]
async fn a_failed_second_view_page_fails_the_whole_read() {
    let server = MockServer::start().await;
    mount_view_pages(
        &server,
        json!([graph_event("AAMkone=")]),
        ResponseTemplate::new(503),
    )
    .await;
    let read = calendar_at(&server).events(CALENDAR, december()).await;
    assert!(
        matches!(read, Err(ProviderError::Transient { .. })),
        "{read:?}"
    );
}

#[tokio::test]
async fn timed_events_keep_their_ids_body_organizer_and_known_zone() {
    let server = MockServer::start().await;
    let windows_zone = with(
        graph_event("AAMkwin="),
        json!({
            "seriesMasterId": "AAMkseries=",
            "location": {"displayName": ""},
            "body": {"contentType": "text", "content": ""},
            "originalStartTimeZone": PACIFIC,
            "organizer": {"emailAddress": {"name": "Nobody", "address": ""}},
        }),
    );
    mount_view(&server, json!([graph_event("AAMkev1="), windows_zone])).await;
    let windows = RemoteEvent {
        series_remote: Some("AAMkseries=".to_string()),
        location: None,
        body: None,
        time: planning_time(None),
        organizer_name: None,
        organizer_address: None,
        ..expected_event("AAMkwin=")
    };
    assert_eq!(
        read_view(&server).await,
        [expected_event("AAMkev1="), windows]
    );
}

#[tokio::test]
async fn cancelled_events_and_my_own_meetings_are_marked_so() {
    let server = MockServer::start().await;
    let organizing = json!({
        "isOrganizer": true,
        "responseStatus": {"response": "none", "time": "0001-01-01T00:00:00Z"},
    });
    mount_view(
        &server,
        json!([
            with(graph_event("AAMkoff="), json!({"isCancelled": true})),
            with(graph_event("AAMkmine="), organizing),
        ]),
    )
    .await;
    let cancelled = RemoteEvent {
        status: EventStatus::Cancelled,
        ..expected_event("AAMkoff=")
    };
    let mine = RemoteEvent {
        my_response: Response::Organizer,
        ..expected_event("AAMkmine=")
    };
    assert_eq!(read_view(&server).await, [cancelled, mine]);
}

#[tokio::test]
async fn not_responded_is_needs_action_and_attendees_are_folded_with_defaults() {
    let server = MockServer::start().await;
    let guest = |address: &str, kind: &str, response: Value| {
        json!({"type": kind, "status": response,
               "emailAddress": {"name": "Guest", "address": address}})
    };
    let attendees = json!([
        guest("Bob@Example.com", "required", json!({"response": "accepted"})),
        guest("bob@example.com", "optional", json!({"response": "declined"})),
        guest("", "required", json!({"response": "accepted"})),
        {"type": "optional", "status": {"response": "accepted"}, "emailAddress": {"name": "X"}},
        guest("eve@example.com", "optional", json!({"response": "tentativelyAccepted"})),
        guest("room@example.com", "resource", json!({"response": "notResponded"})),
        guest("odd@example.com", "chair", json!({"response": "maybe"})),
        guest("quiet@example.com", "required", json!(null)),
    ]);
    let asked = json!({"responseStatus": {"response": "notResponded"}, "attendees": attendees});
    mount_view(&server, json!([with(graph_event("AAMkask="), asked)])).await;
    let attendee = |address: &str, role: Role, response: Response| Attendee {
        address: address.to_string(),
        name: Some("Guest".to_string()),
        role,
        response,
    };
    let expected = RemoteEvent {
        my_response: Response::NeedsAction,
        attendees: vec![
            attendee("bob@example.com", Role::Required, Response::Accepted),
            attendee("eve@example.com", Role::Optional, Response::Tentative),
            attendee("room@example.com", Role::Resource, Response::NeedsAction),
            attendee("odd@example.com", Role::Required, Response::None),
            attendee("quiet@example.com", Role::Required, Response::None),
        ],
        ..expected_event("AAMkask=")
    };
    assert_eq!(read_view(&server).await, [expected]);
}

#[tokio::test]
async fn only_https_meeting_links_are_kept() {
    let server = MockServer::start().await;
    let meeting =
        |id: &str, url: &str| with(graph_event(id), json!({"onlineMeeting": {"joinUrl": url}}));
    mount_view(
        &server,
        json!([
            meeting(
                "AAMkteams=",
                "https://teams.microsoft.com/l/meetup-join/abc"
            ),
            meeting("AAMkplain=", "http://meet.example.com/abc"),
            meeting("AAMkjs=", "javascript:alert(1)"),
        ]),
    )
    .await;
    let events = read_view(&server).await;
    let links: Vec<Option<&str>> = events.iter().map(|e| e.join_url.as_deref()).collect();
    assert_eq!(
        links,
        [
            Some("https://teams.microsoft.com/l/meetup-join/abc"),
            None,
            None
        ]
    );
}

#[tokio::test]
async fn an_all_day_event_at_midnight_keeps_its_dates_without_a_second_read() {
    let server = MockServer::start().await;
    let at_midnight = all_day_event(
        "AAMkxmas=",
        "2026-12-24T00:00:00.0000000",
        "2026-12-26T00:00:00.0000000",
        json!(PACIFIC),
    );
    mount_view(&server, json!([at_midnight])).await;
    let expected = RemoteEvent {
        time: christmas(),
        ..expected_event("AAMkxmas=")
    };
    assert_eq!(read_view(&server).await, [expected]);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_all_day_event_moved_off_midnight_is_read_again_once_in_its_own_zone() {
    let server = MockServer::start().await;
    mount_view(&server, json!([moved_event("AAMkxmas=", json!(PACIFIC))])).await;
    let answer = reread_answer(
        "AAMkxmas=",
        "2026-12-24T00:00:00.0000000",
        "2026-12-26T00:00:00.0000000",
    );
    mount_reread(&server, "AAMkxmas=", answer).await;
    let expected = RemoteEvent {
        time: christmas(),
        ..expected_event("AAMkxmas=")
    };
    assert_eq!(read_view(&server).await, [expected]);
    let requests = server.received_requests().await.unwrap();
    let reread = format!("{ROOT}/me/events/AAMkxmas=");
    let rereads: Vec<&Request> = requests.iter().filter(|r| r.url.path() == reread).collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(rereads.len(), 1);
    assert_eq!(
        prefer_of(rereads[0]),
        "IdType=\"ImmutableId\", outlook.timezone=\"Pacific Standard Time\""
    );
    assert_eq!(query_of(rereads[0], "$select"), ["start,end"]);
}

#[tokio::test]
async fn a_moved_all_day_event_whose_zone_or_id_cannot_be_sent_is_dropped_unasked() {
    let server = MockServer::start().await;
    mount_view(
        &server,
        json!([
            moved_event("AAMknone=", json!(null)),
            moved_event("AAMkempty=", json!("")),
            moved_event("AAMkquote=", json!("Pacific\" Standard Time")),
            moved_event("AAMkslash=", json!("Pacific\\Standard")),
            moved_event("AAMkline=", json!("Pacific\r\nX-Evil: 1")),
            moved_event("AAMkcustom=", json!("tzone://Microsoft/Custom")),
            moved_event("AAMklong=", json!("Zone".repeat(75))),
            moved_event("AAMk/../odd=", json!(PACIFIC)),
        ]),
    )
    .await;
    let events = read_view(&server).await;
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[test]
fn a_re_read_that_is_refused_finds_nothing_or_stays_off_midnight_is_dropped_and_counted() {
    let ((events, requests), log) = logged(async {
        let server = MockServer::start().await;
        mount_view(
            &server,
            json!([
                moved_event("AAMkgone=", json!(PACIFIC)),
                moved_event("AAMkrefused=", json!(PACIFIC)),
                moved_event("AAMkstill=", json!(PACIFIC)),
            ]),
        )
        .await;
        mount_reread(&server, "AAMkgone=", ResponseTemplate::new(404)).await;
        let refusal = json!({"error": {"code": "ErrorInvalidParameter", "message": "bad zone"}});
        let refused = ResponseTemplate::new(400).set_body_json(refusal);
        mount_reread(&server, "AAMkrefused=", refused).await;
        let still = reread_answer(
            "AAMkstill=",
            "2026-12-24T08:00:00.0000000",
            "2026-12-26T08:00:00.0000000",
        );
        mount_reread(&server, "AAMkstill=", still).await;
        let events = read_view(&server).await;
        (events, server.received_requests().await.unwrap().len())
    });
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(requests, 4);
    let warnings: Vec<&str> = log.lines().filter(|l| l.contains(" WARN ")).collect();
    assert_eq!(warnings.len(), 1, "{log}");
    for count in ["reread_failed=2", "bad_time=1"] {
        assert!(warnings[0].contains(count), "{count} in {log}");
    }
}

#[tokio::test]
async fn a_re_read_that_may_pass_later_fails_the_whole_read() {
    let server = MockServer::start().await;
    mount_view(&server, json!([moved_event("AAMkbusy=", json!(PACIFIC))])).await;
    mount_reread(&server, "AAMkbusy=", ResponseTemplate::new(503)).await;
    let read = calendar_at(&server).events(CALENDAR, december()).await;
    assert!(
        matches!(read, Err(ProviderError::Transient { .. })),
        "{read:?}"
    );
}

#[test]
fn a_re_read_refused_because_the_event_changed_drops_only_that_event_and_counts_it() {
    let ((read, requests), log) = logged(async {
        let server = MockServer::start().await;
        let view = json!([
            graph_event("AAMkkept="),
            moved_event("AAMkclash=", json!(PACIFIC)),
            moved_event("AAMkstale=", json!(PACIFIC)),
        ]);
        mount_view(&server, view).await;
        let changed = json!({"error": {"code": "ErrorIrresolvableConflict", "message": "changed"}});
        let clash = ResponseTemplate::new(StatusCode::CONFLICT).set_body_json(changed.clone());
        mount_reread(&server, "AAMkclash=", clash).await;
        let stale = ResponseTemplate::new(StatusCode::PRECONDITION_FAILED).set_body_json(changed);
        mount_reread(&server, "AAMkstale=", stale).await;
        let read = calendar_at(&server).events(CALENDAR, december()).await;
        (read, server.received_requests().await.unwrap().len())
    });
    assert_eq!(read, Ok(vec![expected_event("AAMkkept=")]));
    assert_eq!(requests, 3);
    let warnings: Vec<&str> = log.lines().filter(|l| l.contains(" WARN ")).collect();
    assert_eq!(warnings.len(), 1, "{log}");
    assert!(warnings[0].contains("reread_failed=2"), "{log}");
}

/// One good event, then one of each shape Rail cannot read, each of those titled "SECRET":
/// no id, a start that does not parse, a start not in UTC, an end before the start, an empty
/// all-day event, and a moved all-day event with no zone.
fn good_and_invalid_events() -> Value {
    let secret = |event: Value| with(event, json!({"subject": "SECRET"}));
    let mut no_id = secret(graph_event("x"));
    no_id.as_object_mut().unwrap().remove("id");
    let unparsed = json!({"dateTime": "tomorrow", "timeZone": "UTC"});
    let local = json!({"dateTime": "2026-12-03T09:00:00.0000000", "timeZone": PACIFIC});
    let early = json!({"dateTime": "2026-12-03T16:00:00.0000000", "timeZone": "UTC"});
    let midnight = "2026-12-24T00:00:00.0000000";
    json!([
        graph_event("AAMkgood="),
        no_id,
        secret(with(graph_event("AAMkbad="), json!({"start": unparsed}))),
        secret(with(graph_event("AAMklocal="), json!({"start": local}))),
        secret(with(graph_event("AAMkback="), json!({"end": early}))),
        secret(all_day_event(
            "AAMkempty=",
            midnight,
            midnight,
            json!("UTC")
        )),
        secret(moved_event("AAMknozone=", json!(null))),
    ])
}

#[test]
fn invalid_graph_events_are_dropped_and_counted_in_one_warning_without_their_text() {
    let (events, log) = logged(async {
        let server = MockServer::start().await;
        mount_view(&server, good_and_invalid_events()).await;
        read_view(&server).await
    });
    assert_eq!(events, [expected_event("AAMkgood=")]);
    let warnings: Vec<&str> = log.lines().filter(|l| l.contains(" WARN ")).collect();
    assert_eq!(warnings.len(), 1, "{log}");
    for count in [
        "provider=\"Microsoft 365\"",
        "no_id=1",
        "bad_time=2",
        "end_before_start=1",
        "empty_all_day=1",
        "bad_zone=1",
    ] {
        assert!(warnings[0].contains(count), "{count} in {log}");
    }
    assert!(!log.contains("SECRET"), "{log}");
}

#[tokio::test]
async fn a_calendar_id_outside_graphs_alphabet_is_never_put_in_a_path() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/calendars")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            graph_calendar("AAMkgood=", "Good", true, true),
            graph_calendar("AAMk/../odd", "Odd", false, true),
        ]})))
        .mount(&server)
        .await;
    let calendar = calendar_at(&server);
    let calendars = calendar.calendars().await.unwrap();
    let ids: Vec<&str> = calendars.iter().map(|c| c.remote_id.as_str()).collect();
    assert_eq!(ids, ["AAMkgood="]);
    let read = calendar.events("AAMk/../odd", december()).await;
    assert_eq!(
        read,
        Err(ProviderError::permanent(
            "a calendar id is not one Rail sends to Microsoft 365"
        ))
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}
