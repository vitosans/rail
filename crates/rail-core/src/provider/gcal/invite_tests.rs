//! Answering an invitation in mail against fake Google Calendar and Gmail: the event found by
//! its UID and answered there, an occurrence found among its series' instances, and the answer
//! mailed to the organizer when the calendar holds no event, with the refusals on the way.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mail_parser::{MessageParser, MimeHeaders};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::fixtures::{
    ACCOUNT, API_PATH, GMAIL_PATH, Gcal, errors_shape, invitation, invitation_request, timed_event,
    with,
};
use crate::calendar::change::InvitationReply;
use crate::calendar::imip::{NO_ATTENDEE, NO_ORGANIZER};
use crate::provider::ProviderError;
use crate::provider::calendar::{
    CalendarProvider, InvitationOutcome, InvitationRequest, InvitationSent,
};

pub(super) const UID: &str = "planning-1@example.org";
/// The organizer `invitation()` names.
const ORGANIZER: &str = "boss@example.org";
pub(super) const NO_OCCURRENCE: &str =
    "Rail could not find this occurrence in Google Calendar; answer it from the calendar.";
const NO_MAIL: &str = "Rail cannot send mail for this account right now.";
const NOT_A_GUEST: &str = "Google Calendar does not list you as a guest of this event, so Rail cannot answer it. You may have been invited through a group or another address.";
/// A weekly series' rule, as Google lists it on the series' own event.
pub(super) const WEEKLY: &str = "RRULE:FREQ=WEEKLY;BYDAY=TH";

pub(super) fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// The path of the primary calendar's event `id`, as sent.
pub(super) fn event_at(id: &str) -> String {
    format!("{API_PATH}/calendars/primary/events/{id}")
}

/// The calendar's lookup by the invitation's UID, answered with `items` on one page.
pub(super) async fn serve_lookup(gcal: &Gcal, items: Value) {
    Mock::given(method("GET"))
        .and(path(format!("{API_PATH}/calendars/primary/events")))
        .and(query_param("iCalUID", UID))
        .respond_with(ok(json!({"kind": "calendar#events", "items": items})))
        .mount(&gcal.server)
        .await;
}

/// The event `id` with the user among its guests, not yet answered, and its PATCH taken.
pub(super) async fn serve_answerable(gcal: &Gcal, id: &str) {
    let me = json!([{"email": ACCOUNT, "self": true, "responseStatus": "needsAction"}]);
    let event = with(timed_event(id), json!({"attendees": me}));
    Mock::given(method("GET"))
        .and(path(event_at(id)))
        .respond_with(ok(event))
        .mount(&gcal.server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(event_at(id)))
        .respond_with(ok(json!({"kind": "calendar#event"})))
        .mount(&gcal.server)
        .await;
}

/// Gmail takes every send.
pub(super) async fn take_sends(gcal: &Gcal) {
    Mock::given(method("POST"))
        .and(path(format!("{GMAIL_PATH}/messages/send")))
        .respond_with(ok(json!({"id": "s1", "threadId": "t1"})))
        .mount(&gcal.server)
        .await;
}

/// The event `id`, organized by the invitation's organizer.
pub(super) fn meeting(id: &str) -> Value {
    organized_by(timed_event(id), ORGANIZER)
}

/// `event` with `address` as its organizer.
pub(super) fn organized_by(event: Value, address: &str) -> Value {
    with(event, json!({"organizer": {"email": address}}))
}

/// The series `id`: its own event, with its rule.
pub(super) fn series(id: &str) -> Value {
    with(meeting(id), json!({"recurrence": [WEEKLY]}))
}

/// The instance `id` of the series `of`, which started in it at `original`.
pub(super) fn instance(id: &str, of: &str, original: &str) -> Value {
    let fields = json!({"recurringEventId": of, "originalStartTime": {"dateTime": original}});
    with(meeting(id), fields)
}

/// Each request as `METHOD path`, in order.
pub(super) async fn requests(gcal: &Gcal) -> Vec<String> {
    let received = gcal.server.received_requests().await.unwrap();
    received
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}

/// Each mail sent: the thread it went into, and the message decoded.
pub(super) async fn sends(gcal: &Gcal) -> Vec<(Option<String>, Vec<u8>)> {
    let received = gcal.server.received_requests().await.unwrap();
    received
        .iter()
        .filter(|r| r.url.path().ends_with("/messages/send"))
        .map(|r| {
            let body: Value = serde_json::from_slice(&r.body).unwrap();
            let thread = body["threadId"].as_str().map(str::to_string);
            let raw = URL_SAFE_NO_PAD
                .decode(body["raw"].as_str().unwrap())
                .unwrap();
            (thread, raw)
        })
        .collect()
}

/// `reply` answered through the provider that can mail, sent the first time.
pub(super) async fn answer(gcal: &Gcal, reply: &InvitationReply) -> InvitationOutcome {
    let provider = gcal.provider_with_mail();
    provider.answer_invitation(&invitation_request(reply)).await
}

/// The outcome of an answer through the calendar's event `id`.
pub(super) fn through(id: &str) -> InvitationOutcome {
    InvitationOutcome {
        found: Some(id.into()),
        result: Ok(InvitationSent::Calendar {
            event_remote: id.into(),
        }),
    }
}

/// The outcome of an answer refused with `words` before anything was found.
pub(super) fn refused(words: &str) -> InvitationOutcome {
    InvitationOutcome {
        found: None,
        result: Err(ProviderError::permanent(words)),
    }
}

pub(super) fn mailed() -> InvitationOutcome {
    InvitationOutcome {
        found: None,
        result: Ok(InvitationSent::Emailed),
    }
}

/// An acceptance of `reply` that may be a repeat.
pub(super) fn repeat(reply: &InvitationReply) -> InvitationRequest<'_> {
    InvitationRequest {
        check_first: true,
        ..invitation_request(reply)
    }
}

/// `invitation()` for the occurrence `written`.
pub(super) fn for_occurrence(written: &str) -> InvitationReply {
    InvitationReply {
        recurrence_id: Some(written.into()),
        ..invitation()
    }
}

#[tokio::test]
async fn an_invitation_whose_event_the_calendar_holds_is_answered_there_and_not_mailed() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([meeting("e1")])).await;
    serve_answerable(&gcal, "e1").await;
    take_sends(&gcal).await;
    let outcome = answer(&gcal, &invitation()).await;
    assert_eq!(outcome, through("e1"));
    let lookup = format!("GET {API_PATH}/calendars/primary/events");
    let read = format!("GET {}", event_at("e1"));
    let write = format!("PATCH {}", event_at("e1"));
    assert_eq!(requests(&gcal).await, [lookup, read, write]);
}

#[tokio::test]
async fn an_invitation_to_a_whole_series_answers_the_series() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    serve_answerable(&gcal, "s1").await;
    let outcome = answer(&gcal, &invitation()).await;
    assert_eq!(outcome, through("s1"));
    let patched = format!("PATCH {}", event_at("s1"));
    assert_eq!(requests(&gcal).await.last(), Some(&patched));
}

#[tokio::test]
async fn an_occurrences_invitation_answers_the_series_instance_that_started_then() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    let at = "s1_20261210T090000Z";
    Mock::given(method("GET"))
        .and(path(format!("{}/instances", event_at("s1"))))
        .and(query_param("originalStart", "2026-12-10T09:00:00Z"))
        .respond_with(ok(json!({"items": [
            instance(at, "s1", "2026-12-10T10:00:00+01:00"),
        ]})))
        .mount(&gcal.server)
        .await;
    serve_answerable(&gcal, at).await;
    for written in [":20261210T090000Z", ";TZID=Europe/Berlin:20261210T100000"] {
        let outcome = answer(&gcal, &for_occurrence(written)).await;
        assert_eq!(outcome, through(at), "{written}");
    }
    let patched = format!("PATCH {}", event_at(at));
    assert_eq!(requests(&gcal).await.last(), Some(&patched));
}

#[tokio::test]
async fn an_occurrence_named_by_a_date_or_an_unknown_zone_is_refused_without_a_search() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    take_sends(&gcal).await;
    for written in [
        ";VALUE=DATE:20261210",
        ";TZID=Nowhere/Atlantis:20261210T100000",
    ] {
        let outcome = answer(&gcal, &for_occurrence(written)).await;
        assert_eq!(outcome, refused(NO_OCCURRENCE), "{written}");
    }
    let lookup = format!("GET {API_PATH}/calendars/primary/events");
    assert_eq!(requests(&gcal).await, [lookup.clone(), lookup]);
}

#[tokio::test]
async fn an_occurrence_the_series_does_not_list_is_refused() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    Mock::given(method("GET"))
        .and(path(format!("{}/instances", event_at("s1"))))
        .respond_with(ok(json!({"items": []})))
        .mount(&gcal.server)
        .await;
    take_sends(&gcal).await;
    let outcome = answer(&gcal, &for_occurrence(":20261210T090000Z")).await;
    assert_eq!(outcome, refused(NO_OCCURRENCE));
    assert!(sends(&gcal).await.is_empty(), "nothing is mailed");
}

#[tokio::test]
async fn a_cancelled_event_listed_first_is_passed_over() {
    let gcal = Gcal::start().await;
    let cancelled = with(meeting("old1"), json!({"status": "cancelled"}));
    serve_lookup(&gcal, json!([cancelled, meeting("e1")])).await;
    serve_answerable(&gcal, "e1").await;
    assert_eq!(answer(&gcal, &invitation()).await, through("e1"));
}

#[tokio::test]
async fn the_series_listed_after_one_of_its_exceptions_is_the_one_answered() {
    let gcal = Gcal::start().await;
    let exception = instance("s1_x", "s1", "2026-12-10T09:00:00Z");
    serve_lookup(&gcal, json!([exception, series("s1")])).await;
    serve_answerable(&gcal, "s1").await;
    assert_eq!(answer(&gcal, &invitation()).await, through("s1"));
}

#[tokio::test]
async fn the_lookup_reads_every_page_for_the_series() {
    let gcal = Gcal::start().await;
    let exception = instance("s1_x", "s1", "2026-12-10T09:00:00Z");
    gcal.mount_event_pages("primary", json!([exception]), json!([series("s1")]))
        .await;
    serve_answerable(&gcal, "s1").await;
    assert_eq!(answer(&gcal, &invitation()).await, through("s1"));
}

#[tokio::test]
async fn an_occurrence_without_its_series_answers_the_event_that_started_then() {
    let gcal = Gcal::start().await;
    let other = instance("x1", "gone", "2026-12-17T10:00:00+01:00");
    let that = instance("x2", "gone", "2026-12-10T10:00:00+01:00");
    serve_lookup(&gcal, json!([other, that])).await;
    serve_answerable(&gcal, "x2").await;
    let outcome = answer(&gcal, &for_occurrence(":20261210T090000Z")).await;
    assert_eq!(outcome, through("x2"));
}

#[tokio::test]
async fn an_occurrence_without_its_series_or_its_start_is_mailed() {
    let gcal = Gcal::start().await;
    let other = instance("x1", "gone", "2026-12-17T10:00:00+01:00");
    serve_lookup(&gcal, json!([other])).await;
    take_sends(&gcal).await;
    let outcome = answer(&gcal, &for_occurrence(":20261210T090000Z")).await;
    assert_eq!(outcome, mailed());
    assert_eq!(sends(&gcal).await.len(), 1);
}

#[tokio::test]
async fn the_event_found_is_returned_when_its_answer_fails() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([meeting("e1")])).await;
    Mock::given(method("GET"))
        .and(path(event_at("e1")))
        .respond_with(ok(timed_event("e1")))
        .mount(&gcal.server)
        .await;
    let outcome = answer(&gcal, &invitation()).await;
    let failed = InvitationOutcome {
        found: Some("e1".into()),
        result: Err(ProviderError::permanent(NOT_A_GUEST)),
    };
    assert_eq!(outcome, failed);
}

#[tokio::test]
async fn an_invitation_the_calendar_does_not_hold_is_mailed_to_the_organizer_in_its_thread() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    take_sends(&gcal).await;
    assert_eq!(answer(&gcal, &invitation()).await, mailed());
    let mut sent = sends(&gcal).await;
    assert_eq!(sent.len(), 1, "one mail");
    let (thread, raw) = sent.remove(0);
    assert_eq!(thread.as_deref(), Some("t1"));
    let message = MessageParser::default().parse(&raw).unwrap();
    let to = message
        .to()
        .and_then(|to| to.first())
        .and_then(|a| a.address());
    assert_eq!(to, Some("boss@example.org"));
    assert_eq!(message.subject(), Some("Accepted: Planning"));
    assert_eq!(message.message_id(), Some("reply-1@example.com"));
    assert_eq!(
        message.in_reply_to().as_text(),
        Some("invite-1@example.org")
    );
    let calendar = message.parts.iter().find(|part| {
        part.content_type()
            .is_some_and(|t| t.ctype() == "text" && t.subtype() == Some("calendar"))
    });
    let object = String::from_utf8(calendar.unwrap().contents().to_vec()).unwrap();
    assert!(object.contains("METHOD:REPLY\r\n"), "{object}");
    assert!(object.contains(&format!("UID:{UID}\r\n")), "{object}");
}

#[tokio::test]
async fn an_answer_whose_thread_is_gone_is_mailed_again_on_its_own() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    let gone = errors_shape(404, "notFound", "Requested entity was not found.");
    Mock::given(method("POST"))
        .and(path(format!("{GMAIL_PATH}/messages/send")))
        .respond_with(ResponseTemplate::new(404).set_body_json(gone))
        .up_to_n_times(1)
        .mount(&gcal.server)
        .await;
    take_sends(&gcal).await;
    assert_eq!(answer(&gcal, &invitation()).await, mailed());
    let sent = sends(&gcal).await;
    let threads: Vec<Option<&str>> = sent.iter().map(|(t, _)| t.as_deref()).collect();
    assert_eq!(threads, [Some("t1"), None]);
    assert_eq!(sent[0].1, sent[1].1, "the same message both times");
}

#[tokio::test]
async fn gmail_refusing_the_mail_with_409_is_its_own_refusal_and_not_a_conflict() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    let said = errors_shape(409, "conflict", "Gmail says no");
    Mock::given(method("POST"))
        .and(path(format!("{GMAIL_PATH}/messages/send")))
        .respond_with(ResponseTemplate::new(409).set_body_json(said))
        .mount(&gcal.server)
        .await;
    let outcome = answer(&gcal, &invitation()).await;
    let error = outcome.result.unwrap_err();
    assert_ne!(error, ProviderError::Conflict);
    let words = match &error {
        ProviderError::Permanent { message, .. } => message.as_str(),
        other => panic!("not a refusal: {other:?}"),
    };
    assert_eq!(words, "Gmail refused the request (HTTP 409)");
    assert_eq!(sends(&gcal).await.len(), 1, "not sent again");
}

#[tokio::test]
async fn an_invitation_sent_to_another_address_or_naming_no_organizer_is_not_mailed() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    take_sends(&gcal).await;
    let unaddressed = InvitationReply {
        attendee: None,
        organizer: None,
        ..invitation()
    };
    assert_eq!(answer(&gcal, &unaddressed).await, refused(NO_ATTENDEE));
    let no_organizer = InvitationReply {
        organizer: None,
        ..invitation()
    };
    assert_eq!(answer(&gcal, &no_organizer).await, refused(NO_ORGANIZER));
    assert!(sends(&gcal).await.is_empty(), "nothing is mailed");
}

#[tokio::test]
async fn an_account_without_a_gmail_client_cannot_mail_the_answer() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    let reply = invitation();
    let outcome = gcal
        .provider()
        .answer_invitation(&invitation_request(&reply))
        .await;
    assert_eq!(outcome, refused(NO_MAIL));
    assert_eq!(requests(&gcal).await.len(), 1, "only the lookup");
}

#[tokio::test]
async fn a_repeat_whose_answer_gmail_already_sent_stops_at_the_search() {
    let gcal = Gcal::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{GMAIL_PATH}/messages")))
        .and(query_param("q", "rfc822msgid:<reply-1@example.com>"))
        .respond_with(ok(json!({"messages": [{"id": "s1", "threadId": "t1"}]})))
        .mount(&gcal.server)
        .await;
    serve_lookup(&gcal, json!([])).await;
    take_sends(&gcal).await;
    let reply = invitation();
    let request = repeat(&reply);
    let outcome = gcal.provider_with_mail().answer_invitation(&request).await;
    assert_eq!(outcome, mailed());
    assert_eq!(
        requests(&gcal).await,
        [format!("GET {GMAIL_PATH}/messages")]
    );
}

#[tokio::test]
async fn a_repeat_whose_answer_gmail_does_not_have_looks_on_the_calendar_next() {
    let gcal = Gcal::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{GMAIL_PATH}/messages")))
        .respond_with(ok(json!({"resultSizeEstimate": 0})))
        .mount(&gcal.server)
        .await;
    serve_lookup(&gcal, json!([meeting("e1")])).await;
    serve_answerable(&gcal, "e1").await;
    let reply = invitation();
    let request = repeat(&reply);
    let outcome = gcal.provider_with_mail().answer_invitation(&request).await;
    assert_eq!(outcome, through("e1"));
    let seen = requests(&gcal).await;
    let lookup = format!("GET {API_PATH}/calendars/primary/events");
    assert_eq!(seen[..2], [format!("GET {GMAIL_PATH}/messages"), lookup]);
}

#[test]
fn the_calendar_docs_carry_the_occurrence_refusal_and_the_organizer_rule() {
    let docs = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/calendar.md"
    ))
    .expect("docs/calendar.md at the workspace root");
    let organizer_rule = "Rail answers the meeting there only when its organizer is the one the invitation names; otherwise it emails the answer to that organizer.";
    let unwrapped = docs.split_whitespace().collect::<Vec<_>>().join(" ");
    for words in [NO_OCCURRENCE, organizer_rule] {
        assert!(
            unwrapped.contains(words),
            "docs/calendar.md lacks `{words}`"
        );
    }
}

#[tokio::test]
async fn a_meeting_organized_by_another_or_by_nobody_is_not_answered_and_the_answer_is_mailed() {
    let unorganized = with(timed_event("e1"), json!({"organizer": {}}));
    for listed in [
        organized_by(timed_event("e1"), "mallory@example.net"),
        unorganized,
    ] {
        let gcal = Gcal::start().await;
        serve_lookup(
            &gcal,
            json!([with(listed.clone(), json!({"recurrence": [WEEKLY]}))]),
        )
        .await;
        serve_answerable(&gcal, "e1").await;
        take_sends(&gcal).await;
        assert_eq!(answer(&gcal, &invitation()).await, mailed(), "{listed}");
        let lookup = format!("GET {API_PATH}/calendars/primary/events");
        let send = format!("POST {GMAIL_PATH}/messages/send");
        assert_eq!(
            requests(&gcal).await,
            [lookup, send],
            "the meeting is untouched"
        );
    }
}

#[tokio::test]
async fn an_invitation_naming_no_organizer_answers_no_meeting() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([meeting("e1")])).await;
    serve_answerable(&gcal, "e1").await;
    let unorganized = InvitationReply {
        organizer: None,
        ..invitation()
    };
    assert_eq!(answer(&gcal, &unorganized).await, refused(NO_ORGANIZER));
    assert_eq!(requests(&gcal).await.len(), 1, "only the lookup");
}

#[tokio::test]
async fn a_meeting_organized_by_the_same_address_in_other_letters_is_answered() {
    let gcal = Gcal::start().await;
    serve_lookup(
        &gcal,
        json!([organized_by(timed_event("e1"), "Boss@EXAMPLE.org")]),
    )
    .await;
    serve_answerable(&gcal, "e1").await;
    assert_eq!(answer(&gcal, &invitation()).await, through("e1"));
}

#[tokio::test]
async fn an_occurrence_without_its_series_organized_by_another_is_not_found() {
    let gcal = Gcal::start().await;
    let that = instance("x2", "gone", "2026-12-10T10:00:00+01:00");
    serve_lookup(&gcal, json!([organized_by(that, "mallory@example.net")])).await;
    serve_answerable(&gcal, "x2").await;
    take_sends(&gcal).await;
    let outcome = answer(&gcal, &for_occurrence(":20261210T090000Z")).await;
    assert_eq!(outcome, mailed());
    let patched = requests(&gcal).await.iter().any(|r| r.starts_with("PATCH"));
    assert!(!patched, "the occurrence is untouched");
}
