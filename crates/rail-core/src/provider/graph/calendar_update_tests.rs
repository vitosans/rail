//! Changing an event through Graph against fake Microsoft Graph: the fresh read and what it
//! refuses, the checks before any request (a description beside a meeting, an all-day zone, a
//! meeting already there), the conditional `PATCH` sent once, the two `PATCH`es of a
//! description and a meeting, and Graph's refusals.

use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventChanges, EventTimes, MeetingKind};
use crate::calendar::model::Role;
use crate::calendar::provider_rules::no_microsoft_zone;
use crate::ops::calendar::UNKNOWN_ZONE;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, EventTarget, FreshEvent};
use crate::provider::gcal::fixtures::with;
use crate::provider::graph::calendar::GRAPH_CALENDAR_CONSENT;
use crate::provider::graph::calendar_body::meeting_body;
use crate::provider::graph::calendar_body::update_body_tests::{
    guest, moved, text, thursday_morning,
};
use crate::provider::graph::calendar_body_tests::{LOS_ANGELES, TROLL, morning, wednesday};
use crate::provider::graph::calendar_edit_tests::{answer, seen};
use crate::provider::graph::calendar_event_tests::{graph_event, moved_event};
use crate::provider::graph::calendar_tests::{CALENDAR, calendar_at};
use crate::provider::graph::fixtures::ROOT;

const EVENT: &str = "AAMkADev1=";
const SERIES: &str = "AAMkADser=";
/// The etag `graph_event` carries, and one a first `PATCH` answers with.
const ETAG: &str = "W/\"DwAAABYAAAA\"";
const SAVED: &str = "W/\"DwAAABYAAAB\"";
/// A Teams join link, with a path, as `https_link` writes one.
const JOIN: &str = "https://teams.example/join/abc";
const TEAMS_DESCRIPTION: &str = "Microsoft 365 keeps a Teams meeting's join details in its \
    description, so Rail cannot change the description of an event with a meeting link.";

fn event_at(id: &str) -> String {
    format!("{ROOT}/me/events/{id}")
}

/// The event alone, as a change to one event addresses it.
fn one() -> EventTarget {
    EventTarget {
        calendar_remote: CALENDAR.into(),
        event_remote: EVENT.into(),
        series_remote: None,
        scope: ChangeScope::One,
    }
}

/// An occurrence of `SERIES`, as a change to the whole series addresses it.
fn series() -> EventTarget {
    EventTarget {
        event_remote: "AAMkADocc=".into(),
        series_remote: Some(SERIES.into()),
        scope: ChangeScope::Series,
        ..one()
    }
}

/// `id` with a Teams meeting whose description is `body`.
fn with_meeting(id: &str, body: &str) -> Value {
    let fields = json!({
        "isOnlineMeeting": true,
        "onlineMeeting": {"joinUrl": JOIN},
        "body": {"contentType": "text", "content": body},
    });
    with(graph_event(id), fields)
}

/// A fake serving `event` at `id`'s path and answering each `PATCH` there with `patched`.
async fn fake(id: &str, event: Value, patched: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    answer(&server, "GET", &event_at(id), 200, event).await;
    Mock::given(method("PATCH"))
        .and(path(event_at(id)))
        .respond_with(patched)
        .mount(&server)
        .await;
    server
}

/// A `PATCH`'s answer naming the version Graph saved.
fn saved(etag: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"id": EVENT, "@odata.etag": etag}))
}

async fn read(server: &MockServer, target: &EventTarget) -> Result<FreshEvent, ProviderError> {
    CalendarProvider::event(&calendar_at(server), target).await
}

/// Read the event `target` addresses, then send `changes` to it.
async fn change(
    server: &MockServer,
    target: &EventTarget,
    changes: &EventChanges,
) -> Result<(), ProviderError> {
    let calendar = calendar_at(server);
    let fresh = CalendarProvider::event(&calendar, target).await?;
    calendar.update(target, changes, LOS_ANGELES, &fresh).await
}

/// Every `PATCH` the fake received: its `If-Match` and its body.
async fn patches(server: &MockServer) -> Vec<(Option<String>, Value)> {
    let requests = server.received_requests().await.unwrap();
    let patch = requests.iter().filter(|r| r.method == "PATCH");
    let tag = |r: &wiremock::Request| {
        r.headers
            .get("If-Match")
            .map(|v| v.to_str().unwrap().into())
    };
    patch
        .map(|r| (tag(r), serde_json::from_slice(&r.body).unwrap()))
        .collect()
}

fn permanent(message: &str) -> ProviderError {
    ProviderError::Permanent {
        message: message.into(),
        detail: None,
    }
}

fn graph_error(status: u16, code: &str, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_json(json!({"error": {"code": code, "message": message}}))
}

fn retitled() -> EventChanges {
    EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    }
}

#[tokio::test]
async fn the_fresh_read_asks_for_the_views_fields_and_the_meeting_in_utc_as_text() {
    let event = with(graph_event(EVENT), json!({"isOnlineMeeting": false}));
    let server = fake(EVENT, event.clone(), saved(SAVED)).await;

    let fresh = read(&server, &one()).await.unwrap();

    assert_eq!((fresh.etag.as_str(), fresh.has_meeting), (ETAG, false));
    assert_eq!(fresh.event.summary, "Planning");
    assert_eq!(fresh.raw, event);
    let requests = seen(&server).await;
    assert_eq!(requests.len(), 1);
    let fields = "id,seriesMasterId,iCalUId,subject,location,body,isAllDay,start,end,\
        originalStartTimeZone,isCancelled,isOrganizer,responseStatus,organizer,attendees,\
        onlineMeeting,isOnlineMeeting";
    assert_eq!(
        requests[0].query,
        [("$select".to_string(), fields.to_string())]
    );
    let prefer =
        "IdType=\"ImmutableId\", outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"";
    assert_eq!(requests[0].prefer, prefer);
}

#[tokio::test]
async fn a_moved_all_day_event_is_read_again_in_its_own_zone_as_a_view_would() {
    let server = MockServer::start().await;
    let ends = json!({
        "start": {"dateTime": "2026-12-24T00:00:00.0000000", "timeZone": "Pacific Standard Time"},
        "end": {"dateTime": "2026-12-26T00:00:00.0000000", "timeZone": "Pacific Standard Time"},
    });
    Mock::given(method("GET"))
        .and(path(event_at(EVENT)))
        .and(query_param("$select", "start,end"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ends))
        .mount(&server)
        .await;
    let moved_view = moved_event(EVENT, json!("Pacific Standard Time"));
    answer(&server, "GET", &event_at(EVENT), 200, moved_view).await;

    let fresh = read(&server, &one()).await.unwrap();

    let days = crate::calendar::model::EventTime::AllDay {
        start: "2026-12-24".parse().unwrap(),
        end: "2026-12-26".parse().unwrap(),
    };
    assert_eq!(fresh.event.time, days);
}

#[tokio::test]
async fn a_cancelled_event_is_not_found_and_one_rail_cannot_read_or_untagged_is_refused() {
    let cancelled = with(graph_event(EVENT), json!({"isCancelled": true}));
    let server = fake(EVENT, cancelled, saved(SAVED)).await;
    assert_eq!(read(&server, &one()).await, Err(ProviderError::NotFound));
    let local =
        json!({"start": {"dateTime": "2026-12-03T09:00:00", "timeZone": "Pacific Standard Time"}});
    let server = fake(EVENT, with(graph_event(EVENT), local), saved(SAVED)).await;
    let words = "Microsoft 365 sent this event in a form Rail cannot read";
    assert_eq!(read(&server, &one()).await, Err(permanent(words)));
    let mut untagged = graph_event(EVENT);
    untagged.as_object_mut().unwrap().remove("@odata.etag");
    let server = fake(EVENT, untagged, saved(SAVED)).await;
    let words = "Microsoft 365 sent the event without its version tag, so Rail cannot change it";
    assert_eq!(read(&server, &one()).await, Err(permanent(words)));
    let empty = with(graph_event(EVENT), json!({"@odata.etag": ""}));
    let server = fake(EVENT, empty, saved(SAVED)).await;
    assert_eq!(
        change(&server, &one(), &retitled()).await,
        Err(permanent(words))
    );
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");
}

#[tokio::test]
async fn an_id_graph_did_not_give_is_refused_before_any_request() {
    let server = fake(EVENT, graph_event(EVENT), saved(SAVED)).await;
    let fresh = read(&server, &one()).await.unwrap();
    let odd = EventTarget {
        event_remote: "../me".into(),
        ..one()
    };
    let words = "an event id is not one Rail sends to Microsoft 365";
    assert_eq!(read(&server, &odd).await, Err(permanent(words)));
    let calendar = calendar_at(&server);
    let sent = calendar
        .update(&odd, &retitled(), LOS_ANGELES, &fresh)
        .await;
    assert_eq!(sent, Err(permanent(words)));
    assert_eq!(seen(&server).await.len(), 1, "only the first read");
}

#[tokio::test]
async fn a_consent_refusal_on_the_read_and_on_the_patch_names_calendar_consent() {
    let denied = || graph_error(403, "ErrorAccessDenied", "Access is denied.");
    let consent = ProviderError::Permanent {
        message: GRAPH_CALENDAR_CONSENT.into(),
        detail: Some("ErrorAccessDenied: Access is denied.".into()),
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(denied())
        .mount(&server)
        .await;
    assert_eq!(read(&server, &one()).await, Err(consent.clone()));
    let server = fake(EVENT, graph_event(EVENT), denied()).await;
    assert_eq!(change(&server, &one(), &retitled()).await, Err(consent));
}

#[tokio::test]
async fn the_patch_carries_if_match_and_is_sent_once_on_a_503() {
    let busy = graph_error(503, "ServiceUnavailable", "busy");
    let server = fake(EVENT, graph_event(EVENT), busy).await;

    let sent = change(&server, &one(), &retitled()).await;

    assert!(
        matches!(sent, Err(ProviderError::Transient { .. })),
        "{sent:?}"
    );
    let expected = (Some(ETAG.to_string()), json!({"subject": "Review"}));
    assert_eq!(patches(&server).await, [expected]);
}

#[tokio::test]
async fn a_changed_copy_is_a_conflict() {
    let refused = graph_error(
        412,
        "ErrorIrresolvableConflict",
        "The change key does not match.",
    );
    let server = fake(EVENT, graph_event(EVENT), refused).await;
    assert_eq!(
        change(&server, &one(), &retitled()).await,
        Err(ProviderError::Conflict)
    );
}

/// A new description and a Teams meeting in one change.
fn agenda_and_teams() -> EventChanges {
    EventChanges {
        description: Some(text("", "Agenda")),
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    }
}

#[tokio::test]
async fn a_description_and_a_meeting_go_as_two_patches_the_second_on_the_firsts_etag() {
    let server = fake(EVENT, graph_event(EVENT), saved(SAVED)).await;
    let everything = EventChanges {
        title: Some(text("Planning", "Review")),
        times: Some(moved(morning(), thursday_morning())),
        added: vec![guest("ana@example.com", Some("Ana Ruiz"), Role::Optional)],
        ..agenda_and_teams()
    };

    assert_eq!(change(&server, &one(), &everything).await, Ok(()));

    let utc = |wall: &str| json!({"dateTime": wall, "timeZone": "UTC"});
    let ana = json!({"emailAddress": {"address": "ana@example.com", "name": "Ana Ruiz"},
                     "type": "optional"});
    let first = json!({
        "subject": "Review",
        "start": utc("2025-10-09T17:00:00"),
        "end": utc("2025-10-09T18:00:00"),
        "attendees": [ana],
        "body": {"contentType": "text", "content": "Agenda"},
    });
    let expected = [
        (Some(ETAG.to_string()), first),
        (Some(SAVED.to_string()), meeting_body()),
    ];
    assert_eq!(patches(&server).await, expected);
}

#[tokio::test]
async fn a_whole_series_change_reads_and_patches_the_series_master() {
    let server = fake(SERIES, graph_event(SERIES), saved(SAVED)).await;

    assert_eq!(change(&server, &series(), &retitled()).await, Ok(()));

    let paths: Vec<String> = seen(&server).await.into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [event_at(SERIES), event_at(SERIES)]);
    let expected = (Some(ETAG.to_string()), json!({"subject": "Review"}));
    assert_eq!(patches(&server).await, [expected]);
}

#[tokio::test]
async fn a_guest_change_sends_the_events_own_list_rebuilt_with_the_new_guest_last() {
    let status = json!({"response": "accepted", "time": "2025-10-01T00:00:00Z"});
    let zoe = json!({"address": "zoe@example.com", "name": "Zoe Ng"});
    let room = json!({"address": "room4@example.com", "name": "Room 4"});
    let listed = json!({"attendees": [
        {"type": "required", "status": status, "emailAddress": zoe},
        {"type": "optional", "emailAddress": {"address": "adam@example.com"}},
        {"type": "resource", "status": status, "emailAddress": room},
    ]});
    let server = fake(EVENT, with(graph_event(EVENT), listed), saved(SAVED)).await;
    let added = EventChanges {
        added: vec![guest("ana@example.com", None, Role::Required)],
        ..EventChanges::default()
    };

    assert_eq!(change(&server, &one(), &added).await, Ok(()));

    let attendees = json!([
        {"emailAddress": zoe, "type": "required"},
        {"emailAddress": {"address": "adam@example.com"}, "type": "optional"},
        {"emailAddress": room, "type": "resource"},
        {"emailAddress": {"address": "ana@example.com"}, "type": "required"},
    ]);
    let expected = (Some(ETAG.to_string()), json!({"attendees": attendees}));
    assert_eq!(patches(&server).await, [expected]);
}

#[tokio::test]
async fn a_first_answer_without_a_version_is_transient_and_sends_no_second_patch() {
    let unsaved = "Microsoft 365 did not say which version it saved; Rail tries again";
    for answer in [
        ResponseTemplate::new(200).set_body_json(json!({"id": EVENT})),
        ResponseTemplate::new(200).set_body_string("not json"),
        saved(""),
    ] {
        let server = fake(EVENT, graph_event(EVENT), answer).await;
        let sent = change(&server, &one(), &agenda_and_teams()).await;
        assert_eq!(sent, Err(ProviderError::transient(unsaved)));
        assert_eq!(patches(&server).await.len(), 1);
    }
}

#[tokio::test]
async fn a_503_on_the_second_patch_leaves_the_first_sent_and_is_transient() {
    let server = MockServer::start().await;
    answer(&server, "GET", &event_at(EVENT), 200, graph_event(EVENT)).await;
    Mock::given(method("PATCH"))
        .respond_with(saved(SAVED))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .respond_with(graph_error(503, "ServiceUnavailable", "busy"))
        .mount(&server)
        .await;

    let sent = change(&server, &one(), &agenda_and_teams()).await;

    assert!(
        matches!(sent, Err(ProviderError::Transient { .. })),
        "{sent:?}"
    );
    let tags: Vec<Option<String>> = patches(&server).await.into_iter().map(|p| p.0).collect();
    assert_eq!(tags, [Some(ETAG.to_string()), Some(SAVED.to_string())]);
}

#[tokio::test]
async fn a_description_change_beside_a_meeting_the_event_has_is_refused_with_no_patch() {
    let body = format!("Planning\nJoin: {JOIN}");
    let server = fake(EVENT, with_meeting(EVENT, &body), saved(SAVED)).await;
    let changes = EventChanges {
        description: Some(text("Planning", "Planning, revised")),
        ..EventChanges::default()
    };

    assert_eq!(
        change(&server, &one(), &changes).await,
        Err(permanent(TEAMS_DESCRIPTION))
    );
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");
}

#[tokio::test]
async fn a_series_resend_finding_the_description_and_its_join_text_there_sends_nothing() {
    let body = format!("Agenda\nJoin the meeting: {JOIN}\nMeeting ID: 1");
    let server = fake(SERIES, with_meeting(SERIES, &body), saved(SAVED)).await;

    assert_eq!(
        change(&server, &series(), &agenda_and_teams()).await,
        Ok(())
    );

    let paths: Vec<String> = seen(&server).await.into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        [event_at(SERIES)],
        "the read of the series, and nothing sent"
    );
}

#[tokio::test]
async fn a_series_resend_that_clears_or_finds_a_longer_description_is_refused() {
    let joined = format!("Agenda\nJoin: {JOIN}");
    let join_alone = format!("\nJoin: {JOIN}");
    let longer = format!("Agenda and more\nJoin: {JOIN}");
    let cleared = || EventChanges {
        description: Some(text("Agenda", "")),
        ..agenda_and_teams()
    };
    let no_meeting = EventChanges {
        meeting: None,
        ..agenda_and_teams()
    };
    let cases = [
        (&joined, cleared()),
        (&join_alone, cleared()),
        (&longer, agenda_and_teams()),
        (&joined, no_meeting),
    ];
    for (body, changes) in cases {
        let server = fake(SERIES, with_meeting(SERIES, body), saved(SAVED)).await;
        let sent = change(&server, &series(), &changes).await;
        assert_eq!(sent, Err(permanent(TEAMS_DESCRIPTION)), "{body}");
        assert_eq!(patches(&server).await.len(), 0, "no PATCH");
    }
}

/// A series change that cuts lines off the description is refused while the copy holds the old
/// description with join text after it, though that starts with the new one.
#[tokio::test]
async fn a_series_resend_finding_the_old_description_and_its_join_text_is_refused() {
    let body = format!("Agenda\nextra\n\nJoin the meeting: {JOIN}");
    let server = fake(SERIES, with_meeting(SERIES, &body), saved(SAVED)).await;
    let shortened = EventChanges {
        description: Some(text("Agenda\nextra", "Agenda")),
        ..agenda_and_teams()
    };

    let sent = change(&server, &series(), &shortened).await;

    assert_eq!(sent, Err(permanent(TEAMS_DESCRIPTION)));
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");
}

#[tokio::test]
async fn an_all_day_date_change_in_a_zone_with_no_windows_name_is_refused_with_no_patch() {
    let server = fake(EVENT, graph_event(EVENT), saved(SAVED)).await;
    let fresh = read(&server, &one()).await.unwrap();
    let friday = crate::calendar::event::EventTimes::AllDay {
        start_date: "2025-10-10".into(),
        end_date: "2025-10-11".into(),
    };
    let changes = EventChanges {
        times: Some(moved(wednesday(), friday)),
        ..EventChanges::default()
    };

    let calendar = calendar_at(&server);
    let sent = calendar.update(&one(), &changes, TROLL, &fresh).await;

    assert_eq!(sent, Err(permanent(&no_microsoft_zone(TROLL))));
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");
}

/// The 10th of October 2025, all day.
fn friday() -> EventTimes {
    EventTimes::AllDay {
        start_date: "2025-10-10".into(),
        end_date: "2025-10-11".into(),
    }
}

#[tokio::test]
async fn the_description_check_comes_before_the_zone_check_and_an_unknown_zone_gives_its_words() {
    let body = format!("Planning\nJoin: {JOIN}");
    let server = fake(EVENT, with_meeting(EVENT, &body), saved(SAVED)).await;
    let fresh = read(&server, &one()).await.unwrap();
    let both = EventChanges {
        description: Some(text("Planning", "Planning, revised")),
        times: Some(moved(wednesday(), friday())),
        ..EventChanges::default()
    };
    let calendar = calendar_at(&server);
    let sent = calendar.update(&one(), &both, TROLL, &fresh).await;
    assert_eq!(sent, Err(permanent(TEAMS_DESCRIPTION)));
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");

    let server = fake(EVENT, graph_event(EVENT), saved(SAVED)).await;
    let fresh = read(&server, &one()).await.unwrap();
    let all_day = EventChanges {
        times: Some(moved(wednesday(), friday())),
        ..EventChanges::default()
    };
    let calendar = calendar_at(&server);
    let sent = (calendar.update(&one(), &all_day, "Mars/Olympus_Mons", &fresh)).await;
    assert_eq!(sent, Err(permanent(UNKNOWN_ZONE)));
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");
}

#[tokio::test]
async fn is_online_meeting_alone_says_whether_the_event_has_a_meeting() {
    let flagged = json!({"isOnlineMeeting": true, "onlineMeeting": null});
    let server = fake(EVENT, with(graph_event(EVENT), flagged), saved(SAVED)).await;
    let meeting = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };
    let described = EventChanges {
        description: Some(text("Agenda\n- budget", "Agenda")),
        ..EventChanges::default()
    };

    assert!(read(&server, &one()).await.unwrap().has_meeting);
    assert_eq!(change(&server, &one(), &meeting).await, Ok(()));
    let refused = change(&server, &one(), &described).await;
    assert_eq!(refused, Err(permanent(TEAMS_DESCRIPTION)));
    assert_eq!(patches(&server).await.len(), 0, "no PATCH");

    let linked = json!({"isOnlineMeeting": false, "onlineMeeting": {"joinUrl": JOIN}});
    let server = fake(EVENT, with(graph_event(EVENT), linked), saved(SAVED)).await;
    assert!(!read(&server, &one()).await.unwrap().has_meeting);
}

#[tokio::test]
async fn a_timed_change_goes_in_utc_and_needs_no_zone_rail_can_load() {
    let server = fake(EVENT, graph_event(EVENT), saved(SAVED)).await;
    let fresh = read(&server, &one()).await.unwrap();
    let changes = EventChanges {
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };

    let calendar = calendar_at(&server);
    let sent = calendar
        .update(&one(), &changes, "Mars/Olympus_Mons", &fresh)
        .await;

    assert_eq!(sent, Ok(()));
    let utc = |wall: &str| json!({"dateTime": wall, "timeZone": "UTC"});
    let times = json!({"start": utc("2025-10-09T17:00:00"), "end": utc("2025-10-09T18:00:00")});
    assert_eq!(patches(&server).await, [(Some(ETAG.to_string()), times)]);
}

#[tokio::test]
async fn a_meeting_the_event_has_is_not_asked_for_again() {
    let body = format!("Planning\nJoin: {JOIN}");
    let server = fake(EVENT, with_meeting(EVENT, &body), saved(SAVED)).await;
    let both = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..retitled()
    };
    let meeting = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };

    assert_eq!(change(&server, &one(), &both).await, Ok(()));
    assert_eq!(change(&server, &one(), &meeting).await, Ok(()));

    let expected = (Some(ETAG.to_string()), json!({"subject": "Review"}));
    assert_eq!(patches(&server).await, [expected]);
}

#[tokio::test]
async fn an_occurrence_moved_past_its_neighbour_is_permanent_in_rails_words() {
    let message = "Cannot move an occurrence past the next occurrence.";
    let refused = graph_error(400, "ErrorOccurrenceCrossingBoundary", message);
    let server = fake(EVENT, graph_event(EVENT), refused).await;
    let occurrence = EventTarget {
        series_remote: Some(SERIES.into()),
        scope: ChangeScope::One,
        ..one()
    };

    let sent = change(&server, &occurrence, &retitled()).await;

    let words = "Microsoft 365 cannot move one occurrence onto or past the day of the occurrence \
        before or after it.";
    let expected = ProviderError::Permanent {
        message: words.into(),
        detail: Some(format!("ErrorOccurrenceCrossingBoundary: {message}")),
    };
    assert_eq!(sent, Err(expected));
    let paths: Vec<String> = seen(&server).await.into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [event_at(EVENT), event_at(EVENT)]);
}

#[tokio::test]
async fn a_refused_meeting_provider_is_permanent_with_graphs_words_as_the_detail() {
    let message = "The online meeting provider is not supported for this mailbox.";
    let refused = graph_error(400, "ErrorInvalidArgument", message);
    let server = fake(EVENT, graph_event(EVENT), refused).await;
    let meeting = EventChanges {
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    };

    let sent = change(&server, &one(), &meeting).await;

    let expected = ProviderError::Permanent {
        message: "Microsoft 365 refused the request (HTTP 400)".into(),
        detail: Some(format!("ErrorInvalidArgument: {message}")),
    };
    assert_eq!(sent, Err(expected));
}
