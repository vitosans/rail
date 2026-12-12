//! Changing an event in fake Google Calendar: the fresh read and what it refuses, whether a
//! meeting is already there, and the conditional `PATCH` with the guests told.

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use super::body_tests::{LOS_ANGELES, morning};
use super::edit_tests::{Sent, answer, event_at, sent, target};
use super::fixtures::{Gcal, errors_shape, timed_event, with};
use super::update_body_tests::{guest, moved, text, thursday_morning};
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventChanges, MeetingKind};
use crate::calendar::model::Role;
use crate::ops::calendar::UNKNOWN_ZONE;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, EventTarget, FreshEvent};

const EVENT: &str = "planning1";
const SERIES: &str = "weekly1";
/// The etag `timed_event` gives `EVENT`.
const ETAG: &str = "\"etag-planning1\"";

/// The event alone, as a change to one event addresses it.
fn one() -> EventTarget {
    target(EVENT, None, ChangeScope::One)
}

/// Three guests the changes in these tests never name, one with a field Rail does not know.
fn three() -> Value {
    json!([
        {"email": "zoe@example.com", "responseStatus": "accepted", "additionalGuests": 2},
        {"email": "adam@example.com", "optional": true, "responseStatus": "tentative"},
        {"email": "room4@resource.example.com", "resource": true, "responseStatus": "accepted"},
    ])
}

/// `EVENT` with its three guests and `fields` over them.
fn planning(fields: Value) -> Value {
    with(
        with(timed_event(EVENT), json!({"attendees": three()})),
        fields,
    )
}

/// A fake serving `event` as `EVENT` and answering its `PATCH` with `status`.
async fn serving(event: Value, status: u16) -> Gcal {
    let gcal = Gcal::start().await;
    answer(&gcal, "GET", &event_at(EVENT), 200, event).await;
    answer(
        &gcal,
        "PATCH",
        &event_at(EVENT),
        status,
        json!({"id": EVENT}),
    )
    .await;
    gcal
}

async fn read(gcal: &Gcal) -> Result<FreshEvent, ProviderError> {
    gcal.provider().event(&one()).await
}

async fn update(gcal: &Gcal, changes: &EventChanges) -> Result<(), ProviderError> {
    let fresh = read(gcal).await?;
    gcal.provider()
        .update(&one(), changes, LOS_ANGELES, &fresh)
        .await
}

async fn patches(gcal: &Gcal) -> Vec<Sent> {
    let all = sent(gcal).await;
    all.into_iter().filter(|r| r.method == "PATCH").collect()
}

fn permanent(message: &str) -> ProviderError {
    ProviderError::Permanent {
        message: message.into(),
        detail: None,
    }
}

#[tokio::test]
async fn a_fresh_read_maps_the_event_and_keeps_its_etag_and_its_json_as_received() {
    let event = planning(json!({"summary": "Planning"}));
    let gcal = serving(event.clone(), 200).await;

    let fresh = read(&gcal).await.unwrap();

    assert_eq!(fresh.event.remote_id, EVENT);
    assert_eq!(fresh.event.summary, "Planning");
    assert_eq!(fresh.event.attendees.len(), 3);
    assert_eq!((fresh.etag.as_str(), fresh.has_meeting), (ETAG, false));
    assert_eq!(fresh.raw, event);
    let seen = sent(&gcal).await;
    assert_eq!(
        (seen.len(), seen[0].path.as_str()),
        (1, event_at(EVENT).as_str())
    );
    assert_eq!(seen[0].query, None);
}

#[tokio::test]
async fn a_fresh_reads_debug_names_the_event_etag_and_meeting_and_no_event_text() {
    let fields = json!({"summary": "Quarterly layoffs", "description": "Secret plan",
                        "location": "Room 13"});
    let gcal = serving(planning(fields), 200).await;

    let shown = format!("{:?}", read(&gcal).await.unwrap());

    for text in [
        "Quarterly",
        "Secret",
        "Room 13",
        "zoe@example.com",
        "additionalGuests",
    ] {
        assert!(!shown.contains(text), "{shown}");
    }
    for field in [EVENT, "etag-planning1", "has_meeting: false"] {
        assert!(shown.contains(field), "{shown}");
    }
}

#[tokio::test]
async fn a_cancelled_event_and_a_working_location_entry_are_not_found() {
    for fields in [
        json!({"status": "cancelled"}),
        json!({"eventType": "workingLocation"}),
    ] {
        let gcal = serving(planning(fields.clone()), 200).await;
        assert_eq!(read(&gcal).await, Err(ProviderError::NotFound), "{fields}");
    }
}

#[tokio::test]
async fn an_event_rail_cannot_read_or_one_without_its_version_tag_is_refused() {
    let unreadable = planning(json!({"start": {"dateTime": "soon"}}));
    let gcal = serving(unreadable, 200).await;
    let words = "Google Calendar sent this event in a form Rail cannot read";
    assert_eq!(read(&gcal).await, Err(permanent(words)));
    let mut untagged = planning(json!({}));
    untagged.as_object_mut().unwrap().remove("etag");
    let gcal = serving(untagged, 200).await;
    let words = "Google Calendar sent the event without its version tag, so Rail cannot change it";
    assert_eq!(read(&gcal).await, Err(permanent(words)));
    let gcal = serving(planning(json!({"etag": ""})), 200).await;
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };
    assert_eq!(update(&gcal, &changes).await, Err(permanent(words)));
    assert_eq!(patches(&gcal).await, Vec::<Sent>::new());
}

#[tokio::test]
async fn an_id_that_would_not_stay_one_segment_is_refused_before_any_request() {
    let gcal = serving(planning(json!({})), 200).await;
    let fresh = read(&gcal).await.unwrap();
    let dots = target("..", None, ChangeScope::One);
    let words = "a calendar or event id is not one Rail sends to Google Calendar";
    assert_eq!(gcal.provider().event(&dots).await, Err(permanent(words)));
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };
    let provider = gcal.provider();
    let refused = provider.update(&dots, &changes, LOS_ANGELES, &fresh).await;
    assert_eq!(refused, Err(permanent(words)));
    assert_eq!(sent(&gcal).await.len(), 1, "only the first read");
}

#[tokio::test]
async fn a_meeting_is_there_with_a_video_entry_point_or_a_pending_or_successful_request() {
    let request = |status: &str| json!({"conferenceData": {"createRequest": {"status": {"statusCode": status}}}});
    let entry = |kind: &str| json!({"conferenceData": {"entryPoints": [{"entryPointType": kind, "uri": "https://x.example/1"}]}});
    let cases = [
        (entry("video"), true),
        (entry("phone"), false),
        (request("pending"), true),
        (request("success"), true),
        (request("failure"), false),
        (json!({}), false),
    ];
    for (fields, there) in cases {
        let gcal = serving(planning(fields.clone()), 200).await;
        assert_eq!(read(&gcal).await.unwrap().has_meeting, there, "{fields}");
    }
}

#[tokio::test]
async fn the_patch_carries_if_match_send_updates_and_every_guest_with_unknown_fields_kept() {
    let gcal = serving(planning(json!({})), 200).await;
    let changes = EventChanges {
        added: vec![guest("ana@example.com", Some("Ana Ruiz"), Role::Required)],
        ..EventChanges::default()
    };

    assert_eq!(update(&gcal, &changes).await, Ok(()));

    let mut guests = three();
    let added = json!({"email": "ana@example.com", "displayName": "Ana Ruiz"});
    guests.as_array_mut().unwrap().push(added);
    let expected = Sent {
        method: "PATCH".into(),
        path: event_at(EVENT),
        query: Some("sendUpdates=all".into()),
        if_match: Some(ETAG.into()),
        body: Some(json!({"attendees": guests})),
    };
    assert_eq!(patches(&gcal).await, [expected]);
}

#[tokio::test]
async fn a_meeting_asks_for_conference_data_under_a_new_request_id_each_call() {
    let gcal = serving(planning(json!({})), 200).await;
    let changes = EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };

    update(&gcal, &changes).await.unwrap();
    update(&gcal, &changes).await.unwrap();

    let sent = patches(&gcal).await;
    let query = Some("sendUpdates=all&conferenceDataVersion=1".to_string());
    assert_eq!((&sent[0].query, &sent[1].query), (&query, &query));
    let request =
        |patch: &Sent| patch.body.clone().unwrap()["conferenceData"]["createRequest"].clone();
    let (first, second) = (request(&sent[0]), request(&sent[1]));
    assert_eq!(
        first["conferenceSolutionKey"],
        json!({"type": "hangoutsMeet"})
    );
    let id = first["requestId"].as_str().unwrap();
    assert!(
        id.len() == 24 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
        "{id}"
    );
    assert_ne!(first["requestId"], second["requestId"]);
}

#[tokio::test]
async fn a_changed_copy_is_a_conflict_after_one_patch() {
    let refusal = errors_shape(412, "conditionNotMet", "Precondition Failed");
    let gcal = Gcal::start().await;
    answer(&gcal, "GET", &event_at(EVENT), 200, planning(json!({}))).await;
    answer(&gcal, "PATCH", &event_at(EVENT), 412, refusal).await;
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };

    assert_eq!(update(&gcal, &changes).await, Err(ProviderError::Conflict));
    assert_eq!(patches(&gcal).await.len(), 1);
}

#[tokio::test]
async fn a_patch_answered_503_is_tried_again() {
    let gcal = Gcal::start().await;
    answer(&gcal, "GET", &event_at(EVENT), 200, planning(json!({}))).await;
    Mock::given(method("PATCH"))
        .and(path(event_at(EVENT)))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&gcal.server)
        .await;
    answer(&gcal, "PATCH", &event_at(EVENT), 200, json!({"id": EVENT})).await;
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };

    assert_eq!(update(&gcal, &changes).await, Ok(()));
    assert_eq!(patches(&gcal).await.len(), 2);
}

#[tokio::test]
async fn timed_times_in_a_zone_jiff_cannot_load_are_refused_with_no_patch() {
    let gcal = serving(planning(json!({})), 200).await;
    let fresh = read(&gcal).await.unwrap();
    let changes = EventChanges {
        times: Some(moved(morning(), thursday_morning())),
        ..EventChanges::default()
    };

    let refused = gcal
        .provider()
        .update(&one(), &changes, "Mars/Olympus_Mons", &fresh)
        .await;

    assert_eq!(refused, Err(permanent(UNKNOWN_ZONE)));
    assert_eq!(patches(&gcal).await, Vec::<Sent>::new());
}

#[tokio::test]
async fn a_meeting_already_on_its_way_is_not_asked_for_again() {
    let pending = json!({"conferenceData": {"createRequest": {
        "requestId": "earlier", "status": {"statusCode": "pending"},
    }}});
    let gcal = serving(planning(pending), 200).await;
    let both = EventChanges {
        title: Some(text("Planning", "Review")),
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };

    update(&gcal, &both).await.unwrap();

    let sent = patches(&gcal).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].query.as_deref(), Some("sendUpdates=all"));
    assert_eq!(sent[0].body, Some(json!({"summary": "Review"})));
}

#[tokio::test]
async fn a_change_that_only_adds_a_meeting_already_there_sends_nothing() {
    let video = json!({"conferenceData": {"entryPoints": [{"entryPointType": "video"}]}});
    let gcal = serving(planning(video), 200).await;
    let meeting = EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };

    assert_eq!(update(&gcal, &meeting).await, Ok(()));
    assert_eq!(patches(&gcal).await, Vec::<Sent>::new());
}

#[tokio::test]
async fn a_change_refused_to_a_guest_who_is_not_the_organizer_is_permanent_in_rails_words() {
    let message = "You need to be the organizer to make this change.";
    let refusal = errors_shape(403, "forbiddenForNonOrganizer", message);
    let gcal = Gcal::start().await;
    answer(&gcal, "GET", &event_at(EVENT), 200, planning(json!({}))).await;
    answer(&gcal, "PATCH", &event_at(EVENT), 403, refusal).await;
    let changes = EventChanges {
        title: Some(text("Planning", "Review")),
        ..EventChanges::default()
    };

    let refused = update(&gcal, &changes).await;

    let expected = ProviderError::Permanent {
        message: "Google Calendar lets only the organizer change this event.".into(),
        detail: Some(message.into()),
    };
    assert_eq!(refused, Err(expected));
}

#[tokio::test]
async fn a_change_to_a_whole_series_reads_and_patches_the_series_own_event() {
    let gcal = Gcal::start().await;
    let master = with(
        timed_event(SERIES),
        json!({"recurrence": ["RRULE:FREQ=WEEKLY"]}),
    );
    answer(&gcal, "GET", &event_at(SERIES), 200, master).await;
    answer(
        &gcal,
        "PATCH",
        &event_at(SERIES),
        200,
        json!({"id": SERIES}),
    )
    .await;
    let series = target(
        "weekly1_20251008T153000Z",
        Some(SERIES),
        ChangeScope::Series,
    );
    let changes = EventChanges {
        title: Some(text("Standup", "Daily standup")),
        ..EventChanges::default()
    };

    let provider = gcal.provider();
    let fresh = provider.event(&series).await.unwrap();
    let sent_ok = provider
        .update(&series, &changes, LOS_ANGELES, &fresh)
        .await;

    assert_eq!(sent_ok, Ok(()));
    let paths: Vec<String> = sent(&gcal).await.into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [event_at(SERIES), event_at(SERIES)]);
    let expected = Sent {
        method: "PATCH".into(),
        path: event_at(SERIES),
        query: Some("sendUpdates=all".into()),
        if_match: Some("\"etag-weekly1\"".into()),
        body: Some(json!({"summary": "Daily standup"})),
    };
    assert_eq!(patches(&gcal).await, [expected]);
}
