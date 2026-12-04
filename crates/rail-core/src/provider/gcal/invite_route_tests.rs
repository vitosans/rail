//! More answers to invitations in mail against fake Google Calendar and Gmail: an occurrence
//! Rail cannot place, the instance that started at an occurrence's start, the meeting of
//! another organizer listed first, Gmail's refusals of the mail, the answer, note and start
//! either route carries, and lookups that fail for now.

use mail_parser::{MessageParser, MimeHeaders};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::fixtures::{
    ACCOUNT, API_PATH, GMAIL_PATH, Gcal, errors_shape, invitation, invitation_request, with,
};
use super::invite_tests::{
    NO_OCCURRENCE, answer, event_at, for_occurrence, instance, mailed, meeting, ok, organized_by,
    refused, repeat, requests, sends, series, serve_answerable, serve_lookup, take_sends, through,
};
use crate::calendar::change::InvitationReply;
use crate::calendar::imip::NO_ORGANIZER;
use crate::calendar::model::Answer;
use crate::error::ErrorClass;
use crate::provider::calendar::{CalendarProvider, InvitationOutcome, InvitationRequest};

/// Gmail's words for a send it refused with 404.
const GMAIL_404: &str = "Gmail refused the request (HTTP 404)";
/// An occurrence's start as the invitation writes it, and as Google writes the instant.
const OCCURRENCE: &str = ":20261210T090000Z";
const OCCURRENCE_AT: &str = "2026-12-10T09:00:00Z";
/// RECURRENCE-IDs that name no instant Rail can tell: a date, and a zone it does not know.
const UNPLACEABLE: [&str; 2] = [
    ";VALUE=DATE:20261210",
    ";TZID=Pacific Standard Time:20261210T100000",
];

/// The series `of`'s instances at the occurrence's start, answered with `items`.
async fn serve_instances(gcal: &Gcal, of: &str, items: Value) {
    Mock::given(method("GET"))
        .and(path(format!("{}/instances", event_at(of))))
        .and(query_param("originalStart", OCCURRENCE_AT))
        .respond_with(ok(json!({"items": items})))
        .mount(&gcal.server)
        .await;
}

/// The instance `id` of the series `s1` at the occurrence's start, cancelled.
fn cancelled(id: &str) -> Value {
    with(
        instance(id, "s1", OCCURRENCE_AT),
        json!({"status": "cancelled"}),
    )
}

/// Whether no request in `seen` names `id`.
fn untouched(seen: &[String], id: &str) -> bool {
    !seen.iter().any(|request| request.contains(id))
}

/// The one mail sent: its subject, its plain part, and its calendar part unfolded.
async fn the_mail(gcal: &Gcal) -> (String, String, String) {
    let sent = sends(gcal).await;
    assert_eq!(sent.len(), 1, "one mail");
    let message = MessageParser::default().parse(&sent[0].1).unwrap();
    let part = |subtype: &str| {
        let found = message.parts.iter().find(|part| {
            part.content_type()
                .is_some_and(|t| t.ctype() == "text" && t.subtype() == Some(subtype))
        });
        String::from_utf8(found.unwrap().contents().to_vec()).unwrap()
    };
    let subject = message.subject().unwrap_or_default().to_string();
    (
        subject,
        part("plain"),
        part("calendar").replace("\r\n ", ""),
    )
}

/// The user's own entry in the one PATCH Google Calendar received.
async fn own_answer(gcal: &Gcal) -> Value {
    let received = gcal.server.received_requests().await.unwrap();
    let writes: Vec<Value> = received
        .iter()
        .filter(|request| request.method == "PATCH")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert_eq!(writes.len(), 1, "one write");
    let guests = writes[0]["attendees"].as_array().unwrap();
    let own = guests.iter().find(|guest| guest["self"] == true);
    own.cloned().expect("the user's own entry")
}

fn unavailable() -> ResponseTemplate {
    ResponseTemplate::new(503)
}

/// Whether `outcome` failed for now with nothing found.
fn failed_for_now(outcome: &InvitationOutcome) -> bool {
    let for_now = |error: &crate::provider::ProviderError| error.class() == ErrorClass::Transient;
    outcome.found.is_none() && outcome.result.as_ref().is_err_and(for_now)
}

#[tokio::test]
async fn with_no_series_an_occurrence_rail_cannot_place_is_refused_when_its_meeting_is_listed() {
    for written in UNPLACEABLE {
        let gcal = Gcal::start().await;
        let listed = instance("x2", "gone", "2026-12-10T10:00:00-08:00");
        serve_lookup(&gcal, json!([listed])).await;
        serve_answerable(&gcal, "x2").await;
        take_sends(&gcal).await;
        let outcome = answer(&gcal, &for_occurrence(written)).await;
        assert_eq!(outcome, refused(NO_OCCURRENCE), "{written}");
        let lookup = format!("GET {API_PATH}/calendars/primary/events");
        assert_eq!(requests(&gcal).await, [lookup], "{written}");
    }
}

#[tokio::test]
async fn with_nothing_listed_an_occurrence_rail_cannot_place_is_mailed_as_written() {
    for written in UNPLACEABLE {
        let gcal = Gcal::start().await;
        serve_lookup(&gcal, json!([])).await;
        take_sends(&gcal).await;
        let outcome = answer(&gcal, &for_occurrence(written)).await;
        assert_eq!(outcome, mailed(), "{written}");
        let (_, _, object) = the_mail(&gcal).await;
        let echoed = format!("\r\nRECURRENCE-ID{written}\r\n");
        assert!(object.contains(&echoed), "{object}");
    }
}

#[tokio::test]
async fn an_occurrence_whose_instances_list_only_another_start_is_refused() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    let other = instance("s1_y", "s1", "2026-12-17T09:00:00Z");
    serve_instances(&gcal, "s1", json!([other])).await;
    serve_answerable(&gcal, "s1_y").await;
    let outcome = answer(&gcal, &for_occurrence(OCCURRENCE)).await;
    assert_eq!(outcome, refused(NO_OCCURRENCE));
    let seen = requests(&gcal).await;
    assert!(untouched(&seen, "s1_y"), "no other occurrence: {seen:?}");
}

#[tokio::test]
async fn an_occurrence_whose_only_instance_is_cancelled_is_refused() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    serve_instances(&gcal, "s1", json!([cancelled("s1_x")])).await;
    serve_answerable(&gcal, "s1_x").await;
    let outcome = answer(&gcal, &for_occurrence(OCCURRENCE)).await;
    assert_eq!(outcome, refused(NO_OCCURRENCE));
    let seen = requests(&gcal).await;
    assert!(untouched(&seen, "s1_x"), "the cancelled one: {seen:?}");
}

#[tokio::test]
async fn of_a_cancelled_and_a_live_instance_at_that_start_the_live_one_is_answered() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    let live = instance("s1_z", "s1", "2026-12-10T10:00:00+01:00");
    serve_instances(&gcal, "s1", json!([cancelled("s1_x"), live])).await;
    serve_answerable(&gcal, "s1_z").await;
    let outcome = answer(&gcal, &for_occurrence(OCCURRENCE)).await;
    assert_eq!(outcome, through("s1_z"));
    let seen = requests(&gcal).await;
    assert!(untouched(&seen, "s1_x"), "the cancelled one: {seen:?}");
}

#[tokio::test]
async fn a_master_another_organizes_listed_first_is_passed_over_for_the_invitations_own() {
    let gcal = Gcal::start().await;
    let theirs = organized_by(series("m0"), "mallory@example.net");
    serve_lookup(&gcal, json!([theirs, series("s1")])).await;
    serve_answerable(&gcal, "m0").await;
    serve_answerable(&gcal, "s1").await;
    assert_eq!(answer(&gcal, &invitation()).await, through("s1"));
    let seen = requests(&gcal).await;
    assert!(untouched(&seen, "m0"), "the other meeting: {seen:?}");
}

/// Gmail refuses every send with 404.
async fn refuse_sends(gcal: &Gcal) {
    let gone = errors_shape(404, "notFound", "Requested entity was not found.");
    Mock::given(method("POST"))
        .and(path(format!("{GMAIL_PATH}/messages/send")))
        .respond_with(ResponseTemplate::new(404).set_body_json(gone))
        .mount(&gcal.server)
        .await;
}

#[tokio::test]
async fn a_mail_gmail_refuses_with_404_in_its_thread_and_on_its_own_is_gmails_refusal() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    refuse_sends(&gcal).await;
    assert_eq!(answer(&gcal, &invitation()).await, refused(GMAIL_404));
    let sent = sends(&gcal).await;
    let threads: Vec<Option<&str>> = sent.iter().map(|(t, _)| t.as_deref()).collect();
    assert_eq!(threads, [Some("t1"), None]);
}

#[tokio::test]
async fn a_mail_with_no_thread_that_gmail_refuses_with_404_is_gmails_refusal() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    refuse_sends(&gcal).await;
    let unthreaded = InvitationReply {
        thread_remote: None,
        ..invitation()
    };
    assert_eq!(answer(&gcal, &unthreaded).await, refused(GMAIL_404));
    assert_eq!(sends(&gcal).await.len(), 1, "sent once");
}

#[tokio::test]
async fn a_declined_answer_mailed_with_a_note_carries_the_answer_the_note_and_the_start() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    take_sends(&gcal).await;
    let reply = invitation();
    let request = InvitationRequest {
        answer: Answer::Declined,
        comment: Some("Late; A,B"),
        ..invitation_request(&reply)
    };
    let outcome = gcal.provider_with_mail().answer_invitation(&request).await;
    assert_eq!(outcome, mailed());
    let (subject, plain, object) = the_mail(&gcal).await;
    assert_eq!(subject, "Declined: Planning");
    let attendee = format!("\r\nATTENDEE;PARTSTAT=DECLINED:mailto:{ACCOUNT}\r\n");
    assert!(object.contains(&attendee), "{object}");
    assert!(object.contains("\r\nCOMMENT:Late\\; A\\,B\r\n"), "{object}");
    let said = format!("{ACCOUNT} declined: Planning");
    // `PLANNING_STARTS`, in UTC.
    for line in [said.as_str(), "Wed 2026-12-02 08:00 UTC", "Late; A,B"] {
        assert!(plain.lines().any(|l| l == line), "{line:?} in {plain:?}");
    }
}

#[tokio::test]
async fn an_answer_to_an_all_day_meeting_mailed_carries_its_date() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    take_sends(&gcal).await;
    let reply = invitation();
    let request = InvitationRequest {
        starts_at: None,
        start_date: Some("2026-12-10"),
        ..invitation_request(&reply)
    };
    let outcome = gcal.provider_with_mail().answer_invitation(&request).await;
    assert_eq!(outcome, mailed());
    let (_, plain, _) = the_mail(&gcal).await;
    let day = "Thu 2026-12-10";
    assert!(plain.lines().any(|l| l == day), "{day:?} in {plain:?}");
}

#[tokio::test]
async fn an_invitation_naming_no_organizer_is_refused_for_that_before_any_want_of_gmail() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([])).await;
    let no_organizer = InvitationReply {
        organizer: None,
        ..invitation()
    };
    let outcome = gcal
        .provider()
        .answer_invitation(&invitation_request(&no_organizer))
        .await;
    assert_eq!(outcome, refused(NO_ORGANIZER));
}

#[tokio::test]
async fn a_tentative_answer_with_a_note_to_a_meeting_on_the_calendar_writes_both_there() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([meeting("e1")])).await;
    serve_answerable(&gcal, "e1").await;
    let reply = invitation();
    let request = InvitationRequest {
        answer: Answer::Tentative,
        comment: Some("see you; later"),
        ..invitation_request(&reply)
    };
    let outcome = gcal.provider_with_mail().answer_invitation(&request).await;
    assert_eq!(outcome, through("e1"));
    let own = own_answer(&gcal).await;
    assert_eq!(own["responseStatus"], "tentative", "{own}");
    assert_eq!(own["comment"], "see you; later", "{own}");
}

#[tokio::test]
async fn a_repeat_whose_search_gmail_cannot_answer_now_goes_no_further() {
    let gcal = Gcal::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{GMAIL_PATH}/messages")))
        .respond_with(unavailable())
        .mount(&gcal.server)
        .await;
    serve_lookup(&gcal, json!([])).await;
    take_sends(&gcal).await;
    let reply = invitation();
    let outcome = gcal
        .provider_with_mail()
        .answer_invitation(&repeat(&reply))
        .await;
    assert!(failed_for_now(&outcome), "{outcome:?}");
    let search = format!("GET {GMAIL_PATH}/messages");
    let seen = requests(&gcal).await;
    assert!(
        seen.iter().all(|r| *r == search),
        "only the search: {seen:?}"
    );
}

#[tokio::test]
async fn a_lookup_the_calendar_cannot_answer_now_mails_nothing() {
    let gcal = Gcal::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{API_PATH}/calendars/primary/events")))
        .respond_with(unavailable())
        .mount(&gcal.server)
        .await;
    take_sends(&gcal).await;
    let outcome = answer(&gcal, &invitation()).await;
    assert!(failed_for_now(&outcome), "{outcome:?}");
    assert!(sends(&gcal).await.is_empty(), "nothing is mailed");
}

#[tokio::test]
async fn an_instances_list_the_calendar_cannot_answer_now_mails_nothing() {
    let gcal = Gcal::start().await;
    serve_lookup(&gcal, json!([series("s1")])).await;
    Mock::given(method("GET"))
        .and(path(format!("{}/instances", event_at("s1"))))
        .respond_with(unavailable())
        .mount(&gcal.server)
        .await;
    take_sends(&gcal).await;
    let outcome = answer(&gcal, &for_occurrence(OCCURRENCE)).await;
    assert!(failed_for_now(&outcome), "{outcome:?}");
    assert!(sends(&gcal).await.is_empty(), "nothing is mailed");
}
