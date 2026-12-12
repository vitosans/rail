//! A change's values and the order of its checks: what the rules a new event's values follow
//! refuse, which refusal comes first, where what a read cut begins, and the calendars a change
//! may not touch. A refusal queues nothing.

use super::super::calendar_edit_refusal_tests::events_not_deleted;
use super::super::calendar_edit_tests::{Held, edits, organized, rows, token, work_with};
use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::super::calendar_respond_tests::{HALF_HOUR, nine};
use super::super::reply_budget::REPLY_BUDGET_BYTES;
use super::{
    NOTHING, UNKNOWN_ZONE, adding, attendee, change_row, changes_to, described, guest, invalid,
    refusal, retitled, text, times_to, update, with_guests,
};
use crate::calendar::change::CalendarChange;
use crate::calendar::event::{EventChanges, EventTimes, RoleChange};
use crate::calendar::event_rules::{
    LONG_DESCRIPTION, LONG_PLACE, LONG_TITLE, MAX_DESCRIPTION_BYTES, MAX_FIELD_CHARS, ROOM_GUEST,
};
use crate::calendar::model::{RemoteEvent, Role};
use crate::error::ErrorClass;
use crate::ops::{CalendarUpdateRequest, MAX_LINE_CHARS, MeetingKind, Untrusted, WriteScope};
use crate::provider::mock::calendar::own_calendar;
use crate::store::outbox::Failure;

/// Changes to the stand-up, or to the event `linked` with a meeting link, that are refused,
/// each with its words.
fn refused_changes(standup: i64, linked: i64) -> [(i64, EventChanges, &'static str); 7] {
    let meeting = EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    };
    let backwards = times_to(EventTimes::Timed {
        starts_at: nine(),
        ends_at: nine() - HALF_HOUR,
    });
    [
        (standup, EventChanges::default(), NOTHING),
        (
            standup,
            adding(vec![guest("Me@Example.com", Role::Required)]),
            NOTHING,
        ),
        (
            linked,
            meeting,
            "This event already has a meeting link, and a link cannot be removed.",
        ),
        (
            standup,
            retitled("Event standup", "  "),
            "An event needs a title.",
        ),
        (standup, backwards, "End must come after Start."),
        (
            standup,
            adding(vec![guest("dana", Role::Required)]),
            "Rail cannot add a guest in Guests: an address has no @",
        ),
        (
            standup,
            adding(vec![guest("room@example.com", Role::Resource)]),
            ROOM_GUEST,
        ),
    ]
}

/// Changes the rules for a new event's values refuse: a guest made a room, whatever role it
/// had (Required on the stand-up, Optional on `linked`), and a title, place or description
/// past its cap.
fn refused_values(standup: i64, linked: i64) -> [(i64, EventChanges, &'static str); 5] {
    let to_room = || EventChanges {
        role_changed: vec![RoleChange {
            address: Untrusted::new("dana@example.com".into()),
            role: Role::Resource,
        }],
        ..EventChanges::default()
    };
    let long = "x".repeat(MAX_FIELD_CHARS + 1);
    let place = EventChanges {
        place: Some(text("", &long)),
        ..EventChanges::default()
    };
    let description = described(&"d".repeat(MAX_DESCRIPTION_BYTES + 1));
    [
        (standup, to_room(), ROOM_GUEST),
        (linked, to_room(), ROOM_GUEST),
        (standup, retitled("Event standup", &long), LONG_TITLE),
        (standup, place, LONG_PLACE),
        (standup, description, LONG_DESCRIPTION),
    ]
}

#[tokio::test]
async fn a_change_with_nothing_left_a_link_kept_or_bad_values_is_refused() {
    let dana = |role| vec![attendee("dana@example.com", role)];
    let linked = RemoteEvent {
        join_url: Some("https://meet.example.com/abc".into()),
        attendees: dana(Role::Optional),
        ..organized("linked")
    };
    let (d, held) = work_with(vec![with_guests(dana(Role::Required)), linked]).await;
    let (standup, linked) = (held.events[0], held.events[1]);
    let cases = refused_changes(standup, linked).into_iter();

    for (event, changes, words) in cases.chain(refused_values(standup, linked)) {
        let request = changes_to(event, WriteScope::One, changes);
        let error = update(&d.client, &request).await;
        let error = error.expect_err("the request is refused");
        assert_eq!(error.class, ErrorClass::Permanent, "{request:?}");
        assert_eq!((error.code, error.message), invalid(words), "{request:?}");
    }
    assert_eq!(rows(&d, held.account), []);
}

/// A value's rule comes before the size of the kept change: the provider's `before`, which the
/// request carries unchecked, makes this change too large to keep.
#[tokio::test]
async fn a_blank_title_is_refused_before_the_size_of_the_kept_change() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let changes = EventChanges {
        description: Some(text(&"b".repeat(REPLY_BUDGET_BYTES), "Agenda")),
        ..retitled("Event standup", "  ")
    };

    let request = changes_to(held.events[0], WriteScope::One, changes);
    let refused = refusal(update(&d.client, &request).await);

    assert_eq!(refused, invalid("An event needs a title."));
    assert_eq!(rows(&d, held.account), []);
}

/// The zone is the first of a change's values to be checked.
#[tokio::test]
async fn an_unknown_zone_is_refused_before_a_blank_title() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let request = CalendarUpdateRequest {
        zone: "Etc/Unknown".into(),
        ..changes_to(
            held.events[0],
            WriteScope::One,
            retitled("Event standup", ""),
        )
    };

    let refused = refusal(update(&d.client, &request).await);

    assert_eq!(refused, invalid(UNKNOWN_ZONE));
    assert_eq!(rows(&d, held.account), []);
}

/// The failed change a save takes the place of is judged before its changes: one that changes
/// nothing, naming another event's row, gets the row's words.
#[tokio::test]
async fn a_change_naming_another_events_row_gets_the_rows_words_before_nothing_to_change() {
    let (d, (held, failed)) = edits(&[account("work", WORK, true)], |s| {
        let account = s.account("work");
        let calendar = s.calendars(account, vec![own_calendar("primary")])[0];
        let events = s.events(calendar, vec![organized("standup"), organized("lunch")]);
        let change = CalendarChange::Update {
            base_etag: None,
            changes: retitled("a", "b"),
            zone: LOS_ANGELES.into(),
        };
        let failed = s.queue(change_row(
            account,
            (events[1], "lunch"),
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
    .await;
    let request = CalendarUpdateRequest {
        replaces: Some(token(failed, "t-failed")),
        ..changes_to(held.events[0], WriteScope::One, EventChanges::default())
    };

    let refused = refusal(update(&d.client, &request).await);

    let here = format!("Change r{failed} cannot be edited here.");
    assert_eq!(refused, invalid(&here));
    let ids: Vec<i64> = rows(&d, held.account).iter().map(|row| row.id).collect();
    assert_eq!(ids, [failed]);
}

/// A stored title or place of exactly as many characters as a read keeps was not cut; nor was
/// a description longer than a line, since a description is cut only past the reply's budget.
#[tokio::test]
async fn a_title_or_place_of_exactly_the_kept_length_may_be_changed() {
    let edge = RemoteEvent {
        summary: "t".repeat(MAX_LINE_CHARS),
        location: Some("p".repeat(MAX_LINE_CHARS)),
        body: Some("b".repeat(MAX_LINE_CHARS + 1)),
        ..organized("edge")
    };
    let (d, held) = work_with(vec![edge]).await;
    let place = EventChanges {
        place: Some(text(&"p".repeat(MAX_LINE_CHARS), "Room 4")),
        ..EventChanges::default()
    };
    let title = retitled(&"t".repeat(MAX_LINE_CHARS), "Short");
    let description = described("New agenda");

    for (n, changes) in [title, place, description].into_iter().enumerate() {
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(held.events[0], WriteScope::One, changes)
        };
        let answer = update(&d.client, &request).await;
        assert_eq!(rows(&d, held.account).len(), n + 1, "{answer:?}");
    }
}

/// A read-only calendar and another person's Google calendar refuse a change as they refuse a
/// deletion.
#[tokio::test]
async fn a_change_on_a_read_only_or_shared_calendar_is_refused_with_its_words() {
    let (d, (work, events)) = events_not_deleted().await;
    let read_only = "Team Plans Q1 (work) is read-only, so Rail cannot add or change its events.";
    let shared =
        "This event is on a calendar shared with you, so Rail does not change it for its owner.";
    let before = rows(&d, work);

    for (n, (event, words)) in [(events[0], read_only), (events[1], shared)]
        .into_iter()
        .enumerate()
    {
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(event, WriteScope::One, retitled("Event", "Lunch"))
        };
        let refused = refusal(update(&d.client, &request).await);
        assert_eq!(refused, invalid(words), "#{event}");
    }
    assert_eq!(rows(&d, work), before);
}
