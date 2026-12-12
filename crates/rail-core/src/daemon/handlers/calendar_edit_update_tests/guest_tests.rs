//! A change's guests, judged against the guests the event shows: changes that change nothing
//! dropped, a guest named twice refused, a guest the reply left out kept, and the guest cap.

use super::super::calendar_edit_tests::{Held, edits, rows, work_with};
use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account, event};
use super::{
    NAMED_TWICE, NOTHING, TOO_MANY, adding, attendee, change_row, changes_to, guest, guests,
    invalid, queued_changes, refusal, retitled, update, with_guests,
};
use crate::calendar::change::CalendarChange;
use crate::calendar::event::{EventChanges, RoleChange};
use crate::calendar::event_rules::MAX_GUESTS;
use crate::calendar::model::{Attendee, Role};
use crate::ops::{
    ATTENDEE_REPLY_BYTES, AttendeeInfo, CalendarUpdateRequest, Untrusted, WriteScope,
};
use crate::provider::mock::calendar::own_calendar;

/// A list of 185 guests whose reply holds the first 182 and leaves the last 3 out: each guest's
/// encoding is the same length, so the count that fits is the budget over one guest's cost.
fn too_many_to_show() -> Vec<Attendee> {
    let padded = |n: usize| Attendee {
        name: Some("n".repeat(1_024)),
        ..attendee(
            &format!("{}{n:03}@example.com", "x".repeat(300)),
            Role::Required,
        )
    };
    let cost = serde_json::to_vec(&AttendeeInfo::from(padded(0)))
        .unwrap()
        .len()
        + 1;
    let shown = ATTENDEE_REPLY_BYTES / cost;
    (0..shown + 3).map(padded).collect()
}

#[tokio::test]
async fn a_guest_is_added_to_an_event_whose_reply_left_guests_out() {
    let (d, held) = work_with(vec![with_guests(too_many_to_show())]).await;
    let shown = event(&d.client, held.events[0]).await.unwrap();
    assert_eq!(shown.attendees_left_out, 3);
    let request = changes_to(
        held.events[0],
        WriteScope::One,
        adding(vec![guest("dana@example.com", Role::Optional)]),
    );

    let answer = update(&d.client, &request).await;

    assert_eq!(rows(&d, held.account).len(), 1, "{answer:?}");
}

/// The guest list a change is judged against is the whole one, not the reply's.
#[tokio::test]
async fn a_guest_the_reply_left_out_may_be_removed() {
    let listed = too_many_to_show();
    let left_out = listed.last().map(|a| a.address.clone()).unwrap_or_default();
    let (d, held) = work_with(vec![with_guests(listed)]).await;
    let removal = EventChanges {
        removed: vec![Untrusted::new(left_out)],
        ..EventChanges::default()
    };

    let request = changes_to(held.events[0], WriteScope::One, removal.clone());
    let answer = update(&d.client, &request).await;

    let queued = rows(&d, held.account);
    assert_eq!(queued.len(), 1, "{answer:?}");
    assert_eq!(queued_changes(&queued[0]), Some(removal));
}

/// The cap counts the guests the reply left out: these additions fit beside the guests it
/// holds, and not beside the whole list.
#[tokio::test]
async fn the_cap_counts_the_guests_the_reply_left_out() {
    let listed = too_many_to_show();
    let shown = listed.len() - 3;
    let (d, held) = work_with(vec![with_guests(listed)]).await;
    let added = (0..MAX_GUESTS - shown)
        .map(|n| guest(&format!("new{n:03}@example.com"), Role::Required))
        .collect();

    let request = changes_to(held.events[0], WriteScope::One, adding(added));
    let refused = refusal(update(&d.client, &request).await);

    assert_eq!(refused, invalid(TOO_MANY));
    assert_eq!(rows(&d, held.account), []);
}

/// An event a read shows past the cap still takes changes that add no new guest: a removal, a
/// move, and an addition of a guest it lists with the other role.
#[tokio::test]
async fn an_event_past_the_cap_takes_changes_that_add_no_new_guest() {
    let (d, held) = work_with(vec![with_guests(guests(MAX_GUESTS + 5))]).await;
    let removal = EventChanges {
        removed: vec![Untrusted::new("g000@example.com".into())],
        ..EventChanges::default()
    };
    let move_one = EventChanges {
        role_changed: vec![moved("g001@example.com", Role::Optional)],
        ..EventChanges::default()
    };
    let listed_again = adding(vec![guest("g002@example.com", Role::Optional)]);

    for (n, changes) in [removal, move_one, listed_again].into_iter().enumerate() {
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(held.events[0], WriteScope::One, changes.clone())
        };
        let answer = update(&d.client, &request).await;
        let queued = rows(&d, held.account);
        assert_eq!(queued.len(), n + 1, "{answer:?}");
        assert_eq!(queued_changes(&queued[n]), Some(changes));
    }
}

/// Neither a room nor the account's own address is a guest a change can name.
#[tokio::test]
async fn removing_or_moving_the_account_itself_or_a_room_changes_nothing() {
    let listed = vec![
        attendee("me@example.com", Role::Required),
        attendee("room@example.com", Role::Resource),
    ];
    let (d, held) = work_with(vec![with_guests(listed)]).await;
    let removed = |address: &str| EventChanges {
        removed: vec![Untrusted::new(address.into())],
        ..EventChanges::default()
    };
    let moves = |address: &str, role| EventChanges {
        role_changed: vec![moved(address, role)],
        ..EventChanges::default()
    };
    let cases = [
        removed("me@example.com"),
        removed("room@example.com"),
        moves("me@example.com", Role::Optional),
        moves("room@example.com", Role::Required),
    ];

    for changes in cases {
        let request = changes_to(held.events[0], WriteScope::One, changes);
        let refused = refusal(update(&d.client, &request).await);
        assert_eq!(refused, invalid(NOTHING), "{request:?}");
    }
    assert_eq!(rows(&d, held.account), []);
}

#[tokio::test]
async fn with_201_guests_a_removal_is_queued_and_an_addition_refused() {
    let (d, held) = work_with(vec![with_guests(guests(201))]).await;
    let removal = EventChanges {
        removed: vec![Untrusted::new("g000@example.com".into())],
        ..EventChanges::default()
    };
    let add = adding(vec![guest("dana@example.com", Role::Required)]);

    let added = refusal(update(&d.client, &changes_to(held.events[0], WriteScope::One, add)).await);
    let removed = update(
        &d.client,
        &changes_to(held.events[0], WriteScope::One, removal),
    )
    .await;

    assert_eq!(added, invalid(TOO_MANY));
    assert_eq!(rows(&d, held.account).len(), 1, "{removed:?}");
}

/// The cap counts the guests a change leaves, not rooms or the account itself.
#[tokio::test]
async fn the_cap_counts_neither_the_room_nor_the_account_itself() {
    let mut listed = guests(199);
    listed.push(attendee("me@example.com", Role::Required));
    listed.push(attendee("room@example.com", Role::Resource));
    let (d, held) = work_with(vec![with_guests(listed)]).await;
    let one = adding(vec![guest("a@example.com", Role::Required)]);
    let two = adding(vec![
        guest("b@example.com", Role::Required),
        guest("c@example.com", Role::Optional),
    ]);

    let refused =
        refusal(update(&d.client, &changes_to(held.events[0], WriteScope::One, two)).await);
    let queued = update(&d.client, &changes_to(held.events[0], WriteScope::One, one)).await;

    assert_eq!(refused, invalid(TOO_MANY), "201 guests");
    assert_eq!(rows(&d, held.account).len(), 1, "200 guests: {queued:?}");
}

fn moved(address: &str, role: Role) -> RoleChange {
    RoleChange {
        address: Untrusted::new(address.into()),
        role,
    }
}

#[tokio::test]
async fn guest_changes_that_change_nothing_are_dropped_and_a_guest_named_twice_refused() {
    let dana = attendee("dana@example.com", Role::Required);
    let (d, held) = work_with(vec![with_guests(vec![dana])]).await;
    let removed = |address: &str| EventChanges {
        removed: vec![Untrusted::new(address.into())],
        ..EventChanges::default()
    };
    let moves = |change| EventChanges {
        role_changed: vec![change],
        ..EventChanges::default()
    };
    let twice = EventChanges {
        removed: vec![Untrusted::new("SAM@example.com".into())],
        ..adding(vec![guest("sam@example.com", Role::Required)])
    };
    let cases = [
        (twice, NAMED_TWICE),
        (removed("gone@example.com"), NOTHING),
        (moves(moved("gone@example.com", Role::Optional)), NOTHING),
        (
            adding(vec![guest("Dana@Example.com", Role::Required)]),
            NOTHING,
        ),
        (moves(moved("dana@example.com", Role::Required)), NOTHING),
    ];

    for (changes, words) in cases {
        let request = changes_to(held.events[0], WriteScope::One, changes);
        let refused = refusal(update(&d.client, &request).await);
        assert_eq!(refused, invalid(words));
    }
    assert_eq!(rows(&d, held.account), []);
}

/// Someone else removed a guest after the file opened: the save still changes the title.
#[tokio::test]
async fn a_title_change_with_a_stale_removal_queues_the_title_alone() {
    let (d, held) = work_with(vec![with_guests(Vec::new())]).await;
    let changes = EventChanges {
        removed: vec![Untrusted::new("sam@example.com".into())],
        ..retitled("Event standup", "Standup")
    };

    let answer = update(
        &d.client,
        &changes_to(held.events[0], WriteScope::One, changes),
    )
    .await;

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{answer:?}");
    assert_eq!(
        queued_changes(&listed[0]),
        Some(retitled("Event standup", "Standup"))
    );
}

/// The provider only sets the role of a guest already there, so the cap counts a move.
#[tokio::test]
async fn an_added_guest_already_there_with_the_other_role_is_queued_as_a_move() {
    let mut listed = guests(200);
    listed[0].role = Role::Optional;
    let (d, held) = work_with(vec![with_guests(listed)]).await;
    let changes = adding(vec![guest("g000@example.com", Role::Required)]);

    let answer = update(
        &d.client,
        &changes_to(held.events[0], WriteScope::One, changes.clone()),
    )
    .await;

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{answer:?}");
    assert_eq!(queued_changes(&listed[0]), Some(changes));
}

/// A change waiting to be sent added a guest; the next edit removes that guest.
#[tokio::test]
async fn a_removal_of_a_guest_a_waiting_change_added_is_queued() {
    let (d, (held, waiting)) = edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let events = s.events(calendar, vec![with_guests(Vec::new())]);
        let change = CalendarChange::Update {
            base_etag: None,
            changes: adding(vec![guest("new@example.com", Role::Required)]),
            zone: LOS_ANGELES.into(),
        };
        let row = change_row(account, (events[0], "standup"), change, "t-waiting");
        let waiting = s.queue(row);
        let held = Held {
            account,
            calendar,
            events,
        };
        (held, waiting)
    })
    .await;
    let removal = EventChanges {
        removed: vec![Untrusted::new("new@example.com".into())],
        ..EventChanges::default()
    };

    let answer = update(
        &d.client,
        &changes_to(held.events[0], WriteScope::One, removal.clone()),
    )
    .await;

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 2, "{answer:?}");
    assert_eq!(listed[0].id, waiting);
    assert_eq!(queued_changes(&listed[1]), Some(removal));
}
