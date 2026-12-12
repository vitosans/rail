//! A change to a whole series sent again after its update landed: a fresh copy that already
//! shows every change sends nothing, so guests are not told twice, whatever version the row
//! names; a meeting asked for counts as there when the copy has one. One still missing a change
//! goes as queued, whole.

use super::calendar_send_event_tests::{WEEKLY, assert_went, send_due, text, update};
use super::calendar_send_tests::{HOUR, PRIMARY, Rig};
use super::calendar_tests::NOW;
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{EventChanges, Guest, MeetingKind};
use crate::calendar::model::{Attendee, RemoteEvent, Response, Role};
use crate::config::AccountKind;
use crate::provider::mock::calendar::timed_event;
use crate::provider::mock::calendar_edit::series_master;

const LEE: &str = "lee@example.com";
const START: i64 = NOW + HOUR;
const END: i64 = NOW + 2 * HOUR;

/// The series retitled from "Weekly sync" to "Budget review", with Lee added as optional.
fn retitled_with_lee() -> EventChanges {
    let lee = Guest {
        address: LEE.into(),
        name: Some("Lee".into()),
        role: Role::Optional,
    };
    EventChanges {
        title: Some(text("Weekly sync", "Budget review")),
        added: vec![lee],
        ..EventChanges::default()
    }
}

/// The series retitled to "Budget review", with a Meet meeting asked for.
fn retitled_with_meet() -> EventChanges {
    EventChanges {
        title: Some(text("Weekly sync", "Budget review")),
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    }
}

/// The series' own event at version `m1`, titled `title`, with Lee on it as optional and the
/// meeting `join_url`.
fn master(title: &str, join_url: Option<&str>) -> RemoteEvent {
    let lee = Attendee {
        address: LEE.into(),
        name: Some("Lee".into()),
        role: Role::Optional,
        response: Response::NeedsAction,
    };
    RemoteEvent {
        summary: title.into(),
        attendees: vec![lee],
        join_url: join_url.map(Into::into),
        ..series_master(WEEKLY, START, END)
    }
}

/// The provider holding `held` and an occurrence of it; `changes` to the series, from the
/// version `base`, queued and sent. The rig and the change's row.
async fn sent_over(held: RemoteEvent, base: Option<&str>, changes: EventChanges) -> (Rig, i64) {
    let rig = Rig::new();
    rig.h.mock.seed_master(PRIMARY, held);
    let occurrence = RemoteEvent {
        series_remote: Some(WEEKLY.into()),
        ..timed_event("weekly_1", START, END)
    };
    rig.h.mock.seed_event(PRIMARY, occurrence);
    let (event, series) = (("weekly_1", Some(WEEKLY)), (ChangeScope::Series, base));
    let id = rig.seed(update("t1", event, series, changes));
    send_due(&rig, AccountKind::Gmail).await;
    (rig, id)
}

/// The changes the provider was sent, in order.
fn sent(rig: &Rig) -> Vec<EventChanges> {
    let updates = rig.h.mock.updates();
    updates.into_iter().map(|call| call.changes).collect()
}

#[tokio::test(start_paused = true)]
async fn a_series_change_the_fresh_copy_already_shows_is_sent_with_no_update() {
    let landed = master("Budget review", None);

    let (rig, id) = sent_over(landed, None, retitled_with_lee()).await;

    assert_eq!(sent(&rig), Vec::new(), "guests are not told twice");
    assert_went(&rig, id);
}

/// A series row names no version to start from; one that did, the copy's own, still sends
/// nothing once the copy shows the change.
#[tokio::test(start_paused = true)]
async fn a_series_change_from_the_copys_own_version_that_landed_sends_nothing() {
    let landed = master("Budget review", None);

    let (rig, id) = sent_over(landed, Some("m1"), retitled_with_lee()).await;

    assert_eq!(sent(&rig), Vec::new());
    assert_went(&rig, id);
}

#[tokio::test(start_paused = true)]
async fn a_series_change_asking_for_a_meeting_the_copy_has_sends_nothing() {
    let landed = master("Budget review", Some("https://meet.example/abc"));

    let (rig, id) = sent_over(landed, None, retitled_with_meet()).await;

    assert_eq!(sent(&rig), Vec::new());
    assert_went(&rig, id);
}

/// The copy has a meeting, but its title is still the one the user saw: the meeting counts as
/// there, the title does not, so the whole change goes again.
#[tokio::test(start_paused = true)]
async fn a_series_change_asking_for_a_meeting_the_copy_has_still_sends_the_title_it_lacks() {
    let held = master("Weekly sync", Some("https://meet.example/abc"));

    let (rig, id) = sent_over(held, None, retitled_with_meet()).await;

    assert_eq!(sent(&rig), vec![retitled_with_meet()]);
    assert_went(&rig, id);
}

/// The title landed but the copy has no meeting: the whole change goes again.
#[tokio::test(start_paused = true)]
async fn a_series_change_asking_for_a_meeting_the_copy_lacks_goes_as_queued() {
    let (rig, id) = sent_over(master("Budget review", None), None, retitled_with_meet()).await;

    assert_eq!(sent(&rig), vec![retitled_with_meet()]);
    assert_went(&rig, id);
}

/// The title is still the one the user saw: the whole change goes, Lee included, although the
/// copy already has him.
#[tokio::test(start_paused = true)]
async fn a_series_change_still_missing_a_field_goes_as_queued() {
    let (rig, id) = sent_over(master("Weekly sync", None), None, retitled_with_lee()).await;

    assert_eq!(sent(&rig), vec![retitled_with_lee()]);
    assert_went(&rig, id);
}
