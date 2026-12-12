//! A change sent again with its token answers the row its first run made and changes nothing,
//! with or without the failed change it took the place of; and the grace a change waits.

use super::super::calendar_edit_tests::{
    Edits, Held, edits, organized, rows, token, work_with, written,
};
use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::{change_row, changes_to, retitled, update};
use crate::auth::unix_now;
use crate::calendar::change::CalendarChange;
use crate::ops::{CalendarUpdateRequest, WriteScope};
use crate::provider::mock::calendar::own_calendar;
use crate::store::outbox::Failure;

/// How long a change queued with `grace` waits, in seconds.
const GRACE: i64 = 10;

#[tokio::test]
async fn a_change_sent_again_answers_its_first_row_and_queues_no_second() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let changes = retitled("Event standup", "Standup");
    let request = changes_to(held.events[0], WriteScope::One, changes);

    let first = update(&d.client, &request).await;
    let again = update(&d.client, &request).await;

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{first:?}");
    assert_eq!(first, Ok(written(listed[0].id, "tok-1")));
    assert_eq!(again, first);
}

/// "work"'s stand-up with a failed change of it; the failed row.
async fn failed_standup() -> (Edits, (Held, i64)) {
    edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let events = s.events(calendar, vec![organized("standup")]);
        let change = CalendarChange::Update {
            base_etag: None,
            changes: retitled("a", "b"),
            zone: LOS_ANGELES.into(),
        };
        let failed = s.queue(change_row(
            account,
            (events[0], "standup"),
            change,
            "t-failed",
        ));
        assert_eq!(s.claim(account), Some(failed));
        s.fail(failed, Failure::Permanent("conflict".into()), false);
        let held = Held {
            account,
            calendar,
            events,
        };
        (held, failed)
    })
    .await
}

/// The second run finds its token queued before it looks for the row the first run took.
#[tokio::test]
async fn a_failed_change_saved_again_and_sent_again_answers_its_first_new_row() {
    let (d, (held, failed)) = failed_standup().await;
    let request = CalendarUpdateRequest {
        replaces: Some(token(failed, "t-failed")),
        client_token: "tok-r".into(),
        ..changes_to(held.events[0], WriteScope::One, retitled("a", "Standup"))
    };

    let saved = update(&d.client, &request).await;
    let after_save = rows(&d, held.account);
    let again = update(&d.client, &request).await;

    assert_eq!(after_save.len(), 1, "{saved:?}");
    assert_eq!(saved, Ok(written(after_save[0].id, "tok-r")));
    assert_eq!(again, saved, "the row the first run queued");
    assert_eq!(rows(&d, held.account), after_save);
}

#[tokio::test]
async fn grace_holds_a_change_back_and_no_grace_does_not() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let change = |grace, title: &str| CalendarUpdateRequest {
        grace,
        client_token: title.into(),
        ..changes_to(held.events[0], WriteScope::One, retitled("x", title))
    };
    let before = unix_now();

    let held_back = update(&d.client, &change(true, "tok-1")).await;
    let at_once = update(&d.client, &change(false, "tok-2")).await;

    let after = unix_now();
    let not_before: Vec<i64> = (rows(&d, held.account).iter())
        .map(|row| row.not_before)
        .collect();
    assert_eq!(not_before.len(), 2, "{held_back:?} {at_once:?}");
    let delayed = before + GRACE..=after + GRACE;
    assert!(delayed.contains(&not_before[0]), "{not_before:?}");
    assert!((before..=after).contains(&not_before[1]), "{not_before:?}");
}
