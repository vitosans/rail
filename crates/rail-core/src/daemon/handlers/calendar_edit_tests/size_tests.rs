//! The size of a kept change: `calendar.change` gives a row's file or changes back, so a new
//! event or a change whose answer would not fit a reply is refused before it is queued, and
//! the largest that is kept reads back within a frame.

use super::super::reply_budget::REPLY_BUDGET_BYTES;
use super::{create, create_request, draft, organized, rows, work_with};
use crate::calendar::event::{EventChanges, Guest, TextChange};
use crate::calendar::model::Role;
use crate::daemon::MAX_FRAME_BYTES;
use crate::ops::op::{CalendarChangeRead, CalendarUpdate};
use crate::ops::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarCreateRequest, CalendarUpdateRequest,
    ErrorCode, EventDraft, RowToken, Untrusted, WriteKind, WriteScope, WriteState,
};

const TOO_LARGE: &str =
    "This change is too large for Rail to keep; make the description shorter or add fewer guests.";

/// A new event of calendar `calendar` whose saved file is `len` plain letters.
fn with_text(calendar: i64, len: usize) -> CalendarCreateRequest {
    CalendarCreateRequest {
        text: "a".repeat(len),
        ..create_request(calendar, "tok-big")
    }
}

/// The bytes of a waiting new event's `calendar.change` answer around its file.
fn answer_overhead(calendar: i64) -> usize {
    let answer = CalendarChangeResponse {
        kind: WriteKind::Create,
        state: WriteState::Queued,
        calendar,
        event: None,
        scope: WriteScope::One,
        text: Some(String::new()),
        changes: None,
    };
    serde_json::to_vec(&answer).unwrap().len()
}

fn refusal<T>(result: Result<T, crate::ops::OpError>) -> Option<(ErrorCode, String)> {
    result.err().map(|error| (error.code, error.message))
}

#[tokio::test]
async fn a_new_event_whose_answer_would_pass_the_budget_is_refused_and_not_queued() {
    let (d, held) = work_with(Vec::new()).await;
    let request = with_text(held.calendar, REPLY_BUDGET_BYTES);
    assert!(serde_json::to_vec(&request).unwrap().len() < MAX_FRAME_BYTES);

    let refused = refusal(create(&d.client, &request).await);

    assert_eq!(
        refused,
        Some((ErrorCode::InvalidInput, TOO_LARGE.to_string()))
    );
    assert_eq!(rows(&d, held.account), []);
}

/// The draft's own rules come before the size of the kept change: this file alone is too large
/// to keep.
#[tokio::test]
async fn a_bad_guest_is_refused_before_the_size_of_the_kept_new_event() {
    let (d, held) = work_with(Vec::new()).await;
    let mut guests = draft().guests;
    guests[0].address = "dana".into();
    let request = CalendarCreateRequest {
        draft: EventDraft { guests, ..draft() },
        ..with_text(held.calendar, REPLY_BUDGET_BYTES)
    };

    let refused = refusal(create(&d.client, &request).await);

    let words = "Rail cannot add a guest in Guests: an address has no @";
    assert_eq!(refused, Some((ErrorCode::InvalidInput, words.to_string())));
    assert_eq!(rows(&d, held.account), []);
}

#[tokio::test]
async fn the_largest_new_event_kept_reads_back_within_a_frame() {
    let (d, held) = work_with(Vec::new()).await;
    let largest = REPLY_BUDGET_BYTES - answer_overhead(held.calendar);

    let over = refusal(create(&d.client, &with_text(held.calendar, largest + 1)).await);
    let kept = create(&d.client, &with_text(held.calendar, largest)).await;

    assert_eq!(over, Some((ErrorCode::InvalidInput, TOO_LARGE.to_string())));
    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{kept:?}");
    let row = RowToken {
        row: queued[0].id,
        client_token: "tok-big".into(),
    };
    let answer = d
        .client
        .call::<CalendarChangeRead>(&CalendarChangeRequest { row })
        .await;
    let encoded = answer
        .as_ref()
        .map(|a| serde_json::to_vec(a).unwrap().len());
    assert_eq!(encoded, Ok(REPLY_BUDGET_BYTES));
    const { assert!(REPLY_BUDGET_BYTES < MAX_FRAME_BYTES) };
}

/// A change's `before` is the provider's text, which the request carries unchecked: its size
/// is bounded the same way.
#[tokio::test]
async fn a_change_whose_answer_would_pass_the_budget_is_refused_and_not_queued() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let changes = EventChanges {
        description: Some(TextChange {
            before: Untrusted::new("b".repeat(REPLY_BUDGET_BYTES)),
            after: "Agenda".into(),
        }),
        ..EventChanges::default()
    };
    let request = CalendarUpdateRequest {
        event: held.events[0],
        scope: WriteScope::One,
        base_etag: None,
        changes,
        zone: "America/Los_Angeles".into(),
        replaces: None,
        grace: false,
        client_token: "tok-big".into(),
    };

    let refused = refusal(d.client.call::<CalendarUpdate>(&request).await);

    assert_eq!(
        refused,
        Some((ErrorCode::InvalidInput, TOO_LARGE.to_string()))
    );
    assert_eq!(rows(&d, held.account), []);
}

/// A new event of `calendar` with `count` guests whose names are 1,024 control characters.
fn named_with_controls(calendar: i64, count: usize) -> CalendarCreateRequest {
    let guests = (0..count)
        .map(|n| Guest {
            address: format!("g{n:03}@example.com"),
            name: Some("\u{1}".repeat(1_024)),
            role: Role::Required,
        })
        .collect();
    CalendarCreateRequest {
        draft: EventDraft { guests, ..draft() },
        ..create_request(calendar, "tok-1")
    }
}

/// 200 guests whose names are 1,024 control characters encode past a frame, since JSON writes
/// each such character as six bytes; as many as a frame holds reach the daemon, and the guest
/// rule refuses them.
#[tokio::test]
async fn guests_named_with_control_characters_are_refused_by_the_guest_rule_first() {
    let (d, held) = work_with(Vec::new()).await;
    let encoded = |count| serde_json::to_vec(&named_with_controls(held.calendar, count)).unwrap();
    assert!(
        encoded(200).len() > MAX_FRAME_BYTES,
        "200 such guests cannot be framed"
    );
    let fits = (1..200)
        .rev()
        .find(|count| encoded(*count).len() < MAX_FRAME_BYTES);
    let request = named_with_controls(held.calendar, fits.unwrap_or(1));

    let refused = refusal(create(&d.client, &request).await);

    let words = "Rail cannot add a guest in Guests: an address holds a control or format character";
    assert_eq!(refused, Some((ErrorCode::InvalidInput, words.to_string())));
    assert_eq!(rows(&d, held.account), []);
}
