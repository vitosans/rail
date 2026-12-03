//! Meeting invitations in `format=full` messages against fake Gmail: the calendar part found
//! inline or fetched, the body part of an alternative preferred to an attached file, the size
//! cap, a failed fetch, forwarded messages, and the body text and attachments left as they were.

use serde_json::{Value, json};
use wiremock::matchers::path;
use wiremock::{Mock, ResponseTemplate};

use super::body::MAX_PART_DEPTH;
use super::fixtures::{API_PATH, Gmail, b64, full_json, part_json};
use super::invite::MAX_ICS_BASE64;
use crate::calendar::ics::MAX_ICS_BYTES;
use crate::provider::{AttachmentMeta, Body};
use crate::store::Store;
use crate::store::invitations_tests::{
    answer, answer_by_mail, answered, one_message, parsed, store_body,
};

/// An invitation to `uid`, padded with a DESCRIPTION of `pad` bytes.
fn ics_padded(uid: &str, pad: usize) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTART:20251008T083000Z\r\nDTEND:20251008T093000Z\r\nSUMMARY:Budget sync\r\n\
         ORGANIZER:mailto:sam@example.com\r\nATTENDEE:mailto:work@example.com\r\n\
         DESCRIPTION:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "d".repeat(pad)
    )
}

fn ics(uid: &str) -> String {
    ics_padded(uid, 0)
}

/// A part of `mime` named `name` (`""`: unnamed) with its data inline.
fn inline(part: &str, mime: &str, name: &str, data: &[u8]) -> Value {
    json!({
        "partId": part, "mimeType": mime, "filename": name,
        "headers": [{"name": "Content-Type", "value": format!("{mime}; charset=UTF-8; method=REQUEST")}],
        "body": {"size": data.len(), "data": b64(data)}
    })
}

/// A part of `mime` named `name` whose data Gmail sends separately, as `attachment`.
fn fetched(part: &str, mime: &str, name: &str, attachment: &str, size: usize) -> Value {
    json!({
        "partId": part, "mimeType": mime, "filename": name,
        "headers": [{"name": "Content-Type", "value": mime}],
        "body": {"size": size, "attachmentId": attachment}
    })
}

fn multipart(part: &str, mime: &str, parts: &[Value]) -> Value {
    json!({"partId": part, "mimeType": mime, "filename": "", "headers": [],
           "body": {"size": 0}, "parts": parts})
}

/// Serve `data` as attachment `attachment` of `m1`, asked for exactly `times` times.
async fn serve_attachment(gmail: &Gmail, attachment: &str, data: &[u8], times: u64) {
    Mock::given(path(format!(
        "{API_PATH}/messages/m1/attachments/{attachment}"
    )))
    .respond_with(
        ResponseTemplate::new(200).set_body_json(json!({"size": data.len(), "data": b64(data)})),
    )
    .expect(times)
    .mount(&gmail.server)
    .await;
}

async fn body_of(gmail: &Gmail, payload: Value) -> Body {
    gmail.mount_message(full_json("m1", payload)).await;
    gmail.provider().full_body("m1").await.unwrap()
}

async fn requests(gmail: &Gmail) -> usize {
    gmail.server.received_requests().await.unwrap().len()
}

fn uid_of(body: &Body) -> Option<&str> {
    body.invitation.as_ref()?.ical_uid.as_deref()
}

/// A body of plain and HTML text with an unnamed calendar part beside them, as invitations are
/// sent (RFC 6047).
fn alternative_with(calendar: Value) -> Value {
    multipart(
        "",
        "multipart/alternative",
        &[
            part_json("text/plain", "text/plain", b"Join us (plain)"),
            part_json("text/html", "text/html", b"<p>Join us</p>"),
            calendar,
        ],
    )
}

fn ics_file(part: &str, attachment: &str, size: usize) -> Value {
    fetched(part, "application/ics", "invite.ics", attachment, size)
}

fn ics_meta(part: &str, size: usize) -> AttachmentMeta {
    AttachmentMeta {
        part_id: part.into(),
        filename: "invite.ics".into(),
        mime_type: "application/ics".into(),
        size: i64::try_from(size).unwrap(),
        plain_file: true,
        content_id: None,
    }
}

#[tokio::test]
async fn an_inline_calendar_part_of_the_alternative_is_read_and_the_text_is_unchanged() {
    let gmail = Gmail::start().await;
    let calendar = inline(
        "2",
        "text/calendar",
        "",
        ics("inline@example.com").as_bytes(),
    );
    let body = body_of(&gmail, alternative_with(calendar)).await;
    assert_eq!(uid_of(&body), Some("inline@example.com"));
    let facts = body.invitation.as_ref().unwrap();
    assert_eq!(facts.summary.as_deref(), Some("Budget sync"));
    assert_eq!(facts.attendees, ["work@example.com"]);
    assert_eq!(body.text, "Join us");
    assert_eq!(body.attachments, Vec::<AttachmentMeta>::new());
    assert_eq!(requests(&gmail).await, 1);
}

#[tokio::test]
async fn a_calendar_part_gmail_sends_separately_costs_one_more_get() {
    let gmail = Gmail::start().await;
    let data = ics("fetched@example.com");
    serve_attachment(&gmail, "ANGjdJ_cal", data.as_bytes(), 1).await;
    let calendar = fetched("2", "text/calendar", "", "ANGjdJ_cal", data.len());
    let body = body_of(&gmail, alternative_with(calendar)).await;
    assert_eq!(uid_of(&body), Some("fetched@example.com"));
    assert_eq!(body.text, "Join us");
}

#[tokio::test]
async fn a_named_ics_file_alone_is_read_and_stays_an_attachment() {
    let gmail = Gmail::start().await;
    let data = ics("file@example.com");
    serve_attachment(&gmail, "ANGjdJ_ics", data.as_bytes(), 1).await;
    let payload = multipart(
        "",
        "multipart/mixed",
        &[
            part_json("text/plain", "text/plain", b"See the invitation."),
            ics_file("1", "ANGjdJ_ics", data.len()),
        ],
    );
    let body = body_of(&gmail, payload).await;
    assert_eq!(uid_of(&body), Some("file@example.com"));
    assert_eq!(body.text, "See the invitation.");
    assert_eq!(body.attachments, [ics_meta("1", data.len())]);
}

#[tokio::test]
async fn the_unnamed_part_of_the_alternative_wins_over_a_named_file_before_it() {
    let gmail = Gmail::start().await;
    serve_attachment(&gmail, "ANGjdJ_ics", ics("file@example.com").as_bytes(), 0).await;
    let calendar = inline(
        "1.2",
        "text/calendar",
        "",
        ics("body@example.com").as_bytes(),
    );
    let payload = multipart(
        "",
        "multipart/mixed",
        &[ics_file("0", "ANGjdJ_ics", 300), alternative_with(calendar)],
    );
    let body = body_of(&gmail, payload).await;
    assert_eq!(uid_of(&body), Some("body@example.com"));
    assert_eq!(body.text, "Join us");
    assert_eq!(body.attachments, [ics_meta("0", 300)]);
}

#[tokio::test]
async fn without_an_unnamed_part_of_an_alternative_the_first_calendar_part_wins() {
    let calendar = |part: &str, name: &str, uid: &str| {
        inline(part, "text/calendar", name, ics(uid).as_bytes())
    };
    let named_in_alternative = |uid: &str| {
        multipart(
            "0",
            "multipart/alternative",
            &[
                part_json("text/plain", "text/plain", b"Join us"),
                calendar("0.1", "meeting.ics", uid),
            ],
        )
    };
    let cases = [
        // An unnamed part outside an alternative is not preferred.
        (
            [
                named_in_alternative("a@example.com"),
                calendar("1", "", "b@example.com"),
            ],
            "a@example.com",
        ),
        // A named part inside an alternative is not preferred.
        (
            [
                calendar("0", "", "a@example.com"),
                named_in_alternative("b@example.com"),
            ],
            "a@example.com",
        ),
    ];
    for (parts, expected) in cases {
        let gmail = Gmail::start().await;
        let body = body_of(&gmail, multipart("", "multipart/mixed", &parts)).await;
        assert_eq!(uid_of(&body), Some(expected));
    }
}

#[tokio::test]
async fn a_calendar_part_is_read_up_to_its_cap_and_ignored_past_it() {
    let gmail = Gmail::start().await;
    let full = ics_padded(
        "full@example.com",
        MAX_ICS_BYTES - ics("full@example.com").len(),
    );
    assert_eq!(full.len(), MAX_ICS_BYTES);
    let body = body_of(
        &gmail,
        alternative_with(inline("2", "text/calendar", "", full.as_bytes())),
    )
    .await;
    assert_eq!(uid_of(&body), Some("full@example.com"), "at the cap");
    let over = format!("{full} ");
    gmail.server.reset().await;
    let body = body_of(
        &gmail,
        alternative_with(inline("2", "text/calendar", "", over.as_bytes())),
    )
    .await;
    assert_eq!(body.invitation, None, "one byte past it");
    assert_eq!(body.text, "Join us");
}

#[tokio::test]
async fn a_calendar_part_said_or_found_to_be_over_the_cap_is_ignored() {
    let gmail = Gmail::start().await;
    serve_attachment(&gmail, "ANGjdJ_big", ics("big@example.com").as_bytes(), 0).await;
    let said = fetched("2", "text/calendar", "", "ANGjdJ_big", MAX_ICS_BYTES + 1);
    let body = body_of(&gmail, alternative_with(said)).await;
    assert_eq!(
        body.invitation, None,
        "Gmail's size is checked before the GET"
    );
    assert_eq!(requests(&gmail).await, 1, "only the message");
    gmail.server.reset().await;
    let over = ics_padded("over@example.com", MAX_ICS_BYTES);
    serve_attachment(&gmail, "ANGjdJ_over", over.as_bytes(), 1).await;
    let found = fetched("2", "text/calendar", "", "ANGjdJ_over", 100);
    let body = body_of(&gmail, alternative_with(found)).await;
    assert_eq!(body.invitation, None, "the decoded data is checked");
    assert_eq!(requests(&gmail).await, 2, "the message and the part");
    assert!(
        !body.invitation_unknown,
        "a part too large says there is none Rail keeps"
    );
}

#[tokio::test]
async fn a_message_whose_only_part_is_the_invitation_is_still_read() {
    let gmail = Gmail::start().await;
    let payload = inline("", "text/calendar", "", ics("alone@example.com").as_bytes());
    let body = body_of(&gmail, payload).await;
    assert_eq!(uid_of(&body), Some("alone@example.com"));
    assert_eq!(body.text, "");
}

#[tokio::test]
async fn a_calendar_part_rail_cannot_fetch_costs_the_invitation_not_the_body() {
    let gmail = Gmail::start().await;
    let body = body_of(&gmail, alternative_with(gone_part(&gmail).await)).await;
    assert_eq!(requests(&gmail).await, 2, "the message and the part");
    assert_eq!(body.invitation, None);
    assert!(body.invitation_unknown, "Rail could not say");
    assert_eq!(body.text, "Join us");
}

/// A store whose `m1` holds an invitation to `kept@example.com` read from Gmail, answered.
async fn answered_invitation() -> Store {
    let gmail = Gmail::start().await;
    let mut store = one_message();
    let calendar = inline("2", "text/calendar", "", ics("kept@example.com").as_bytes());
    store_body(
        &mut store,
        body_of(&gmail, alternative_with(calendar)).await,
    );
    answer_by_mail(&store);
    store
}

/// `again`, a body whose invitation Rail could not read, stored over `store`'s answered
/// invitation, leaves the row and its answer.
#[track_caller]
fn assert_kept(store: &mut Store, again: Body) {
    assert!(again.invitation_unknown, "Rail could not say");
    store_body(store, again);
    let uid = parsed(store, "m1").map(|row| row.1);
    assert_eq!(uid, Some(Some("kept@example.com".into())));
    assert_eq!(answer(store, "m1"), Some(answered()));
}

#[tokio::test]
async fn a_refetch_whose_calendar_part_cannot_be_fetched_keeps_the_stored_invitation() {
    let mut store = answered_invitation().await;
    let gmail = Gmail::start().await;
    let again = body_of(&gmail, alternative_with(gone_part(&gmail).await)).await;
    assert_kept(&mut store, again);
}

#[tokio::test]
async fn a_refetch_whose_calendar_part_comes_without_its_data_keeps_the_stored_invitation() {
    let mut store = answered_invitation().await;
    let gmail = Gmail::start().await;
    Mock::given(path(format!(
        "{API_PATH}/messages/m1/attachments/ANGjdJ_empty"
    )))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"size": 400})))
    .expect(1)
    .mount(&gmail.server)
    .await;
    let empty = fetched("2", "text/calendar", "", "ANGjdJ_empty", 400);
    let again = body_of(&gmail, alternative_with(empty)).await;
    assert_kept(&mut store, again);
}

#[tokio::test]
async fn a_refetch_without_a_text_part_whose_calendar_part_fails_keeps_the_stored_invitation() {
    let mut store = answered_invitation().await;
    let gmail = Gmail::start().await;
    let alone = multipart("", "multipart/mixed", &[gone_part(&gmail).await]);
    let again = body_of(&gmail, alone).await;
    assert_eq!(again.text, "", "no text part");
    assert_kept(&mut store, again);
}

#[tokio::test]
async fn a_calendar_part_gmail_sends_without_its_data_says_nothing_unless_it_is_empty() {
    let cases = [
        (json!({"size": 400}), true),
        (json!({"size": 400, "data": ""}), true),
        (json!({"size": 0}), false),
    ];
    for (sent, unknown) in cases {
        let gmail = Gmail::start().await;
        let bare = json!({
            "partId": "2", "mimeType": "text/calendar", "filename": "",
            "headers": [{"name": "Content-Type", "value": "text/calendar"}],
            "body": sent
        });
        let body = body_of(&gmail, alternative_with(bare)).await;
        assert_eq!(body.invitation, None, "{sent}");
        assert_eq!(body.invitation_unknown, unknown, "{sent}");
    }
}

/// A calendar part Gmail sends separately whose GET answers 404.
async fn gone_part(gmail: &Gmail) -> Value {
    Mock::given(path(format!(
        "{API_PATH}/messages/m1/attachments/ANGjdJ_gone"
    )))
    .respond_with(ResponseTemplate::new(404))
    .expect(1)
    .mount(&gmail.server)
    .await;
    fetched("2", "text/calendar", "", "ANGjdJ_gone", 400)
}

#[tokio::test]
async fn a_forwarded_messages_invitation_is_not_this_messages() {
    let gmail = Gmail::start().await;
    let calendar = inline(
        "1.0.2",
        "text/calendar",
        "",
        ics("fwd@example.com").as_bytes(),
    );
    let unforwarded = body_of(&gmail, alternative_with(calendar.clone())).await;
    assert_eq!(
        uid_of(&unforwarded),
        Some("fwd@example.com"),
        "not forwarded"
    );
    gmail.server.reset().await;
    let mut forwarded = multipart("1", "message/rfc822", &[alternative_with(calendar)]);
    forwarded["parts"][0]["partId"] = json!("1.0");
    let payload = multipart(
        "",
        "multipart/mixed",
        &[part_json("text/plain", "text/plain", b"FYI"), forwarded],
    );
    let body = body_of(&gmail, payload).await;
    assert_eq!(body.invitation, None);
    assert_eq!(body.text, "FYI");
}

#[tokio::test]
async fn which_parts_count_as_an_invitation() {
    let data = ics("kind@example.com");
    let cases = [
        (inline("1", "application/ics", "", data.as_bytes()), None),
        (
            inline("1", "application/ics", "invite.txt", data.as_bytes()),
            None,
        ),
        (
            inline("1", "application/ics", "INVITE.ICS", data.as_bytes()),
            Some("kind@example.com"),
        ),
        (
            inline("1", "TEXT/Calendar", "", data.as_bytes()),
            Some("kind@example.com"),
        ),
        (
            inline("1", "text/calendar", "meeting", data.as_bytes()),
            Some("kind@example.com"),
        ),
    ];
    for (calendar, expected) in cases {
        let gmail = Gmail::start().await;
        let payload = multipart(
            "",
            "multipart/mixed",
            &[
                part_json("text/plain", "text/plain", b"hi"),
                calendar.clone(),
            ],
        );
        let body = body_of(&gmail, payload).await;
        assert_eq!(uid_of(&body), expected, "{calendar}");
    }
}

#[tokio::test]
async fn a_calendar_part_is_decoded_from_its_charset() {
    let gmail = Gmail::start().await;
    let latin1 = ics("cafe@example.com")
        .replace("Budget sync", "Caf\u{e9}")
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect::<Vec<u8>>();
    let mut calendar = inline("2", "text/calendar", "", &latin1);
    calendar["headers"][0]["value"] = json!("text/calendar; charset=ISO-8859-1; method=REQUEST");
    let body = body_of(&gmail, alternative_with(calendar)).await;
    let summary = body.invitation.and_then(|facts| facts.summary);
    assert_eq!(summary.as_deref(), Some("Caf\u{e9}"));
}

/// The summary of `data` sent inline as a calendar part of `content_type`.
async fn summary_of(data: &[u8], content_type: &str) -> Option<String> {
    let gmail = Gmail::start().await;
    let mut calendar = inline("2", "text/calendar", "", data);
    calendar["headers"][0]["value"] = json!(content_type);
    let body = body_of(&gmail, alternative_with(calendar)).await;
    body.invitation.and_then(|facts| facts.summary)
}

#[tokio::test]
async fn a_byte_order_mark_and_a_fold_inside_a_character_are_read_through() {
    let bom = b"\xEF\xBB\xBF";
    let marked = [bom.as_slice(), ics("bom@example.com").as_bytes()].concat();
    let summary = summary_of(&marked, "text/calendar; charset=UTF-8").await;
    assert_eq!(summary.as_deref(), Some("Budget sync"), "after a mark");
    // A fold may fall between the two bytes of a character (RFC 5545 3.1).
    let text = ics("fold@example.com").replace("Budget sync", "Caf\u{e9} sync");
    let (head, tail) = text.as_bytes().split_at(text.find('\u{e9}').unwrap() + 1);
    let split = [head, b"\r\n ", tail].concat();
    for content_type in ["text/calendar; charset=utf-8", "text/calendar"] {
        let summary = summary_of(&split, content_type).await;
        assert_eq!(summary.as_deref(), Some("Caf\u{e9} sync"), "{content_type}");
    }
}

/// `text` in UTF-16LE.
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// A UTF-16LE calendar part Gmail sends separately as `attachment`, said to be 100 bytes.
fn wide_part(attachment: &str) -> Value {
    let mut part = fetched("2", "text/calendar", "", attachment, 100);
    part["headers"][0]["value"] = json!("text/calendar; charset=UTF-16LE");
    part
}

#[tokio::test]
async fn a_two_byte_charset_is_read_and_capped_by_its_bytes_not_its_text() {
    let gmail = Gmail::start().await;
    // U+200A is the bytes 0A 20 in UTF-16LE: a line break and a space to a byte unfold.
    let text = ics("wide@example.com").replace("Budget sync", "Budget\u{200a}sync");
    serve_attachment(&gmail, "ANGjdJ_wide", &wide(&text), 1).await;
    let body = body_of(&gmail, alternative_with(wide_part("ANGjdJ_wide"))).await;
    assert_eq!(uid_of(&body), Some("wide@example.com"), "read");
    let summary = body.invitation.and_then(|facts| facts.summary);
    assert_eq!(
        summary.as_deref(),
        Some("Budget\u{200a}sync"),
        "not unfolded"
    );
    // One character past the cap in bytes, half of it as text: only the decoded bytes tell.
    let chars = MAX_ICS_BYTES / 2 + 1;
    let over = wide(&ics_padded(
        "over@example.com",
        chars - ics("over@example.com").len(),
    ));
    assert_eq!(over.len(), MAX_ICS_BYTES + 2);
    assert!(
        b64(&over).len() <= MAX_ICS_BASE64,
        "decoded, not refused unread"
    );
    gmail.server.reset().await;
    serve_attachment(&gmail, "ANGjdJ_over", &over, 1).await;
    let body = body_of(&gmail, alternative_with(wide_part("ANGjdJ_over"))).await;
    assert_eq!(body.invitation, None, "past the cap in bytes");
    assert!(!body.invitation_unknown, "too large: none Rail keeps");
}

#[tokio::test]
async fn a_calendar_part_is_looked_for_down_to_the_part_depth_cap() {
    let nested = |levels: usize| {
        let mut part = inline("9", "text/calendar", "", ics("deep@example.com").as_bytes());
        for _ in 0..levels {
            part = multipart("1", "multipart/mixed", &[part]);
        }
        part
    };
    let gmail = Gmail::start().await;
    let body = body_of(&gmail, nested(MAX_PART_DEPTH)).await;
    assert_eq!(uid_of(&body), Some("deep@example.com"), "at the cap");
    gmail.server.reset().await;
    let body = body_of(&gmail, nested(MAX_PART_DEPTH + 1)).await;
    assert_eq!(body.invitation, None, "one level past it");
}
