//! The Google Calendar client against fake Google Calendar.

use serde_json::{Value, json};
use wiremock::matchers::{path, query_param, query_param_is_missing};
use wiremock::{Mock, ResponseTemplate};

use super::fixtures::{
    API_PATH, Gcal, december, details_shape, errors_shape, owned, timed_event, with,
};
use crate::calendar::model::{
    Attendee, EventStatus, EventTime, RemoteCalendar, RemoteEvent, Response, Role,
};
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, MAX_CALENDAR_PAGES};
use crate::provider::google_errors::{GCAL_DISABLED, GCAL_SCOPE};
use crate::provider::http::Dialect;
use crate::test_support::logged;

fn by_id<'a>(events: &'a [RemoteEvent], id: &str) -> &'a RemoteEvent {
    events
        .iter()
        .find(|e| e.remote_id == id)
        .unwrap_or_else(|| panic!("no event {id} in {events:?}"))
}

fn permanent(message: &str, detail: &str) -> ProviderError {
    ProviderError::Permanent {
        message: message.to_string(),
        detail: Some(detail.to_string()),
    }
}

#[tokio::test]
async fn a_disabled_api_or_a_missing_scope_is_named_in_either_envelope() {
    let rows = [
        ("accessNotConfigured", GCAL_DISABLED),
        ("SERVICE_DISABLED", GCAL_DISABLED),
        ("insufficientPermissions", GCAL_SCOPE),
        ("ACCESS_TOKEN_SCOPE_INSUFFICIENT", GCAL_SCOPE),
    ];
    for (reason, words) in rows {
        let said = format!("Google says {reason}");
        for body in [
            errors_shape(403, reason, &said),
            details_shape(403, reason, &said),
        ] {
            let gcal = Gcal::start().await;
            gcal.refuse_list(403, body.clone(), None).await;
            let error = gcal.provider().calendars().await.unwrap_err();
            assert_eq!(error, permanent(words, &said), "{body}");
            assert_eq!(gcal.requests().await, 1, "not retried: {body}");
        }
    }
}

#[tokio::test]
async fn a_rate_limit_403_or_429_is_retried_until_it_passes() {
    let limits = [
        (403, details_shape(403, "rateLimitExceeded", "slow down")),
        (403, errors_shape(403, "userRateLimitExceeded", "slow down")),
        (429, errors_shape(429, "rateLimitExceeded", "slow down")),
    ];
    for (status, body) in limits {
        let gcal = Gcal::start().await;
        gcal.refuse_list(status, body.clone(), Some(1)).await;
        gcal.mount_calendars(json!([])).await;
        assert_eq!(gcal.provider().calendars().await, Ok(Vec::new()), "{body}");
        assert_eq!(gcal.requests().await, 2, "{body}");
    }
}

#[tokio::test]
async fn a_rate_limit_that_lasts_ends_as_a_busy_calendar() {
    for status in [403, 429] {
        let gcal = Gcal::start().await;
        let body = details_shape(status, "userRateLimitExceeded", "slow down");
        gcal.refuse_list(status, body, None).await;
        let error = gcal.provider().calendars().await.unwrap_err();
        assert_eq!(
            error,
            ProviderError::Transient {
                message: format!("Google Calendar is busy or rate limiting (HTTP {status})"),
                detail: Some("slow down".to_string()),
                retry_after: None,
            }
        );
        assert_eq!(gcal.requests().await, 3, "every attempt of quick()");
    }
}

#[tokio::test]
async fn quota_exceeded_is_refused_once_with_googles_words_as_detail() {
    let gcal = Gcal::start().await;
    let said = "Calendar usage limits exceeded.";
    gcal.refuse_list(403, errors_shape(403, "quotaExceeded", said), None)
        .await;
    let error = gcal.provider().calendars().await.unwrap_err();
    assert_eq!(
        error,
        permanent("Google Calendar refused the request (HTTP 403)", said)
    );
    assert_eq!(gcal.requests().await, 1);
}

#[tokio::test]
async fn an_unknown_403_is_refused_in_the_calendars_name_with_googles_detail() {
    let gcal = Gcal::start().await;
    let said = "The request is not allowed.";
    gcal.refuse_list(403, details_shape(403, "somethingNew", said), None)
        .await;
    let error = gcal.provider().calendars().await.unwrap_err();
    assert_eq!(
        error,
        permanent("Google Calendar refused the request (HTTP 403)", said)
    );
}

#[tokio::test]
async fn a_404_is_not_found() {
    let gcal = Gcal::start().await;
    gcal.refuse_list(404, errors_shape(404, "notFound", "Not Found"), None)
        .await;
    assert_eq!(
        gcal.provider().calendars().await,
        Err(ProviderError::NotFound)
    );
}

#[tokio::test]
async fn gmail_keeps_its_own_words_for_the_calendars_reasons() {
    let gcal = Gcal::start().await;
    let said = "Gmail API has not been used";
    gcal.refuse_list(403, details_shape(403, "SERVICE_DISABLED", said), None)
        .await;
    let gmail = gcal.api(Dialect::Google);
    let error = gmail
        .get_json::<Value>("users/me/calendarList", &[], 1)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        permanent("Gmail refused the request (HTTP 403)", said)
    );
}

#[tokio::test]
async fn a_plain_description_keeps_its_line_breaks_and_an_html_one_becomes_text() {
    let gcal = Gcal::start().await;
    let plain = "Agenda:\n1. Budget\n2. Hiring\n\nI <3 this, and 1 < 2";
    let html = "<p>Hello <b>team</b></p><p>Line two<br>Line three</p>";
    let mut with_plain = timed_event("plain");
    with_plain["description"] = json!(plain);
    let mut with_html = timed_event("html");
    with_html["description"] = json!(html);
    gcal.mount_events("primary", json!([with_plain, with_html]))
        .await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    assert_eq!(by_id(&events, "plain").body.as_deref(), Some(plain));
    assert_eq!(
        by_id(&events, "html").body.as_deref(),
        Some("Hello team\n\nLine two\nLine three")
    );
}

fn remote_ids(calendars: &[RemoteCalendar]) -> Vec<&str> {
    calendars.iter().map(|c| c.remote_id.as_str()).collect()
}

#[tokio::test]
async fn only_owned_calendars_are_kept_under_their_own_name_with_checked_colours() {
    let gcal = Gcal::start().await;
    gcal.mount_calendars(json!([
        {"id": "me@example.com", "summary": "me@example.com", "summaryOverride": "Me",
         "backgroundColor": "#9fe1e7", "accessRole": "owner", "primary": true,
         "selected": true, "timeZone": "UTC"},
        {"id": "work@group.calendar.google.com", "summary": "Work",
         "backgroundColor": "teal", "accessRole": "owner", "timeZone": "Not/A_Zone"},
        {"id": "en.usa#holiday@group.v.calendar.google.com", "summary": "Holidays",
         "accessRole": "reader"},
        {"id": "team@group.calendar.google.com", "summary": "Team", "accessRole": "writer"},
        {"id": "addressbook#contacts@group.v.calendar.google.com", "summary": "Birthdays",
         "accessRole": "reader"},
        {"id": "plain@group.calendar.google.com", "backgroundColor": "#12345",
         "accessRole": "owner"},
    ]))
    .await;
    let calendars = gcal.provider().calendars().await.unwrap();
    let mine = |remote_id: &str, name: &str| RemoteCalendar {
        remote_id: remote_id.to_string(),
        name: name.to_string(),
        color: None,
        is_primary: false,
        can_write: true,
        can_meet: false,
        selected: false,
        time_zone: None,
    };
    let primary = RemoteCalendar {
        color: Some("#9fe1e7".to_string()),
        is_primary: true,
        selected: true,
        time_zone: Some("UTC".to_string()),
        ..mine("me@example.com", "Me")
    };
    assert_eq!(
        calendars,
        [
            primary,
            mine("work@group.calendar.google.com", "Work"),
            mine("plain@group.calendar.google.com", "(no name)"),
        ]
    );
}

#[tokio::test]
async fn a_calendar_can_meet_when_its_conference_types_hold_meet() {
    let gcal = Gcal::start().await;
    let offering = |id: &str, types: Value| {
        let conference = json!({"allowedConferenceSolutionTypes": types});
        with(owned(id, "A"), json!({"conferenceProperties": conference}))
    };
    gcal.mount_calendars(json!([
        offering(
            "a@group.calendar.google.com",
            json!(["eventHangout", "hangoutsMeet"])
        ),
        offering("b@group.calendar.google.com", json!(["eventNamedHangout"])),
        owned("c@group.calendar.google.com", "C"),
    ]))
    .await;
    let calendars = gcal.provider().calendars().await.unwrap();
    let can_meet: Vec<bool> = calendars.iter().map(|c| c.can_meet).collect();
    assert_eq!(can_meet, [true, false, false]);
}

#[tokio::test]
async fn two_list_pages_are_joined_and_asked_for_250_at_a_time() {
    let gcal = Gcal::start().await;
    gcal.mount_list_pages(
        json!([owned("a@group.calendar.google.com", "A")]),
        json!([owned("b@group.calendar.google.com", "B")]),
        None,
    )
    .await;
    let calendars = gcal.provider().calendars().await.unwrap();
    assert_eq!(
        remote_ids(&calendars),
        ["a@group.calendar.google.com", "b@group.calendar.google.com"]
    );
    for query in gcal.queries().await {
        assert!(query.contains("maxResults=250"), "{query}");
    }
}

#[tokio::test]
async fn a_repeated_page_token_fails_the_whole_list() {
    let gcal = Gcal::start().await;
    gcal.mount_list_pages(
        json!([owned("a@group.calendar.google.com", "A")]),
        json!([owned("b@group.calendar.google.com", "B")]),
        Some("p2"),
    )
    .await;
    let read = gcal.provider().calendars().await;
    assert!(
        matches!(read, Err(ProviderError::Permanent { .. })),
        "{read:?}"
    );
    assert_eq!(gcal.requests().await, 2);
}

#[tokio::test]
async fn a_failed_second_page_fails_the_whole_list() {
    let gcal = Gcal::start().await;
    let list = format!("{API_PATH}/users/me/calendarList");
    Mock::given(path(list.clone()))
        .and(query_param_is_missing("pageToken"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "nextPageToken": "p2",
            "items": [owned("a@group.calendar.google.com", "A")],
        })))
        .mount(&gcal.server)
        .await;
    Mock::given(path(list))
        .and(query_param("pageToken", "p2"))
        .respond_with(ResponseTemplate::new(500).set_body_json(errors_shape(
            500,
            "backendError",
            "down",
        )))
        .mount(&gcal.server)
        .await;
    let read = gcal.provider().calendars().await;
    assert!(
        matches!(read, Err(ProviderError::Transient { .. })),
        "{read:?}"
    );
}

#[tokio::test]
async fn a_list_longer_than_the_page_cap_fails() {
    let gcal = Gcal::start().await;
    gcal.mount_endless_list().await;
    let read = gcal.provider().calendars().await;
    assert!(
        matches!(read, Err(ProviderError::Permanent { .. })),
        "{read:?}"
    );
    assert_eq!(gcal.requests().await, MAX_CALENDAR_PAGES);
}

/// What `timed_event(id)` maps to, its zone the calendar's (`UTC`).
fn expected(id: &str) -> RemoteEvent {
    RemoteEvent {
        remote_id: id.to_string(),
        series_remote: None,
        ical_uid: None,
        etag: Some(format!("\"etag-{id}\"")),
        summary: format!("summary {id}"),
        location: None,
        body: None,
        time: EventTime::Timed {
            start: "2026-12-02T17:00:00Z".parse().unwrap(),
            end: "2026-12-02T18:00:00Z".parse().unwrap(),
            zone: Some("UTC".to_string()),
        },
        status: EventStatus::Confirmed,
        my_response: Response::None,
        organizer_name: None,
        organizer_address: None,
        join_url: None,
        attendees: Vec::new(),
    }
}

/// Every value of `key` in the queries the fake has received.
async fn query_values(gcal: &Gcal, key: &str) -> Vec<String> {
    let requests = gcal.server.received_requests().await.unwrap();
    requests
        .iter()
        .flat_map(|r| {
            r.url
                .query_pairs()
                .filter(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[tokio::test]
async fn the_events_query_asks_for_single_events_between_utc_bounds() {
    let gcal = Gcal::start().await;
    gcal.mount_events("primary", json!([timed_event("a")]))
        .await;
    gcal.provider().events("primary", december()).await.unwrap();
    assert_eq!(query_values(&gcal, "singleEvents").await, ["true"]);
    assert_eq!(
        query_values(&gcal, "timeMin").await,
        ["2026-12-01T00:00:00Z"]
    );
    assert_eq!(
        query_values(&gcal, "timeMax").await,
        ["2027-01-01T00:00:00Z"]
    );
    assert_eq!(query_values(&gcal, "maxResults").await, ["2500"]);
}

#[tokio::test]
async fn two_event_pages_are_joined() {
    let gcal = Gcal::start().await;
    gcal.mount_event_pages(
        "primary",
        json!([timed_event("a")]),
        json!([timed_event("b")]),
    )
    .await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    assert_eq!(events, [expected("a"), expected("b")]);
}

#[tokio::test]
async fn a_calendar_id_with_a_hash_is_sent_as_one_encoded_segment() {
    let gcal = Gcal::start().await;
    let encoded = "en.usa%23holiday%40group.v.calendar.google.com";
    gcal.mount_events(encoded, json!([timed_event("a")])).await;
    let read = gcal
        .provider()
        .events("en.usa#holiday@group.v.calendar.google.com", december())
        .await;
    assert_eq!(
        gcal.paths().await,
        [format!("{API_PATH}/calendars/{encoded}/events")]
    );
    assert_eq!(read, Ok(vec![expected("a")]));
}

#[tokio::test]
async fn timed_and_all_day_events_keep_their_ids_zone_status_and_organizer() {
    let gcal = Gcal::start().await;
    let timed = with(
        timed_event("t"),
        json!({
            "recurringEventId": "series", "iCalUID": "uid@google.com",
            "location": "Room 1", "status": "tentative",
            "start": {"dateTime": "2026-12-02T09:00:00-08:00", "timeZone": "UTC"},
            "organizer": {"email": "Boss@Example.COM", "displayName": "Boss"},
        }),
    );
    let all_day = with(
        timed_event("d"),
        json!({"start": {"date": "2026-12-24"}, "end": {"date": "2026-12-26"}}),
    );
    let no_address = with(
        timed_event("n"),
        json!({"organizer": {"displayName": "Nobody"}}),
    );
    gcal.mount_events("primary", json!([timed, all_day, no_address]))
        .await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    let timed = RemoteEvent {
        series_remote: Some("series".to_string()),
        ical_uid: Some("uid@google.com".to_string()),
        location: Some("Room 1".to_string()),
        status: EventStatus::Tentative,
        organizer_name: Some("Boss".to_string()),
        organizer_address: Some("boss@example.com".to_string()),
        ..expected("t")
    };
    let all_day = RemoteEvent {
        time: EventTime::AllDay {
            start: "2026-12-24".parse().unwrap(),
            end: "2026-12-26".parse().unwrap(),
        },
        ..expected("d")
    };
    assert_eq!(events, [timed, all_day, expected("n")]);
}

#[tokio::test]
async fn a_zone_jiff_does_not_know_is_left_out() {
    let gcal = Gcal::start().await;
    let named = with(
        timed_event("w"),
        json!({"start": {"dateTime": "2026-12-02T09:00:00-08:00",
                         "timeZone": "Pacific Standard Time"}}),
    );
    Mock::given(path(format!("{API_PATH}/calendars/primary/events")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "timeZone": "Not/A_Zone",
            "items": [named],
        })))
        .mount(&gcal.server)
        .await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    assert!(
        matches!(&events[0].time, EventTime::Timed { zone: None, .. }),
        "{events:?}"
    );
}

#[tokio::test]
async fn my_response_is_the_organizer_flag_then_my_own_attendee_entry() {
    let gcal = Gcal::start().await;
    let me =
        |status: &str| json!({"email": "me@example.com", "self": true, "responseStatus": status});
    let other = json!({"email": "other@example.com", "responseStatus": "accepted"});
    let events = json!([
        with(
            timed_event("organizer"),
            json!({
                "organizer": {"email": "me@example.com", "self": true},
                "attendees": [me("accepted")],
            })
        ),
        with(
            timed_event("tentative"),
            json!({"attendees": [other.clone(), me("tentative")]})
        ),
        with(
            timed_event("pending"),
            json!({"attendees": [me("needsAction")]})
        ),
        with(
            timed_event("declined"),
            json!({"attendees": [me("declined")]})
        ),
        with(timed_event("not-invited"), json!({"attendees": [other]})),
        with(timed_event("unknown"), json!({"attendees": [me("maybe")]})),
    ]);
    gcal.mount_events("primary", events).await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    let responses: Vec<(&str, Response)> = events
        .iter()
        .map(|e| (e.remote_id.as_str(), e.my_response))
        .collect();
    assert_eq!(
        responses,
        [
            ("organizer", Response::Organizer),
            ("tentative", Response::Tentative),
            ("pending", Response::NeedsAction),
            ("declined", Response::Declined),
            ("not-invited", Response::None),
            ("unknown", Response::None),
        ]
    );
}

#[tokio::test]
async fn attendees_are_folded_deduplicated_and_given_defaults() {
    let gcal = Gcal::start().await;
    let event = with(
        timed_event("a"),
        json!({"attendees": [
            {"email": "Ann@Example.com", "displayName": "Ann", "responseStatus": "accepted"},
            {"displayName": "No address", "responseStatus": "accepted"},
            {"email": "ann@example.COM", "displayName": "Ann again", "responseStatus": "declined"},
            {"email": "room@resource.calendar.google.com", "resource": true,
             "responseStatus": "accepted"},
            {"email": "bob@example.com", "optional": true, "responseStatus": "tentative"},
            {"email": "carl@example.com"},
        ]}),
    );
    gcal.mount_events("primary", json!([event])).await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    let guest = |address: &str, name: Option<&str>, role, response| Attendee {
        address: address.to_string(),
        name: name.map(str::to_string),
        role,
        response,
    };
    assert_eq!(
        events[0].attendees,
        [
            guest(
                "ann@example.com",
                Some("Ann"),
                Role::Required,
                Response::Accepted
            ),
            guest(
                "room@resource.calendar.google.com",
                None,
                Role::Resource,
                Response::Accepted
            ),
            guest("bob@example.com", None, Role::Optional, Response::Tentative),
            guest("carl@example.com", None, Role::Required, Response::None),
        ]
    );
}

#[tokio::test]
async fn working_locations_are_left_out_and_only_https_join_links_kept() {
    let gcal = Gcal::start().await;
    let video = |uri: &str| {
        json!({"conferenceData": {"entryPoints": [
            {"entryPointType": "phone", "uri": "tel:+1-555-0100"},
            {"entryPointType": "video", "uri": uri},
        ]}})
    };
    gcal.mount_events(
        "primary",
        json!([
            with(
                timed_event("office"),
                json!({"eventType": "workingLocation"})
            ),
            with(
                timed_event("meet"),
                json!({"hangoutLink": "https://meet.google.com/abc-defg-hij"})
            ),
            with(timed_event("zoom"), video("https://zoom.example.com/j/1")),
            with(
                timed_event("plain"),
                json!({"hangoutLink": "http://meet.example.com/x"})
            ),
            with(timed_event("script"), video("javascript:alert(1)")),
            with(timed_event("hostless"), json!({"hangoutLink": "https://"})),
        ]),
    )
    .await;
    let events = gcal.provider().events("primary", december()).await.unwrap();
    let links: Vec<(&str, Option<&str>)> = events
        .iter()
        .map(|e| (e.remote_id.as_str(), e.join_url.as_deref()))
        .collect();
    assert_eq!(
        links,
        [
            ("meet", Some("https://meet.google.com/abc-defg-hij")),
            ("zoom", Some("https://zoom.example.com/j/1")),
            ("plain", None),
            ("script", None),
            ("hostless", None),
        ]
    );
}

#[test]
fn invalid_events_are_dropped_and_counted_in_one_warning_without_their_text() {
    let ((events, requests), log) = logged(async {
        let gcal = Gcal::start().await;
        let secret = |id: &str, fields: Value| {
            with(with(timed_event(id), json!({"summary": "SECRET"})), fields)
        };
        let mut no_id = secret("x", json!({}));
        no_id.as_object_mut().unwrap().remove("id");
        gcal.mount_events(
            "primary",
            json!([
                timed_event("good"),
                no_id,
                secret("bad-time", json!({"start": {"dateTime": "tomorrow"}})),
                secret(
                    "backwards",
                    json!({"end": {"dateTime": "2026-12-02T08:00:00-08:00"}})
                ),
                secret(
                    "empty-day",
                    json!({"start": {"date": "2026-12-24"},
                                           "end": {"date": "2026-12-24"}})
                ),
                secret("no-end", json!({"end": {}})),
                with(
                    timed_event("office"),
                    json!({"eventType": "workingLocation"})
                ),
            ]),
        )
        .await;
        let events = gcal.provider().events("primary", december()).await.unwrap();
        (events, gcal.requests().await)
    });
    assert_eq!(events, [expected("good")]);
    assert_eq!(requests, 1);
    let warnings: Vec<&str> = log.lines().filter(|l| l.contains(" WARN ")).collect();
    assert_eq!(warnings.len(), 1, "{log}");
    for count in [
        "no_id=1",
        "bad_time=2",
        "end_before_start=1",
        "empty_all_day=1",
    ] {
        assert!(warnings[0].contains(count), "{count} in {log}");
    }
    assert!(!log.contains("SECRET"), "{log}");
}
