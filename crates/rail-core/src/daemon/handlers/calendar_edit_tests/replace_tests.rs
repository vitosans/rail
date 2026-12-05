//! A new event saved again in place of a waiting or failed one: its provisional event swaps,
//! its key is kept, and a repeated token takes nothing more.

use super::super::calendar_read_tests::{WORK, account, events, span};
use super::{
    CORP_ACCOUNT, Edits, Held, NOW, TITLE, create, create_request, draft, edits, new_event, rows,
    token, work_with, written,
};
use crate::config::AccountKind;
use crate::ops::op::CalendarChangeRead;
use crate::ops::{
    CalendarChangeRequest, CalendarCreateRequest, ErrorCode, EventDraft, RowToken, doubt_unsettled,
};
use crate::provider::mock::calendar::own_calendar;
use crate::store::outbox::Failure;

/// The provisional events a read of the Monday shows: their ids and titles.
async fn provisional(d: &Edits) -> Vec<(i64, String)> {
    let listed = events(&d.client, &span("2026-11-02", "2026-11-03"))
        .await
        .unwrap();
    (listed.events.iter())
        .filter(|event| event.id < 0)
        .map(|event| (event.id, event.summary.get().clone()))
        .collect()
}

/// `draft` retitled `title`, saved again in place of `replaces` under `token`.
fn saved_again(
    calendar: i64,
    title: &str,
    replaces: RowToken,
    token: &str,
) -> CalendarCreateRequest {
    CalendarCreateRequest {
        draft: EventDraft {
            title: title.into(),
            ..draft()
        },
        replaces: Some(replaces),
        ..create_request(calendar, token)
    }
}

#[tokio::test]
async fn a_new_event_saved_again_swaps_its_provisional_event_and_keeps_its_key() {
    let (d, held) = work_with(Vec::new()).await;
    let first = create(&d.client, &create_request(held.calendar, "tok-1")).await;
    let old = rows(&d, held.account);
    assert_eq!(old.len(), 1, "{first:?}");
    assert_eq!(provisional(&d).await, [(-old[0].id, TITLE.to_string())]);

    let request = saved_again(
        held.calendar,
        "Budget review",
        token(old[0].id, "tok-1"),
        "tok-2",
    );
    let answer = create(&d.client, &request).await;

    let new = rows(&d, held.account);
    assert_eq!(new.len(), 1, "{answer:?}");
    assert_eq!(answer, Ok(written(new[0].id, "tok-2")));
    assert_eq!(
        provisional(&d).await,
        [(-new[0].id, "Budget review".to_string())]
    );
    assert_eq!(new[0].create_key, old[0].create_key, "the key is kept");
    assert_eq!(new[0].event_remote, old[0].event_remote);
}

/// A new event the provider refused on its first try (a 400, say) reached nothing, so it is
/// saved again under its own key.
#[tokio::test]
async fn a_refused_new_event_not_in_doubt_is_replaced_and_keeps_its_key() {
    let (d, (held, failed)) = edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let failed = s.queue(new_event(account, "primary", "tok-1", &"k".repeat(26)));
        assert_eq!(s.claim(account), Some(failed));
        s.fail(
            failed,
            Failure::Permanent("Google Calendar refused it".into()),
            false,
        );
        let held = Held {
            account,
            calendar,
            events: Vec::new(),
        };
        (held, failed)
    })
    .await;

    let request = saved_again(
        held.calendar,
        "Budget review",
        token(failed, "tok-1"),
        "tok-2",
    );
    let answer = create(&d.client, &request).await;

    let new = rows(&d, held.account);
    let kept: Vec<_> = new
        .iter()
        .map(|r| (r.client_token.as_str(), r.create_key.clone()))
        .collect();
    assert_eq!(kept, [("tok-2", Some("k".repeat(26)))], "{answer:?}");
    assert_eq!(answer, Ok(written(new[0].id, "tok-2")));
}

/// A Microsoft 365 new event whose try ended without an answer is neither given back nor
/// saved again, and both refusals name the account's own service.
#[tokio::test]
async fn a_microsoft_365_new_event_in_doubt_is_refused_with_its_service_by_both_takers() {
    let (d, (calendar, doubt)) = edits(&[CORP_ACCOUNT.to_string()], |s| {
        let corp = s.account("corp");
        let calendar = s.calendars(corp, vec![own_calendar("primary")])[0];
        let doubt = s.queue(new_event(corp, "primary", "tok-1", &"k".repeat(26)));
        assert_eq!(s.claim(corp), Some(doubt));
        let busy = Failure::Transient {
            error: "busy".into(),
            retry_at: NOW + 3600,
        };
        s.fail(doubt, busy, true);
        (calendar, doubt)
    })
    .await;
    let row = token(doubt, "tok-1");

    let change = CalendarChangeRequest { row: row.clone() };
    let given = d.client.call::<CalendarChangeRead>(&change).await;
    let given = given.err().map(|error| (error.code, error.message));
    let request = saved_again(calendar, "Budget review", row, "tok-2");
    let saved = create(&d.client, &request).await;
    let saved = saved.err().map(|error| (error.code, error.message));

    let refused = Some((ErrorCode::InvalidInput, doubt_unsettled(AccountKind::M365)));
    assert_eq!(given, refused, "calendar.change");
    assert_eq!(saved, refused, "a new event saved again");
}

/// A new event saved again that is sent again answers the row its first run made.
#[tokio::test]
async fn a_repeated_token_with_replaces_takes_nothing_more() {
    let (d, held) = work_with(Vec::new()).await;
    let first = create(&d.client, &create_request(held.calendar, "tok-1")).await;
    let old = rows(&d, held.account);
    assert_eq!(old.len(), 1, "{first:?}");
    let request = saved_again(
        held.calendar,
        "Budget review",
        token(old[0].id, "tok-1"),
        "tok-2",
    );

    let saved = create(&d.client, &request).await;
    let again = create(&d.client, &request).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{first:?} {saved:?}");
    assert_eq!(saved, Ok(written(queued[0].id, "tok-2")));
    assert_eq!(again, saved);
}
