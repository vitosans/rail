//! Making and deleting events in fake Google Calendar: the create's one POST and what a taken id
//! reads as, the lookup by create key, and each kind of delete.

use reqwest::StatusCode;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use super::body::create_body;
use super::body_tests::{KEY, LOS_ANGELES, draft, morning};
use super::edit::UNREADABLE;
use super::fixtures::{API_PATH, Gcal, errors_shape, timed_event};
use crate::calendar::change::{ChangeScope, TAKEN_UNSEEN};
use crate::calendar::event::{EventDraft, MeetingKind};
use crate::ops::calendar::UNKNOWN_ZONE;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, Created, EventTarget, KeyLookup};
use crate::provider::http::Dialect;

/// The calendar the tests write to.
const CALENDAR: &str = "primary";
const BAD_ID: &str = "a calendar or event id is not one Rail sends to Google Calendar";

/// One request as the fake received it.
#[derive(Debug, PartialEq)]
pub(super) struct Sent {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub if_match: Option<String>,
    pub body: Option<Value>,
}

/// Every request the fake received, in order.
pub(super) async fn sent(gcal: &Gcal) -> Vec<Sent> {
    let requests = gcal.server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|r| Sent {
            method: r.method.to_string(),
            path: r.url.path().to_string(),
            query: r.url.query().map(str::to_string),
            if_match: (r.headers.get("if-match")).map(|tag| tag.to_str().unwrap().to_string()),
            body: serde_json::from_slice(&r.body).ok(),
        })
        .collect()
}

/// The path of the calendar's events, and of the event `id` in it, as sent.
pub(super) fn events_at() -> String {
    format!("{API_PATH}/calendars/{CALENDAR}/events")
}

pub(super) fn event_at(id: &str) -> String {
    format!("{}/{id}", events_at())
}

/// The event `event` of the calendar, its series `series`, the write covering `scope`.
pub(super) fn target(event: &str, series: Option<&str>, scope: ChangeScope) -> EventTarget {
    EventTarget {
        calendar_remote: CALENDAR.into(),
        event_remote: event.into(),
        series_remote: series.map(str::to_string),
        scope,
    }
}

/// Answer every request with `method` to `at` with `status` and `body`.
pub(super) async fn answer(gcal: &Gcal, verb: &str, at: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(at))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(&gcal.server)
        .await;
}

/// A fake that answers the create's POST with `status` and `body`.
async fn posting(status: u16, body: Value) -> Gcal {
    let gcal = Gcal::start().await;
    answer(&gcal, "POST", &events_at(), status, body).await;
    gcal
}

/// A fake whose create POST meets a taken id (reason `duplicate`) and whose read of the id is
/// answered with `status` and `body`.
async fn taken(status: u16, body: Value) -> Gcal {
    let gcal = posting(
        409,
        errors_shape(409, "duplicate", "The requested identifier already exists."),
    )
    .await;
    answer(&gcal, "GET", &event_at(KEY), status, body).await;
    gcal
}

async fn create(gcal: &Gcal, planning: &EventDraft) -> Result<Created, ProviderError> {
    gcal.provider()
        .create(CALENDAR, planning, LOS_ANGELES, KEY)
        .await
}

fn methods(seen: &[Sent]) -> Vec<&str> {
    seen.iter().map(|request| request.method.as_str()).collect()
}

#[tokio::test]
async fn a_create_posts_its_body_once_with_send_updates_all_and_is_made_under_the_key() {
    let gcal = posting(200, timed_event(KEY)).await;

    let made = create(&gcal, &draft(morning())).await;

    assert_eq!(made, Ok(Created::Made(Some(KEY.to_string()))));
    let expected = Sent {
        method: "POST".into(),
        path: events_at(),
        query: Some("sendUpdates=all".into()),
        if_match: None,
        body: Some(create_body(&draft(morning()), LOS_ANGELES, KEY).unwrap()),
    };
    assert_eq!(sent(&gcal).await, [expected]);
}

#[tokio::test]
async fn a_create_with_a_meeting_asks_for_conference_data_keyed_by_the_create_key() {
    let gcal = posting(200, timed_event(KEY)).await;
    let mut planning = draft(morning());
    planning.meeting = Some(MeetingKind::Meet);

    create(&gcal, &planning).await.unwrap();
    create(&gcal, &draft(morning())).await.unwrap();

    let seen = sent(&gcal).await;
    let with = &seen[0];
    assert_eq!(
        with.query.as_deref(),
        Some("sendUpdates=all&conferenceDataVersion=1")
    );
    let request = &with.body.as_ref().unwrap()["conferenceData"]["createRequest"];
    assert_eq!(request["requestId"], json!(KEY));
    let without = &seen[1];
    assert_eq!(without.query.as_deref(), Some("sendUpdates=all"));
    assert_eq!(without.body.as_ref().unwrap().get("conferenceData"), None);
}

#[tokio::test]
async fn the_create_post_goes_out_exactly_once_on_a_503() {
    let gcal = posting(503, errors_shape(503, "backendError", "Backend Error")).await;

    let made = create(&gcal, &draft(morning())).await;

    assert!(
        matches!(made, Err(ProviderError::Transient { .. })),
        "{made:?}"
    );
    assert_eq!(methods(&sent(&gcal).await), ["POST"]);
}

#[tokio::test]
async fn a_408_is_transient_after_one_post() {
    let gcal = posting(408, errors_shape(408, "requestTimeout", "Request Timeout")).await;

    let made = create(&gcal, &draft(morning())).await;

    assert!(
        matches!(&made, Err(ProviderError::Transient { message, .. })
            if message == "Google Calendar is busy or rate limiting (HTTP 408)"),
        "{made:?}"
    );
    assert_eq!(methods(&sent(&gcal).await), ["POST"]);
}

#[tokio::test]
async fn the_mail_dialect_keeps_a_408_and_a_batch_409_as_refusals() {
    let gcal = Gcal::start().await;
    let timeout = errors_shape(408, "requestTimeout", "Request Timeout");
    answer(&gcal, "GET", &format!("{API_PATH}/slow"), 408, timeout).await;
    let batch = errors_shape(409, "conflict", "The operation was aborted.");
    answer(&gcal, "GET", &format!("{API_PATH}/batch"), 409, batch).await;
    let mail = gcal.api(Dialect::Google);

    for (at, status) in [("slow", 408), ("batch", 409)] {
        let read = mail.get_json::<Value>(at, &[], 1).await;
        assert!(
            matches!(&read, Err(ProviderError::Permanent { message, .. })
            if *message == format!("Gmail refused the request (HTTP {status})")),
            "{read:?}"
        );
    }
}

#[tokio::test]
async fn a_409_naming_both_conflict_and_duplicate_is_read_as_a_taken_id() {
    let reasons = json!({"error": {"code": 409, "message": "exists", "errors": [
        {"domain": "global", "reason": "conflict"},
        {"domain": "global", "reason": "duplicate"},
    ]}});
    let gcal = posting(409, reasons).await;
    answer(&gcal, "GET", &event_at(KEY), 200, timed_event(KEY)).await;

    let made = create(&gcal, &draft(morning())).await;

    assert_eq!(made, Ok(Created::Made(Some(KEY.to_string()))));
    assert_eq!(methods(&sent(&gcal).await), ["POST", "GET"]);
}

#[tokio::test]
async fn a_409_duplicate_then_a_live_get_reports_made() {
    let gcal = taken(200, timed_event(KEY)).await;

    let made = create(&gcal, &draft(morning())).await;

    assert_eq!(made, Ok(Created::Made(Some(KEY.to_string()))));
    let seen = sent(&gcal).await;
    assert_eq!(methods(&seen), ["POST", "GET"]);
    assert_eq!(seen[1].path, event_at(KEY));
}

#[tokio::test]
async fn a_409_duplicate_followed_by_a_cancelled_get_reports_gone() {
    let cancelled = json!({"kind": "calendar#event", "id": KEY, "status": "cancelled"});
    let gcal = taken(200, cancelled).await;

    assert_eq!(create(&gcal, &draft(morning())).await, Ok(Created::Gone));
}

#[tokio::test]
async fn a_409_duplicate_followed_by_a_get_that_names_only_the_id_reports_gone() {
    let stub = json!({"kind": "calendar#event", "etag": "\"3181\"", "id": KEY});
    let gcal = taken(200, stub).await;

    assert_eq!(create(&gcal, &draft(morning())).await, Ok(Created::Gone));
}

#[tokio::test]
async fn an_answer_of_envelope_fields_without_a_string_id_is_unreadable_on_both_paths() {
    let stubs = [
        json!({}),
        json!({"kind": "calendar#event", "etag": "\"3181\""}),
        json!({"kind": "calendar#event", "id": 7}),
    ];
    for stub in stubs {
        let gcal = taken(200, stub.clone()).await;
        let unreadable = ProviderError::permanent(UNREADABLE);

        let made = create(&gcal, &draft(morning())).await;
        let found = gcal.provider().created(CALENDAR, KEY).await;

        assert_eq!(made, Ok(Created::Taken(unreadable.clone())), "{stub}");
        assert_eq!(found, Err(unreadable), "{stub}");
    }
}

#[tokio::test]
async fn a_409_followed_by_a_get_404_is_transient() {
    let gcal = taken(404, errors_shape(404, "notFound", "Not Found")).await;

    let made = create(&gcal, &draft(morning())).await;

    assert_eq!(
        made,
        Ok(Created::Taken(ProviderError::transient(TAKEN_UNSEEN)))
    );
}

#[tokio::test]
async fn a_409_followed_by_a_get_refused_twice_for_its_token_is_taken_with_needs_auth() {
    let gcal = taken(401, errors_shape(401, "authError", "Invalid Credentials")).await;

    let made = create(&gcal, &draft(morning())).await;

    assert!(
        matches!(made, Ok(Created::Taken(ProviderError::NeedsAuth { .. }))),
        "{made:?}"
    );
    assert_eq!(methods(&sent(&gcal).await), ["POST", "GET", "GET"]);
}

#[tokio::test]
async fn a_409_followed_by_an_answer_that_is_no_event_is_taken_with_that_error() {
    let gcal = taken(200, json!(["not", "an", "event"])).await;

    let made = create(&gcal, &draft(morning())).await;

    assert!(
        matches!(made, Ok(Created::Taken(ProviderError::Permanent { .. }))),
        "{made:?}"
    );
}

#[tokio::test]
async fn a_409_with_reason_conflict_is_not_read_as_a_taken_id() {
    let gcal = posting(
        409,
        errors_shape(409, "conflict", "The operation was aborted."),
    )
    .await;

    let made = create(&gcal, &draft(morning())).await;

    assert!(
        matches!(made, Err(ProviderError::Transient { .. })),
        "{made:?}"
    );
    assert_eq!(methods(&sent(&gcal).await), ["POST"]);
}

#[tokio::test]
async fn a_timed_create_in_a_zone_jiff_cannot_load_is_permanent_and_sends_nothing() {
    let gcal = Gcal::start().await;

    let made = (gcal.provider())
        .create(CALENDAR, &draft(morning()), "Mars/Olympus_Mons", KEY)
        .await;

    let refused = ProviderError::Permanent {
        message: UNKNOWN_ZONE.into(),
        detail: None,
    };
    assert_eq!(made, Err(refused));
    assert_eq!(gcal.requests().await, 0);
}

#[tokio::test]
async fn a_calendar_or_key_that_would_not_stay_one_segment_is_refused_with_no_request() {
    let gcal = Gcal::start().await;
    let provider = gcal.provider();

    for calendar in ["", ".", ".."] {
        let made = provider
            .create(calendar, &draft(morning()), LOS_ANGELES, KEY)
            .await;
        assert_eq!(made, Err(ProviderError::permanent(BAD_ID)), "{calendar:?}");
        let found = provider.created(calendar, KEY).await;
        assert_eq!(found, Err(ProviderError::permanent(BAD_ID)), "{calendar:?}");
    }
    assert_eq!(
        provider.created(CALENDAR, "..").await,
        Err(ProviderError::permanent(BAD_ID))
    );
    assert_eq!(gcal.requests().await, 0);
}

#[tokio::test]
async fn the_lookup_reports_live_gone_and_absent() {
    let gcal = Gcal::start().await;
    answer(&gcal, "GET", &event_at("live0"), 200, timed_event("live0")).await;
    let cancelled = json!({"id": "gone0", "status": "cancelled"});
    answer(&gcal, "GET", &event_at("gone0"), 200, cancelled).await;
    answer(
        &gcal,
        "GET",
        &event_at("stub0"),
        200,
        json!({"id": "stub0"}),
    )
    .await;
    let missing = errors_shape(404, "notFound", "Not Found");
    answer(&gcal, "GET", &event_at("absent0"), 404, missing).await;
    let provider = gcal.provider();

    assert_eq!(
        provider.created(CALENDAR, "live0").await,
        Ok(KeyLookup::Live("live0".into()))
    );
    assert_eq!(
        provider.created(CALENDAR, "gone0").await,
        Ok(KeyLookup::Gone)
    );
    assert_eq!(
        provider.created(CALENDAR, "stub0").await,
        Ok(KeyLookup::Gone)
    );
    assert_eq!(
        provider.created(CALENDAR, "absent0").await,
        Ok(KeyLookup::Absent)
    );
    assert!(
        sent(&gcal)
            .await
            .iter()
            .all(|request| request.method == "GET")
    );
}

#[tokio::test]
async fn a_lookup_answered_503_is_returned_as_transient() {
    let gcal = Gcal::start().await;
    let busy = errors_shape(503, "backendError", "Backend Error");
    answer(&gcal, "GET", &event_at(KEY), 503, busy).await;

    let found = gcal.provider().created(CALENDAR, KEY).await;

    assert!(
        matches!(found, Err(ProviderError::Transient { .. })),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_lookup_is_retried_after_a_503_and_then_reads_the_event() {
    let gcal = Gcal::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(StatusCode::SERVICE_UNAVAILABLE))
        .up_to_n_times(1)
        .mount(&gcal.server)
        .await;
    answer(&gcal, "GET", &event_at(KEY), 200, timed_event(KEY)).await;

    let found = gcal.provider().created(CALENDAR, KEY).await;

    assert_eq!(found, Ok(KeyLookup::Live(KEY.to_string())));
    assert_eq!(methods(&sent(&gcal).await), ["GET", "GET"]);
}

#[tokio::test]
async fn a_lookup_answered_with_something_other_than_an_event_is_an_error_not_an_answer() {
    let gcal = Gcal::start().await;
    let not_an_event = json!(["not", "an", "event"]);
    answer(&gcal, "GET", &event_at(KEY), 200, not_an_event).await;

    let found = gcal.provider().created(CALENDAR, KEY).await;

    assert!(
        matches!(&found, Err(ProviderError::Permanent { message, .. })
            if message == UNREADABLE),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_series_delete_deletes_the_series_and_tells_the_guests() {
    let gcal = Gcal::start().await;
    answer(&gcal, "DELETE", &event_at("s1"), 204, json!(null)).await;

    let series = target("s1_20251008T153000Z", Some("s1"), ChangeScope::Series);
    assert_eq!(gcal.provider().delete(&series).await, Ok(()));

    let seen = sent(&gcal).await;
    assert_eq!(methods(&seen), ["DELETE"]);
    assert_eq!(
        (seen[0].path.as_str(), seen[0].query.as_deref()),
        (event_at("s1").as_str(), Some("sendUpdates=all"))
    );
    assert_eq!(seen[0].body, None);
}

#[tokio::test]
async fn a_lone_event_is_deleted_by_its_id() {
    let gcal = Gcal::start().await;
    answer(&gcal, "DELETE", &event_at("e1"), 204, json!(null)).await;

    let lone = target("e1", None, ChangeScope::One);
    assert_eq!(gcal.provider().delete(&lone).await, Ok(()));

    let seen = sent(&gcal).await;
    assert_eq!(methods(&seen), ["DELETE"]);
    assert_eq!(seen[0].query.as_deref(), Some("sendUpdates=all"));
}

#[tokio::test]
async fn an_occurrence_is_cancelled_by_a_patch_without_if_match() {
    let gcal = Gcal::start().await;
    let instance = "s1_20251008T153000Z";
    answer(
        &gcal,
        "PATCH",
        &event_at(instance),
        200,
        timed_event(instance),
    )
    .await;

    let occurrence = target(instance, Some("s1"), ChangeScope::One);
    assert_eq!(gcal.provider().delete(&occurrence).await, Ok(()));

    let expected = Sent {
        method: "PATCH".into(),
        path: event_at(instance),
        query: Some("sendUpdates=all".into()),
        if_match: None,
        body: Some(json!({"status": "cancelled"})),
    };
    assert_eq!(sent(&gcal).await, [expected]);
}

#[tokio::test]
async fn a_delete_is_retried_on_a_503() {
    let gcal = Gcal::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(StatusCode::SERVICE_UNAVAILABLE))
        .up_to_n_times(1)
        .mount(&gcal.server)
        .await;
    answer(&gcal, "DELETE", &event_at("e1"), 204, json!(null)).await;

    let lone = target("e1", None, ChangeScope::One);
    assert_eq!(gcal.provider().delete(&lone).await, Ok(()));
    assert_eq!(methods(&sent(&gcal).await), ["DELETE", "DELETE"]);
}

#[tokio::test]
async fn a_delete_of_an_event_already_gone_is_not_found() {
    for status in [404, 410] {
        let gcal = Gcal::start().await;
        let gone = errors_shape(status, "deleted", "Resource has been deleted");
        answer(&gcal, "DELETE", &event_at("e1"), status, gone.clone()).await;
        answer(&gcal, "PATCH", &event_at("e1"), status, gone).await;
        let provider = gcal.provider();

        let lone = target("e1", None, ChangeScope::One);
        assert_eq!(
            provider.delete(&lone).await,
            Err(ProviderError::NotFound),
            "{status}"
        );
        let occurrence = target("e1", Some("s1"), ChangeScope::One);
        assert_eq!(
            provider.delete(&occurrence).await,
            Err(ProviderError::NotFound),
            "{status}"
        );
    }
}
