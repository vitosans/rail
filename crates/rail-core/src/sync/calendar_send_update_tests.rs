//! Two changes to one title queued one after the other. The second is made from what the first
//! draws, which names no version, so it is judged field by field: it is sent on the first's
//! result when that landed, and fails as a conflict on the title when the first failed or
//! someone else changed the title since.

use super::calendar_send_event_tests::{BUDGET, assert_went, budget, send_due, text, update};
use super::calendar_send_tests::{PRIMARY, Rig};
use crate::calendar::change::ChangeScope;
use crate::calendar::event::EventChanges;
use crate::calendar::model::RemoteEvent;
use crate::config::AccountKind;
use crate::provider::ProviderError;
use crate::store::calendar_outbox::CalendarOutboxState;

/// The words the conflict on the title fails a change with.
const TITLE_CONFLICT: &str =
    "Title changed in Google Calendar after you edited the event; edit it again";

fn retitled(before: &str, after: &str) -> EventChanges {
    EventChanges {
        title: Some(text(before, after)),
        ..EventChanges::default()
    }
}

/// The first change: "Budget sync" to "Budget review", from version `e1`.
fn first() -> EventChanges {
    retitled("Budget sync", "Budget review")
}

/// The second: "Budget review" to "Q4 review", with no version, as the detail drawn over the
/// first names none.
fn second() -> EventChanges {
    retitled("Budget review", "Q4 review")
}

/// The provider holding `held`; both changes queued in order and sent. Their rows.
async fn both_sent(rig: &Rig, held: RemoteEvent) -> [i64; 2] {
    rig.h.mock.seed_event(PRIMARY, held);
    let one = |base| (ChangeScope::One, base);
    let rows = [
        rig.seed(update("t1", (BUDGET, None), one(Some("e1")), first())),
        rig.seed(update("t2", (BUDGET, None), one(None), second())),
    ];
    send_due(rig, AccountKind::Gmail).await;
    rows
}

/// Row `id`, asserted to have failed on the title.
#[track_caller]
fn assert_title_conflict(rig: &Rig, id: i64) {
    let row = rig.row(id);
    assert!(row.is_some(), "a failed row stays");
    let row = row.unwrap();
    let failed = (row.state, row.last_error.as_deref());
    let conflict = (CalendarOutboxState::Failed, Some(TITLE_CONFLICT));
    assert_eq!(failed, conflict);
}

#[tokio::test(start_paused = true)]
async fn a_second_change_with_no_version_is_sent_on_the_first_ones_result() {
    let rig = Rig::new();

    let [one, two] = both_sent(&rig, budget("e1")).await;

    let updates = rig.h.mock.updates();
    let sent: Vec<(&EventChanges, &str)> = (updates.iter())
        .map(|call| (&call.changes, call.etag.as_str()))
        .collect();
    assert_eq!(sent, vec![(&first(), "e1"), (&second(), "e1+")]);
    assert_went(&rig, one);
    assert_went(&rig, two);
}

/// The first failed and the provider still shows the title before it: the second's "before"
/// is not there, so it fails on the title and sends nothing.
#[tokio::test(start_paused = true)]
async fn a_second_change_with_no_version_fails_on_the_title_when_the_first_failed() {
    let rig = Rig::new();
    let refused = ProviderError::permanent("Google Calendar refused the request (HTTP 400)");
    rig.h.mock.fail_update(refused);

    let [_, two] = both_sent(&rig, budget("e1")).await;

    let calls = rig.h.mock.updates().len();
    assert_eq!(calls, 1, "only the first's failed call");
    assert_title_conflict(&rig, two);
}

/// A change made from the version the provider still holds goes as queued, with no field
/// check, even when that version shows another title than the one the change started from.
#[tokio::test(start_paused = true)]
async fn a_change_from_the_version_the_provider_holds_goes_as_queued_without_a_field_check() {
    let rig = Rig::new();
    let held = RemoteEvent {
        summary: "Board prep".into(),
        ..budget("e1")
    };
    rig.h.mock.seed_event(PRIMARY, held);
    let from_e1 = (ChangeScope::One, Some("e1"));
    let id = rig.seed(update("t1", (BUDGET, None), from_e1, first()));

    send_due(&rig, AccountKind::Gmail).await;

    let updates = rig.h.mock.updates();
    let sent: Vec<&EventChanges> = updates.iter().map(|call| &call.changes).collect();
    assert_eq!(sent, vec![&first()]);
    assert_went(&rig, id);
}

/// Someone else retitled the event: the second fails on the title and writes nothing over a
/// title the user never saw.
#[tokio::test(start_paused = true)]
async fn a_second_change_with_no_version_fails_on_a_title_changed_elsewhere() {
    let rig = Rig::new();
    let elsewhere = RemoteEvent {
        summary: "Board prep".into(),
        ..budget("e2")
    };

    let [_, two] = both_sent(&rig, elsewhere).await;

    let calls = rig.h.mock.updates().len();
    assert_eq!(calls, 0, "nothing is written");
    assert_title_conflict(&rig, two);
}
