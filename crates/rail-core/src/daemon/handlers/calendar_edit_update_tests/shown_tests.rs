//! A change is judged against the event as it shows, the changes waiting to be sent drawn over
//! what the store holds: a title or description a read cut, that a waiting change replaced,
//! may be changed again, and without that waiting change the same change is refused as cut.

use super::super::calendar_edit_tests::{Edits, Held, edits, organized, rows};
use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::{
    change_row, changes_to, described, invalid, queued_changes, refusal, retitled, update,
};
use crate::calendar::change::CalendarChange;
use crate::calendar::event::EventChanges;
use crate::calendar::model::RemoteEvent;
use crate::ops::{BODY_REPLY_BYTES, CalendarUpdateRequest, WriteScope};
use crate::provider::mock::calendar::own_calendar;

/// More characters than a read keeps of a title.
const LONG: usize = 1_025;

/// "work"'s `events` on `primary`, the first with a waiting change of `changes`.
async fn first_changed(events: Vec<RemoteEvent>, changes: EventChanges) -> (Edits, Held) {
    edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let remote = events[0].remote_id.clone();
        let events = s.events(calendar, events);
        let change = CalendarChange::Update {
            base_etag: None,
            changes,
            zone: LOS_ANGELES.into(),
        };
        s.queue(change_row(
            account,
            (events[0], &remote),
            change,
            "t-waiting",
        ));
        Held {
            account,
            calendar,
            events,
        }
    })
    .await
}

fn cut_words(field: &str) -> String {
    format!(
        "This event's {field} is longer than Rail shows, so Rail cannot change it; change it in \
         Google Calendar."
    )
}

/// `changes` to `event`, sent with `token`.
fn sent_as(event: i64, changes: EventChanges, token: &str) -> CalendarUpdateRequest {
    CalendarUpdateRequest {
        client_token: token.into(),
        ..changes_to(event, WriteScope::One, changes)
    }
}

#[tokio::test]
async fn a_title_a_read_cut_that_a_waiting_change_shortened_may_be_changed_again() {
    let long = |remote| RemoteEvent {
        summary: "t".repeat(LONG),
        ..organized(remote)
    };
    let shortened = retitled(&"t".repeat(LONG), "Short");
    let (d, held) = first_changed(vec![long("stacked"), long("alone")], shortened).await;
    let again = || retitled("Short", "Shorter");

    let stacked = update(&d.client, &sent_as(held.events[0], again(), "t-stacked")).await;
    let alone = update(&d.client, &sent_as(held.events[1], again(), "t-alone")).await;

    assert_eq!(
        refusal(alone),
        invalid(&cut_words("title")),
        "the stored title"
    );
    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 2, "{stacked:?}");
    assert_eq!(queued_changes(&listed[1]), Some(again()));
}

#[tokio::test]
async fn a_description_a_read_cut_that_a_waiting_change_replaced_may_be_changed_again() {
    let big = |remote| RemoteEvent {
        body: Some("b".repeat(BODY_REPLY_BYTES + 1)),
        ..organized(remote)
    };
    let replaced = described("Short agenda");
    let (d, held) = first_changed(vec![big("stacked"), big("alone")], replaced).await;
    let again = || described("New agenda");

    let stacked = update(&d.client, &sent_as(held.events[0], again(), "t-stacked")).await;
    let alone = update(&d.client, &sent_as(held.events[1], again(), "t-alone")).await;

    assert_eq!(
        refusal(alone),
        invalid(&cut_words("description")),
        "the stored body"
    );
    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 2, "{stacked:?}");
    assert_eq!(queued_changes(&listed[1]), Some(again()));
}
