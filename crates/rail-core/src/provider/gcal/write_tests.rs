//! Answering an invitation in fake Google Calendar: the read, the guest list written back on
//! condition of the event's etag, the answers that need no write, and the refusals.

use reqwest::StatusCode;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use super::body::{create_body, description_value};
use super::body_tests::{KEY, LOS_ANGELES, draft, morning};
use super::fixtures::{API_PATH, Gcal, errors_shape, timed_event, with};
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventChanges, TextChange};
use crate::calendar::field_check::{FieldCheck, field_check};
use crate::calendar::model::Answer;
use crate::ops::Untrusted;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, EventTarget};
use crate::provider::graph::GraphCalendar;
use crate::provider::http::Dialect;
use crate::provider::mock::calendar::MockCalendar;

const NOT_A_GUEST: &str = "Google Calendar does not list you as a guest of this event, so Rail cannot answer it. You may have been invited through a group or another address.";
const KEPT_CHANGING: &str = "Google Calendar kept changing the event; Rail tries again later";
const BAD_ID: &str = "a calendar or event id is not one Rail sends to Google Calendar";
const NO_ETAG: &str =
    "Google Calendar sent the event without its version tag, so Rail cannot answer it";

/// One PATCH as the fake received it.
#[derive(Debug, PartialEq)]
struct Patch {
    if_match: Option<String>,
    query: Option<String>,
    body: Value,
}

/// The occurrence `event` of the calendar `calendar`, answered on its own.
fn target(calendar: &str, event: &str) -> EventTarget {
    EventTarget {
        calendar_remote: calendar.into(),
        event_remote: event.into(),
        series_remote: None,
        scope: ChangeScope::One,
    }
}

/// The event's path as sent (`calendar` and `event` already encoded).
fn event_path(calendar: &str, event: &str) -> String {
    format!("{API_PATH}/calendars/{calendar}/events/{event}")
}

/// The organizer, the user (who has answered `mine`, with `comment` if any), and another
/// guest bringing two people, with fields Rail does not read.
fn guests(mine: &str, comment: Option<&str>) -> Value {
    let mut me = json!({"email": "me@example.com", "self": true, "responseStatus": mine});
    if let Some(comment) = comment {
        me["comment"] = json!(comment);
    }
    json!([
        {"email": "boss@example.com", "organizer": true, "responseStatus": "accepted",
         "displayName": "Boss"},
        me,
        {"email": "pal@example.com", "responseStatus": "tentative", "additionalGuests": 2,
         "comment": "bringing two", "optional": true},
    ])
}

/// The event `id` with the guest list `guests`.
fn invited(id: &str, guests: Value) -> Value {
    let mut event = timed_event(id);
    event["attendees"] = guests;
    event
}

/// The guest list `guests` as the PATCH body.
fn patched(guests: Value) -> Value {
    Value::Object([("attendees".to_string(), guests)].into_iter().collect())
}

async fn serve_event(gcal: &Gcal, at: &str, event: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(event))
        .mount(&gcal.server)
        .await;
}

/// Answer each PATCH to `at` with `status`: the next `times` of them, or all with `None`.
async fn answer_patch(gcal: &Gcal, at: &str, status: StatusCode, times: Option<u64>) {
    let body = match status {
        StatusCode::OK => json!({"kind": "calendar#event"}),
        _ => errors_shape(status.as_u16(), "conditionNotMet", "refused"),
    };
    let mock = Mock::given(method("PATCH"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(status).set_body_json(body));
    match times {
        Some(n) => mock.up_to_n_times(n).mount(&gcal.server).await,
        None => mock.mount(&gcal.server).await,
    }
}

/// Each request's method, in order.
async fn methods(gcal: &Gcal) -> Vec<String> {
    let requests = gcal.server.received_requests().await.unwrap();
    requests.iter().map(|r| r.method.to_string()).collect()
}

/// Each PATCH, in order.
async fn patches(gcal: &Gcal) -> Vec<Patch> {
    let requests = gcal.server.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|r| r.method.as_str() == "PATCH")
        .map(|r| Patch {
            if_match: r
                .headers
                .get("if-match")
                .map(|tag| tag.to_str().unwrap().to_string()),
            query: r.url.query().map(str::to_string),
            body: serde_json::from_slice(&r.body).unwrap(),
        })
        .collect()
}

/// The body of the one PATCH the fake received.
async fn the_patch_body(gcal: &Gcal) -> Value {
    let mut sent = patches(gcal).await;
    assert_eq!(sent.len(), 1, "one PATCH: {sent:?}");
    sent.remove(0).body
}

/// The fake serves the event `e1` of `c1` with `guests` and takes the PATCH; `answer` and
/// `note` are sent. Returns the fake and the result.
async fn answered(
    guests: Value,
    answer: Answer,
    note: Option<&str>,
) -> (Gcal, Result<(), ProviderError>) {
    respond_to(invited("e1", guests), answer, note, true).await
}

/// The fake serves `event` as `e1` of `c1` and takes the PATCH; `answer`, `note` and `notify`
/// are sent. Returns the fake and the result.
async fn respond_to(
    event: Value,
    answer: Answer,
    note: Option<&str>,
    notify: bool,
) -> (Gcal, Result<(), ProviderError>) {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "e1");
    serve_event(&gcal, &at, event).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;
    let sent = gcal
        .provider()
        .respond(&target("c1", "e1"), answer, note, notify, false)
        .await;
    (gcal, sent)
}

#[tokio::test]
async fn an_answer_reads_the_event_then_writes_the_guest_list_back_on_condition_of_its_etag() {
    let (gcal, sent) = answered(guests("needsAction", None), Answer::Accepted, None).await;

    assert_eq!(sent, Ok(()));
    assert_eq!(methods(&gcal).await, ["GET", "PATCH"]);
    let at = event_path("c1", "e1");
    assert_eq!(gcal.paths().await, [at.clone(), at]);
    let expected = Patch {
        if_match: Some("\"etag-e1\"".into()),
        query: None,
        body: patched(guests("accepted", None)),
    };
    assert_eq!(patches(&gcal).await, [expected]);
}

#[tokio::test]
async fn only_the_users_own_answer_changes_and_every_other_field_goes_back_as_received() {
    let before = guests("needsAction", Some("old note"));
    let (gcal, sent) = answered(before, Answer::Tentative, None).await;

    assert_eq!(sent, Ok(()));
    assert_eq!(
        the_patch_body(&gcal).await,
        patched(guests("tentative", Some("old note"))),
        "no note sends the user's old comment back"
    );
}

#[tokio::test]
async fn a_note_replaces_the_users_comment_word_for_word() {
    let note = "Away \"that\" week \\ back on the 9th";
    let before = guests("accepted", Some("old note"));
    let (gcal, sent) = answered(before, Answer::Declined, Some(note)).await;

    assert_eq!(sent, Ok(()));
    let written = the_patch_body(&gcal).await;
    assert_eq!(written, patched(guests("declined", Some(note))));
}

#[tokio::test]
async fn an_answer_google_already_has_is_not_written_again() {
    let before = guests("accepted", Some("old note"));
    let (gcal, sent) = answered(before, Answer::Accepted, None).await;

    assert_eq!(sent, Ok(()));
    assert_eq!(methods(&gcal).await, ["GET"]);
    assert_eq!(gcal.paths().await, [event_path("c1", "e1")]);
}

#[tokio::test]
async fn the_same_answer_with_the_same_note_is_not_written_again() {
    let before = guests("tentative", Some("see you"));
    let (gcal, sent) = answered(before, Answer::Tentative, Some("see you")).await;

    assert_eq!(sent, Ok(()));
    assert_eq!(methods(&gcal).await, ["GET"]);
    assert_eq!(gcal.paths().await, [event_path("c1", "e1")]);
}

#[tokio::test]
async fn the_same_answer_with_a_new_note_is_written() {
    let before = guests("accepted", None);
    let (gcal, sent) = answered(before, Answer::Accepted, Some("running late")).await;

    assert_eq!(sent, Ok(()));
    let written = the_patch_body(&gcal).await;
    assert_eq!(written, patched(guests("accepted", Some("running late"))));
}

#[tokio::test]
async fn a_send_that_may_be_a_repeat_still_compares_the_note_and_writes_a_new_one() {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "e1");
    let before = guests("accepted", Some("old note"));
    serve_event(&gcal, &at, invited("e1", before)).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;
    let note = Some("running late");

    let sent = gcal
        .provider()
        .respond(&target("c1", "e1"), Answer::Accepted, note, true, true)
        .await;

    assert_eq!(sent, Ok(()));
    let written = the_patch_body(&gcal).await;
    assert_eq!(written, patched(guests("accepted", note)));
}

#[tokio::test]
async fn an_event_changed_since_the_read_is_read_again_and_answered_against_its_new_etag() {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "e1");
    let event = |etag: &str| {
        with(
            invited("e1", guests("needsAction", None)),
            json!({"etag": etag}),
        )
    };
    Mock::given(method("GET"))
        .and(path(&at))
        .respond_with(ResponseTemplate::new(StatusCode::OK).set_body_json(event("\"v1\"")))
        .up_to_n_times(1)
        .mount(&gcal.server)
        .await;
    serve_event(&gcal, &at, event("\"v2\"")).await;
    answer_patch(&gcal, &at, StatusCode::PRECONDITION_FAILED, Some(1)).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;

    let sent = gcal
        .provider()
        .respond(&target("c1", "e1"), Answer::Accepted, None, true, false)
        .await;

    assert_eq!(sent, Ok(()));
    assert_eq!(methods(&gcal).await, ["GET", "PATCH", "GET", "PATCH"]);
    let tags: Vec<Option<String>> = patches(&gcal)
        .await
        .into_iter()
        .map(|p| p.if_match)
        .collect();
    assert_eq!(tags, [Some("\"v1\"".into()), Some("\"v2\"".into())]);
}

#[tokio::test]
async fn an_event_that_keeps_changing_is_given_up_after_three_tries_until_later() {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "e1");
    serve_event(&gcal, &at, invited("e1", guests("needsAction", None))).await;
    answer_patch(&gcal, &at, StatusCode::PRECONDITION_FAILED, None).await;

    let sent = gcal
        .provider()
        .respond(&target("c1", "e1"), Answer::Declined, None, true, false)
        .await;

    assert_eq!(sent, Err(ProviderError::transient(KEPT_CHANGING)));
    let expected = ["GET", "PATCH", "GET", "PATCH", "GET", "PATCH"];
    assert_eq!(methods(&gcal).await, expected);
}

#[tokio::test]
async fn an_event_that_does_not_list_the_user_as_a_guest_cannot_be_answered() {
    let others = json!([
        {"email": "boss@example.com", "organizer": true, "responseStatus": "accepted"},
        {"email": "me@example.com", "self": false, "responseStatus": "needsAction"},
    ]);
    for event in [timed_event("e1"), invited("e1", others)] {
        let gcal = Gcal::start().await;
        let at = event_path("c1", "e1");
        serve_event(&gcal, &at, event.clone()).await;
        answer_patch(&gcal, &at, StatusCode::OK, None).await;

        let sent = gcal
            .provider()
            .respond(&target("c1", "e1"), Answer::Accepted, None, true, false)
            .await;

        assert_eq!(sent, Err(ProviderError::permanent(NOT_A_GUEST)), "{event}");
        assert_eq!(methods(&gcal).await, ["GET"], "{event}");
    }
}

#[tokio::test]
async fn an_event_gone_or_missing_is_not_found() {
    let cases = [
        ("GET", StatusCode::GONE),
        ("GET", StatusCode::NOT_FOUND),
        ("PATCH", StatusCode::GONE),
    ];
    for (refused, status) in cases {
        let gcal = Gcal::start().await;
        let at = event_path("c1", "e1");
        let body = errors_shape(status.as_u16(), "deleted", "gone");
        Mock::given(method(refused))
            .and(path(&at))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&gcal.server)
            .await;
        serve_event(&gcal, &at, invited("e1", guests("needsAction", None))).await;

        let sent = gcal
            .provider()
            .respond(&target("c1", "e1"), Answer::Accepted, None, true, false)
            .await;

        assert_eq!(sent, Err(ProviderError::NotFound), "{refused} {status}");
    }
}

#[tokio::test]
async fn a_series_answer_reads_and_writes_the_series_event() {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "s1");
    serve_event(&gcal, &at, invited("s1", guests("needsAction", None))).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;
    let series = EventTarget {
        series_remote: Some("s1".into()),
        scope: ChangeScope::Series,
        ..target("c1", "s1_20261202T170000Z")
    };

    let sent = gcal
        .provider()
        .respond(&series, Answer::Tentative, None, true, false)
        .await;

    assert_eq!(sent, Ok(()));
    assert_eq!(gcal.paths().await, [at.clone(), at]);
}

#[tokio::test]
async fn ids_are_encoded_into_their_own_path_segments() {
    let gcal = Gcal::start().await;
    let at = event_path("team%23x%40group.calendar.google.com", "a%2Fb%3Fc");
    serve_event(&gcal, &at, invited("a/b?c", guests("needsAction", None))).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;
    let encoded = target("team#x@group.calendar.google.com", "a/b?c");

    let sent = gcal
        .provider()
        .respond(&encoded, Answer::Accepted, None, true, false)
        .await;

    assert_eq!(sent, Ok(()));
    assert_eq!(gcal.paths().await, [at.clone(), at]);
}

#[tokio::test]
async fn an_id_that_could_leave_its_path_segment_is_refused_before_any_request() {
    let gcal = Gcal::start().await;
    let provider = gcal.provider();
    let ids = [
        ("c1", ""),
        ("c1", "."),
        ("c1", ".."),
        ("", "e1"),
        (".", "e1"),
        ("..", "e1"),
    ];
    for (calendar, event) in ids {
        let sent = provider
            .respond(
                &target(calendar, event),
                Answer::Accepted,
                None,
                true,
                false,
            )
            .await;
        assert_eq!(
            sent,
            Err(ProviderError::permanent(BAD_ID)),
            "{calendar:?} {event:?}"
        );
    }
    let no_series = EventTarget {
        scope: ChangeScope::Series,
        ..target("c1", "e1")
    };
    let sent = provider
        .respond(&no_series, Answer::Accepted, None, true, false)
        .await;
    assert!(
        matches!(sent, Err(ProviderError::Permanent { .. })),
        "{sent:?}"
    );
    assert_eq!(gcal.requests().await, 0);
}

#[tokio::test]
async fn an_event_sent_without_its_etag_is_not_written() {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "e1");
    let mut event = invited("e1", guests("needsAction", None));
    event.as_object_mut().unwrap().remove("etag");
    serve_event(&gcal, &at, event).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;

    let sent = gcal
        .provider()
        .respond(&target("c1", "e1"), Answer::Accepted, None, true, false)
        .await;

    assert_eq!(sent, Err(ProviderError::permanent(NO_ETAG)));
    assert_eq!(methods(&gcal).await, ["GET"]);
}

#[tokio::test]
async fn a_write_that_meets_a_passing_outage_is_tried_again_with_the_same_tag_and_body() {
    let gcal = Gcal::start().await;
    let at = event_path("c1", "e1");
    serve_event(&gcal, &at, invited("e1", guests("needsAction", None))).await;
    answer_patch(&gcal, &at, StatusCode::SERVICE_UNAVAILABLE, Some(1)).await;
    answer_patch(&gcal, &at, StatusCode::OK, None).await;

    let sent = gcal
        .provider()
        .respond(&target("c1", "e1"), Answer::Accepted, None, true, false)
        .await;

    assert_eq!(sent, Ok(()));
    assert_eq!(methods(&gcal).await, ["GET", "PATCH", "PATCH"]);
    let sent_twice = patches(&gcal).await;
    assert_eq!(sent_twice[0], sent_twice[1]);
}

#[tokio::test]
async fn a_cancelled_event_that_carries_only_its_id_is_not_found_and_not_written() {
    let cancelled = json!({"id": "e1", "etag": "\"etag-e1\"", "status": "cancelled"});

    let (gcal, sent) = respond_to(cancelled, Answer::Accepted, None, true).await;

    assert_eq!(sent, Err(ProviderError::NotFound));
    assert_eq!(methods(&gcal).await, ["GET"]);
}

#[tokio::test]
async fn a_cancelled_event_that_still_lists_the_user_is_not_found_and_not_written() {
    let listed = invited("e1", guests("needsAction", None));
    let cancelled = with(listed, json!({"status": "cancelled"}));

    let (gcal, sent) = respond_to(cancelled, Answer::Accepted, None, true).await;

    assert_eq!(sent, Err(ProviderError::NotFound));
    assert_eq!(methods(&gcal).await, ["GET"]);
}

/// The user's own entry in the PATCH body `written`.
fn own_entry(written: &Value) -> &Value {
    let guests = written["attendees"].as_array().unwrap();
    let mine: Vec<&Value> = guests.iter().filter(|g| g["self"] == json!(true)).collect();
    assert_eq!(mine.len(), 1, "one entry of the user's own: {written}");
    mine[0]
}

#[tokio::test]
async fn an_accepted_invitation_declined_with_no_note_is_written_without_a_comment() {
    let (gcal, sent) = answered(guests("accepted", None), Answer::Declined, None).await;

    assert_eq!(sent, Ok(()));
    let written = the_patch_body(&gcal).await;
    assert_eq!(written, patched(guests("declined", None)));
    assert_eq!(own_entry(&written).get("comment"), None);
}

#[tokio::test]
async fn the_same_answer_with_a_note_replaces_the_comment_already_there() {
    let before = guests("accepted", Some("see you"));
    let (gcal, sent) = answered(before, Answer::Accepted, Some("running late")).await;

    assert_eq!(sent, Ok(()));
    let written = the_patch_body(&gcal).await;
    assert_eq!(written, patched(guests("accepted", Some("running late"))));
    assert_eq!(own_entry(&written)["comment"], json!("running late"));
}

#[tokio::test]
async fn an_answer_that_tells_no_one_sends_the_same_write_as_one_that_tells_the_organizer() {
    let event = || invited("e1", guests("needsAction", None));
    let (quiet, quiet_sent) = respond_to(event(), Answer::Accepted, None, false).await;
    let (told, told_sent) = respond_to(event(), Answer::Accepted, None, true).await;

    assert_eq!((quiet_sent, told_sent), (Ok(()), Ok(())));
    let expected = Patch {
        if_match: Some("\"etag-e1\"".into()),
        query: None,
        body: patched(guests("accepted", None)),
    };
    let quiet_patches = patches(&quiet).await;
    assert_eq!(quiet_patches, [expected]);
    assert_eq!(quiet_patches, patches(&told).await);
}

#[test]
fn a_description_with_a_tag_indented_lines_and_two_blank_lines_is_sent_as_html() {
    let mut planning = draft(morning());
    planning.description = "x <y\n  indented\r\n\ttabbed\n\n\nafter two blank lines".into();

    let sent = create_body(&planning, LOS_ANGELES, KEY).unwrap();

    assert_eq!(
        sent["description"],
        json!("<span>x &lt;y<br>  indented<br>\ttabbed<br><br><br>after two blank lines</span>")
    );
}

/// A description with a tag, indented lines and two blank lines, which Google is sent as HTML.
const INDENTED: &str = "x <y\n  indented\r\n\ttabbed\n\n\nafter two blank lines";

/// A later read renders the HTML form: no white space at a line's start, and at most one blank
/// line. Text with no tag is sent, and so read back, as written.
#[tokio::test]
async fn google_reads_back_a_description_sent_as_html_as_the_html_shows_it() {
    let gcal = Gcal::start().await;
    let google = gcal.provider();
    let plain = "plain\n  text & more\n\n\nlines";

    let read = [INDENTED, "x <y", plain].map(|text| google.read_back(text));

    let indented = "x <y\nindented\ntabbed\n\nafter two blank lines";
    assert_eq!(read, [indented, "x <y", plain]);
}

#[tokio::test]
async fn graph_and_the_mock_read_back_a_description_as_it_was_sent() {
    let gcal = Gcal::start().await;
    let graph = GraphCalendar::new(gcal.api(Dialect::GraphCalendar));
    let mock = MockCalendar::new();

    let read = [graph.read_back(INDENTED), mock.read_back(INDENTED)];

    assert_eq!(read, [INDENTED, INDENTED]);
}

/// Google holds the new description in the HTML form it was sent: read afresh, the copy has
/// the change, because the field check compares Google's read-back of it.
#[tokio::test]
async fn a_fresh_copy_holding_googles_form_of_the_new_description_already_has_it() {
    let gcal = Gcal::start().await;
    let sent = json!({"description": description_value(INDENTED)});
    let landed = with(timed_event("e1"), sent);
    serve_event(&gcal, &event_path("primary", "e1"), landed).await;
    let google = gcal.provider();
    let description = Some(TextChange {
        before: Untrusted::new("Agenda".into()),
        after: INDENTED.into(),
    });
    let changes = EventChanges {
        description,
        ..EventChanges::default()
    };

    let fresh = google.event(&target("primary", "e1")).await.unwrap();
    let (event, etag) = (&fresh.event, Some(fresh.etag.as_str()));
    let read_back = |text: &str| google.read_back(text);
    let checked = field_check(&changes, None, event, etag, &read_back, fresh.has_meeting);

    assert_eq!(checked, FieldCheck::AlreadyThere);
}
