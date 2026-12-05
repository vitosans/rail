//! A failed change saved again in its place: a row of another event, a new event's row or an
//! event waiting to be deleted is refused, and the saved change takes no other row.

use super::super::calendar_edit_tests::{
    Edits, Held, edits, new_event, organized, rows, token, weekly, written,
};
use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::{change_row, changes_to, invalid, refusal, retitled, update};
use crate::calendar::change::CalendarChange;
use crate::ops::{CalendarUpdateRequest, WriteScope};
use crate::provider::mock::calendar::own_calendar;
use crate::store::outbox::Failure;

/// "work"'s stand-up and lunch, with a failed change of each, a waiting deletion of the
/// occurrence `w1`, and a waiting new event; the ids.
async fn failed_changes() -> (Edits, (Held, Vec<i64>)) {
    edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let held = vec![organized("standup"), organized("lunch"), weekly("w1", 1)];
        let events = s.events(calendar, held);
        let mut failed = Vec::new();
        for (n, (event, remote)) in events.iter().zip(["standup", "lunch"]).enumerate() {
            let changes = retitled("a", "b");
            let zone = LOS_ANGELES.into();
            let change = CalendarChange::Update {
                base_etag: None,
                changes,
                zone,
            };
            let id = s.queue(change_row(
                account,
                (*event, remote),
                change,
                &format!("t-failed-{n}"),
            ));
            assert_eq!(s.claim(account), Some(id));
            s.fail(id, Failure::Permanent("conflict".into()), false);
            failed.push(id);
        }
        s.queue(change_row(
            account,
            (events[2], "w1"),
            CalendarChange::Delete,
            "t-del",
        ));
        failed.push(s.queue(new_event(account, "primary", "t-new", &"k".repeat(26))));
        (
            Held {
                account,
                calendar,
                events,
            },
            failed,
        )
    })
    .await
}

#[tokio::test]
async fn a_failed_change_is_saved_again_in_its_place_and_no_other_row_is_taken() {
    let (d, (held, rows_seeded)) = failed_changes().await;
    let saving = |event, replaces, token: &str| CalendarUpdateRequest {
        replaces: Some(replaces),
        client_token: token.into(),
        ..changes_to(event, WriteScope::One, retitled("Event standup", "Standup"))
    };
    let here = |row: i64| format!("Change r{row} cannot be edited here.");
    let before = rows(&d, held.account);

    let other_event = refusal(
        update(
            &d.client,
            &saving(held.events[0], token(rows_seeded[1], "t-failed-1"), "t-a"),
        )
        .await,
    );
    let a_create = refusal(
        update(
            &d.client,
            &saving(held.events[0], token(rows_seeded[2], "t-new"), "t-b"),
        )
        .await,
    );
    let deleting = refusal(
        update(
            &d.client,
            &saving(held.events[2], token(rows_seeded[0], "t-failed-0"), "t-c"),
        )
        .await,
    );

    assert_eq!(other_event, invalid(&here(rows_seeded[1])));
    assert_eq!(a_create, invalid(&here(rows_seeded[2])));
    let waiting = "This event is waiting to be deleted; undo the delete first.";
    assert_eq!(deleting, invalid(waiting), "the deletion comes first");
    assert_eq!(rows(&d, held.account), before, "no row changed");
    let answer = update(
        &d.client,
        &saving(held.events[0], token(rows_seeded[0], "t-failed-0"), "t-d"),
    )
    .await;
    let ids: Vec<i64> = rows(&d, held.account).iter().map(|row| row.id).collect();
    assert!(!ids.contains(&rows_seeded[0]), "{answer:?}");
    assert_eq!(answer, Ok(written(*ids.last().unwrap_or(&0), "t-d")));
}
