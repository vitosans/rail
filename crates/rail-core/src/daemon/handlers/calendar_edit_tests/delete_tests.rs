//! `calendar.delete`'s rows: the event, its series on both scopes and its UID, the label and
//! start as the event shows, and the grace.

use jiff::civil::date;

use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::super::calendar_respond_tests::{DAY, nine};
use super::{
    Held, delete, delete_request, edits, new_event, organized, rows, weekly, work_with, written,
};
use crate::auth::unix_now;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{EventChanges, TextChange};
use crate::calendar::model::{RemoteEvent, Response};
use crate::ops::{CalendarDeleteRequest, Untrusted, WriteScope};
use crate::provider::mock::calendar::{all_day_event, own_calendar};
use crate::store::calendar_outbox::{CalendarOutboxKind, CalendarOutboxRow, NewCalendarWrite};

/// How long a change queued with `grace` waits, in seconds.
const GRACE: i64 = 10;

/// A deletion's row as the tests compare it: the kind, scope and event; the event's remote id,
/// series and UID; the label, start and key; the change.
type DeleteFields = (
    (CalendarOutboxKind, ChangeScope, Option<i64>),
    (Option<String>, Option<String>, Option<String>),
    (String, Option<i64>, Option<String>),
    Option<CalendarChange>,
);

/// The fields of a deletion's row.
fn delete_fields(row: &CalendarOutboxRow) -> DeleteFields {
    (
        (row.kind, row.scope, row.event_id),
        (
            row.event_remote.clone(),
            row.series_remote.clone(),
            row.ical_uid.clone(),
        ),
        (row.label.clone(), row.starts_at, row.create_key.clone()),
        row.change.clone(),
    )
}

#[tokio::test]
async fn a_deletion_queues_a_row_naming_the_event_and_its_series_on_both_scopes() {
    let lone = organized("lone");
    let (d, held) = work_with(vec![lone, weekly("w1", 1), weekly("w2", 2)]).await;
    let one = (WriteScope::One, ChangeScope::One);
    let series = (WriteScope::Series, ChangeScope::Series);
    let cases = [
        (held.events[0], one, "lone", None, None),
        (held.events[1], one, "w1", Some("weekly"), Some("uid-w1")),
        (held.events[2], series, "w2", Some("weekly"), Some("uid-w2")),
    ];

    for (n, (event, (scope, queued_scope), remote, series, uid)) in cases.into_iter().enumerate() {
        let request = delete_request(event, scope, &format!("tok-{n}"));
        let answer = delete(&d.client, &request).await;
        let queued = rows(&d, held.account);
        assert_eq!(queued.len(), n + 1, "{answer:?}");
        let row = &queued[n];
        assert_eq!(answer, Ok(written(row.id, &format!("tok-{n}"))));
        let start = nine() + i64::try_from(n).unwrap() * DAY;
        let expected = (
            (CalendarOutboxKind::Delete, queued_scope, Some(event)),
            (
                Some(remote.to_string()),
                series.map(str::to_string),
                uid.map(str::to_string),
            ),
            (format!("Event {remote}"), Some(start), None::<String>),
            Some(CalendarChange::Delete),
        );
        assert_eq!(delete_fields(row), expected);
    }
}

#[tokio::test]
async fn an_all_day_deletion_keeps_the_events_date_and_grace_holds_it_back() {
    let all_day = RemoteEvent {
        my_response: Response::Organizer,
        ..all_day_event("holiday", date(2026, 11, 2), date(2026, 11, 3))
    };
    let (d, held) = work_with(vec![all_day, organized("lone")]).await;
    let request = CalendarDeleteRequest {
        grace: true,
        ..delete_request(held.events[0], WriteScope::One, "tok-1")
    };
    let before = unix_now();

    let answer = delete(&d.client, &request).await;
    let lone = delete_request(held.events[1], WriteScope::One, "tok-2");
    let at_once = delete(&d.client, &lone).await;

    let after = unix_now();
    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 2, "{answer:?} {at_once:?}");
    let row = &queued[0];
    assert_eq!(
        (row.starts_at, row.start_date.as_deref()),
        (None, Some("2026-11-02"))
    );
    let delayed = before + GRACE..=after + GRACE;
    assert!(delayed.contains(&row.not_before), "{}", row.not_before);
    let not_before = queued[1].not_before;
    assert!((before..=after).contains(&not_before), "{not_before}");
}

/// A deletion sent again answers the row its first run made, even when it now names another
/// event.
#[tokio::test]
async fn a_deletion_sent_again_answers_its_first_row_whatever_it_names() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let request = CalendarDeleteRequest {
        grace: true,
        ..delete_request(held.events[0], WriteScope::One, "tok-1")
    };
    let elsewhere = CalendarDeleteRequest {
        event: 999,
        ..request.clone()
    };

    let first = delete(&d.client, &request).await;
    let again = delete(&d.client, &request).await;
    let moved = delete(&d.client, &elsewhere).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{first:?}");
    assert_eq!(first, Ok(written(queued[0].id, "tok-1")));
    assert_eq!(again, first);
    assert_eq!(moved, first);
}

/// A deletion is labelled with the event as a read shows it, a waiting change drawn over it.
#[tokio::test]
async fn a_deletion_behind_a_waiting_retitle_is_labelled_with_the_new_title() {
    let (d, held) = edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let events = s.events(calendar, vec![organized("standup")]);
        let changes = EventChanges {
            title: Some(TextChange {
                before: Untrusted::new("Event standup".into()),
                after: "Retro".into(),
            }),
            ..EventChanges::default()
        };
        let change = CalendarChange::Update {
            base_etag: None,
            changes,
            zone: LOS_ANGELES.into(),
        };
        s.queue(NewCalendarWrite {
            change,
            event_id: Some(events[0]),
            event_remote: Some("standup".into()),
            create_key: None,
            ..new_event(account, "primary", "t-retitle", "unused")
        });
        Held {
            account,
            calendar,
            events,
        }
    })
    .await;

    let request = delete_request(held.events[0], WriteScope::One, "tok-1");
    let answer = delete(&d.client, &request).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 2, "{answer:?}");
    assert_eq!(queued[1].label, "Retro");
}
