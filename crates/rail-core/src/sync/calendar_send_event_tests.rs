//! The calendar task's sends of new events, changes and deletions, through `MockCalendar` (and
//! once through the Google client against fake Google Calendar): a change to one occurrence is
//! checked field by field against a fresh copy and sends only what that copy does not show yet,
//! a change to a whole series goes as queued, a new event goes under its create key, and a
//! deletion of an event already gone counts as sent.

use std::sync::Arc;

use serde_json::json;
use tokio::sync::watch;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use super::calendar::{CalendarParts, CalendarTask};
use super::calendar_send_tests::{HOUR, PRIMARY, Rig, Watch, passed, reply};
use super::calendar_tests::NOW;
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{
    EventChanges, EventDraft, EventTimes, Guest, MeetingKind, TextChange, TimesChange,
};
use crate::calendar::model::{Attendee, RemoteEvent, Response, Role};
use crate::config::AccountKind;
use crate::ops::{TEAMS_DESCRIPTION, Untrusted};
use crate::provider::ProviderError;
use crate::provider::calendar::{Created, EventTarget};
use crate::provider::gcal::fixtures::{API_PATH, Gcal, owned, timed_event as google_event, with};
use crate::provider::mock::calendar::timed_event;
use crate::provider::mock::calendar_edit::{UpdateCall, series_master};
use crate::store::Store;
use crate::store::calendar_outbox::{CalendarOutboxRow, CalendarOutboxState, NewCalendarWrite};

/// The zone every change here was written in.
pub(super) const ZONE: &str = "America/Los_Angeles";
/// The stored event every change here is made to, an hour from `NOW`, and its series.
pub(super) const BUDGET: &str = "budget";
pub(super) const WEEKLY: &str = "weekly";
const HALF_HOUR: i64 = 1800;
/// The seconds a provider's stored start carries.
const SECONDS: i64 = 30;

/// The create key numbered `n`: 26 characters from `a`-`v` and `0`-`9`, as a key is drawn.
pub(super) fn key(n: u32) -> String {
    format!("k{n:025}")
}

/// A new event half an hour from `starts_at`, with a guest.
pub(super) fn draft(starts_at: i64) -> EventDraft {
    EventDraft {
        title: "Budget sync".into(),
        place: "Room 4".into(),
        times: EventTimes::Timed {
            starts_at,
            ends_at: starts_at + HALF_HOUR,
        },
        description: "Agenda".into(),
        guests: vec![Guest {
            address: "dana@example.com".into(),
            name: None,
            role: Role::Required,
        }],
        meeting: None,
        repeat: None,
    }
}

/// A new Google event `draft` in the primary calendar, queued with `token` under the create
/// key `key`, which is also its chosen id, and due now.
pub(super) fn google_create(token: &str, key: &str, draft: EventDraft) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Create {
            draft,
            zone: ZONE.into(),
            text: "Title: Budget sync\n".into(),
        },
        event_id: None,
        event_remote: Some(key.into()),
        label: "Budget sync".into(),
        client_token: token.into(),
        create_key: Some(key.into()),
        ..reply("", NOW)
    }
}

/// The same new event on Microsoft 365, which names no event until it is sent.
pub(super) fn graph_create(token: &str, key: &str, draft: EventDraft) -> NewCalendarWrite {
    NewCalendarWrite {
        event_remote: None,
        ..google_create(token, key, draft)
    }
}

/// `changes` to `event` (an occurrence of `series` when given) for `scope`, made from the
/// version `base_etag`, queued with `token` and due now.
pub(super) fn update(
    token: &str,
    (event, series): (&str, Option<&str>),
    (scope, base_etag): (ChangeScope, Option<&str>),
    changes: EventChanges,
) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Update {
            base_etag: base_etag.map(Into::into),
            changes,
            zone: ZONE.into(),
        },
        scope,
        series_remote: series.map(Into::into),
        client_token: token.into(),
        ..reply(event, NOW)
    }
}

/// The deletion of `event` (an occurrence of `series` when given) for `scope`, due now.
pub(super) fn delete(
    token: &str,
    (event, series): (&str, Option<&str>),
    scope: ChangeScope,
) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Delete,
        scope,
        series_remote: series.map(Into::into),
        client_token: token.into(),
        ..reply(event, NOW)
    }
}

pub(super) fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.into()),
        after: after.into(),
    }
}

/// The stored event "budget" as the provider holds it at version `etag`: an hour from `NOW`
/// for half an hour, its start with seconds, in Room 4.
pub(super) fn budget(etag: &str) -> RemoteEvent {
    let start = NOW + HOUR + SECONDS;
    RemoteEvent {
        etag: Some(etag.into()),
        summary: "Budget sync".into(),
        location: Some("Room 4".into()),
        body: Some("Agenda".into()),
        my_response: Response::Organizer,
        ..timed_event(BUDGET, start, NOW + HOUR + HALF_HOUR)
    }
}

/// The target a change to `event` for `scope` addresses in the primary calendar.
fn target(event: &str, series: Option<&str>, scope: ChangeScope) -> EventTarget {
    EventTarget {
        calendar_remote: PRIMARY.into(),
        event_remote: event.into(),
        series_remote: series.map(Into::into),
        scope,
    }
}

/// Run the task for an account of `kind` until its first pass, which comes after it sent
/// what was due. The board keeps counting passes across tasks.
pub(super) async fn send_due(rig: &Rig, kind: AccountKind) {
    let next = rig.h.calendar().passes_completed + 1;
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn_as(kind);
    board.until(next, passed(next)).await;
    running.stop().await;
}

/// Whether row `id` went: sent, or already cleared by the read after it.
#[track_caller]
pub(super) fn assert_went(rig: &Rig, id: i64) {
    let row = rig.row(id);
    let state = row.as_ref().map(|row| row.state);
    assert!(
        state.is_none_or(|state| state == CalendarOutboxState::Sent),
        "{row:?}"
    );
}

/// Set row `id`'s attempts by hand, as earlier tries left them.
pub(super) fn set_attempts(rig: &Rig, id: i64, attempts: u32) {
    let store = Store::open(&rig.h.db).unwrap();
    store
        .conn()
        .execute(
            "UPDATE calendar_outbox SET attempts = ?2 WHERE id = ?1",
            rusqlite::params![id, attempts],
        )
        .unwrap();
}

fn failed(rig: &Rig, id: i64) -> CalendarOutboxRow {
    let row = rig.row(id).expect("a failed row stays");
    assert_eq!(row.state, CalendarOutboxState::Failed, "{row:?}");
    row
}

/// The guest answered after the change was made, which moved the version; the start the
/// change keeps is the one the event showed, seconds and all, so it is no conflict.
#[tokio::test(start_paused = true)]
async fn an_end_moved_on_an_event_whose_start_has_seconds_is_sent_after_a_guest_answered() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, budget("e2"));
    let start = NOW + HOUR + SECONDS;
    let times = TimesChange {
        before: EventTimes::Timed {
            starts_at: start,
            ends_at: NOW + HOUR + HALF_HOUR,
        },
        after: EventTimes::Timed {
            starts_at: start,
            ends_at: NOW + 2 * HOUR,
        },
    };
    let changes = EventChanges {
        times: Some(times),
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("e1"));
    let id = rig.seed(update("t1", (BUDGET, None), one, changes.clone()));

    send_due(&rig, AccountKind::Gmail).await;

    let updates = rig.h.mock.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(
        (&updates[0].changes, updates[0].etag.as_str()),
        (&changes, "e2")
    );
    assert_eq!(updates[0].zone, ZONE);
    assert_went(&rig, id);
}

/// An edit made while another waits starts from the values the first will set, and goes
/// after it: by then the fresh copy shows the first, so the second is no conflict.
#[tokio::test(start_paused = true)]
async fn two_changes_to_one_event_send_in_order_and_the_second_passes_against_the_first() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, budget("e1"));
    let one = (ChangeScope::One, Some("e1"));
    let retitled = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        ..EventChanges::default()
    };
    let moved = EventChanges {
        place: Some(text("Room 4", "Room 9")),
        ..EventChanges::default()
    };
    let first = rig.seed(update("t1", (BUDGET, None), one, retitled.clone()));
    let second = rig.seed(update("t2", (BUDGET, None), one, moved.clone()));

    send_due(&rig, AccountKind::Gmail).await;

    let updates = rig.h.mock.updates();
    let sent: Vec<(&EventChanges, &str)> = (updates.iter())
        .map(|call| (&call.changes, call.etag.as_str()))
        .collect();
    assert_eq!(sent, vec![(&retitled, "e1"), (&moved, "e1+")]);
    assert_went(&rig, first);
    assert_went(&rig, second);
}

/// A provider that sends a description back with CRLF line ends and a final newline already
/// shows a description change whose earlier try landed: the retry sends nothing.
#[tokio::test(start_paused = true)]
async fn a_retried_description_whose_fresh_copy_has_crlf_and_a_final_newline_sends_no_update() {
    let rig = Rig::new();
    let landed = RemoteEvent {
        body: Some("Agenda\r\nNotes\r\n".into()),
        ..budget("e2")
    };
    rig.h.mock.seed_event(PRIMARY, landed);
    let changes = EventChanges {
        description: Some(text("Agenda", "Agenda\nNotes")),
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("e1"));
    let id = rig.seed(update("t1", (BUDGET, None), one, changes));
    set_attempts(&rig, id, 1);

    send_due(&rig, AccountKind::Gmail).await;

    assert_eq!(rig.h.mock.reads().len(), 1, "the fresh copy is read");
    assert!(rig.h.mock.updates().is_empty(), "nothing is sent");
    assert_went(&rig, id);
}

/// A description with a tag, an indented line and two blank lines, which Google is sent as HTML.
const INDENTED: &str = "x <y\n  indented\r\n\ttabbed\n\n\nafter two blank lines";
/// How Google holds `INDENTED`: the HTML it was sent.
const HELD: &str =
    "<span>x &lt;y<br>  indented<br>\ttabbed<br><br><br>after two blank lines</span>";

/// Google reads a description sent as HTML back as that HTML shows it: through the Google
/// client, a retry whose fresh copy holds the change as Google holds it sends nothing.
#[tokio::test]
async fn a_retried_google_description_held_as_html_is_already_there_and_sends_nothing() {
    let rig = Rig::new();
    let gcal = Gcal::start().await;
    gcal.mount_calendars(json!([owned(PRIMARY, "Me")])).await;
    gcal.mount_events(PRIMARY, json!([])).await;
    let fields = json!({"etag": "\"e2\"", "description": HELD});
    let served = ResponseTemplate::new(200).set_body_json(with(google_event(BUDGET), fields));
    let at = format!("{API_PATH}/calendars/{PRIMARY}/events/{BUDGET}");
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(served)
        .mount(&gcal.server)
        .await;
    let changes = EventChanges {
        description: Some(text("Agenda", INDENTED)),
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("\"e1\""));
    let id = rig.seed(update("t1", (BUDGET, None), one, changes));
    let parts = CalendarParts {
        calendar: Arc::new(gcal.provider()),
        ..rig.parts(AccountKind::Gmail)
    };

    let next = rig.h.calendar().passes_completed + 1;
    let mut board = Watch::new(&rig.h.board);
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(CalendarTask::new(parts).run(stopped));
    board.until(next, passed(next)).await;
    stop.send(true).unwrap();
    task.await.unwrap();

    assert_went(&rig, id);
    let requests = gcal.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.method != "PATCH"), "no PATCH");
}

#[tokio::test(start_paused = true)]
async fn a_conflict_fails_the_change_with_the_fields_and_the_service() {
    let rig = Rig::new();
    let elsewhere = RemoteEvent {
        summary: "Q4 budget".into(),
        location: Some("Room 1".into()),
        ..budget("e2")
    };
    rig.h.mock.seed_event(PRIMARY, elsewhere);
    let changes = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        place: Some(text("Room 4", "Room 9")),
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("e1"));
    let id = rig.seed(update("t1", (BUDGET, None), one, changes));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.updates(), Vec::<UpdateCall>::new());
    let row = failed(&rig, id);
    let words = "Title and location changed in Microsoft 365 after you edited the event; \
        edit it again";
    assert_eq!((row.attempts, row.last_error.as_deref()), (1, Some(words)));
}

/// A whole series has no version to start from: its change goes as queued to the series,
/// with no check, on the version the series' fresh copy has.
#[tokio::test(start_paused = true)]
async fn a_change_to_a_whole_series_goes_as_queued_to_the_series_with_no_check() {
    let rig = Rig::new();
    let start = NOW + HOUR;
    rig.h
        .mock
        .seed_master(PRIMARY, series_master(WEEKLY, start, start + HALF_HOUR));
    let occurrence = RemoteEvent {
        series_remote: Some(WEEKLY.into()),
        ..timed_event("weekly_1", start, start + HALF_HOUR)
    };
    rig.h.mock.seed_event(PRIMARY, occurrence);
    let changes = EventChanges {
        title: Some(text("Not what the series shows", "Budget review")),
        ..EventChanges::default()
    };
    let series = (ChangeScope::Series, None);
    let id = rig.seed(update(
        "t1",
        ("weekly_1", Some(WEEKLY)),
        series,
        changes.clone(),
    ));

    send_due(&rig, AccountKind::Gmail).await;

    let whole = target("weekly_1", Some(WEEKLY), ChangeScope::Series);
    assert_eq!(rig.h.mock.reads(), vec![whole.clone()]);
    let updates = rig.h.mock.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(
        (&updates[0].target, &updates[0].changes),
        (&whole, &changes)
    );
    assert_eq!(updates[0].etag, "m1", "the series' own version");
    assert_went(&rig, id);
}

#[tokio::test(start_paused = true)]
async fn a_google_create_goes_under_its_key_and_its_row_keeps_the_id() {
    let rig = Rig::new();
    let new = google_create("t1", &key(1), draft(NOW + HOUR));
    let id = rig.seed(new.clone());
    rig.h.mock.queue_create(Created::Made(Some(key(1))));

    send_due(&rig, AccountKind::Gmail).await;

    let creates = rig.h.mock.creates();
    assert_eq!(creates.len(), 1);
    assert_eq!(
        (
            creates[0].calendar_remote.as_str(),
            creates[0].key.as_str(),
            creates[0].zone.as_str()
        ),
        (PRIMARY, key(1).as_str(), ZONE)
    );
    let CalendarChange::Create { draft, .. } = new.change else {
        panic!("a create");
    };
    assert_eq!(creates[0].draft, draft);
    let row = rig.row(id);
    assert!(row.is_some(), "a sent create stays until a read shows it");
    let row = row.unwrap();
    assert_eq!(
        (row.state, row.event_remote),
        (CalendarOutboxState::Sent, Some(key(1)))
    );
}

#[tokio::test(start_paused = true)]
async fn a_microsoft_365_create_goes_under_its_key_and_its_row_takes_the_id_it_was_given() {
    let rig = Rig::new();
    let id = rig.seed(graph_create("t1", &key(1), draft(NOW + HOUR)));
    rig.h
        .mock
        .queue_create(Created::Made(Some("AAMkNew".into())));

    send_due(&rig, AccountKind::M365).await;

    let keys: Vec<String> = (rig.h.mock.creates().into_iter())
        .map(|call| call.key)
        .collect();
    assert_eq!(keys, vec![key(1)]);
    let row = rig.row(id);
    assert!(row.is_some(), "a sent create stays until a read shows it");
    let row = row.unwrap();
    let event = row.event_remote.as_deref();
    assert_eq!(
        (row.state, event),
        (CalendarOutboxState::Sent, Some("AAMkNew"))
    );
}

/// The row a first try refused with `NotFound` leaves, for an account of `kind`.
async fn create_not_found(kind: AccountKind) -> CalendarOutboxRow {
    let rig = Rig::new();
    let new = match kind {
        AccountKind::Gmail => google_create("t1", &key(1), draft(NOW + HOUR)),
        AccountKind::M365 => graph_create("t1", &key(1), draft(NOW + HOUR)),
    };
    let id = rig.seed(new);
    rig.h.mock.fail_create(ProviderError::NotFound);
    send_due(&rig, kind).await;
    failed(&rig, id)
}

/// A create's 404 is about its calendar: the provider made nothing, so the new event is not
/// in doubt. An update's still says the event is gone.
#[tokio::test(start_paused = true)]
async fn a_404_on_a_create_says_the_calendar_could_not_be_found() {
    let google = create_not_found(AccountKind::Gmail).await;
    let graph = create_not_found(AccountKind::M365).await;
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, budget("e1"));
    let changes = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("e1"));
    let update = rig.seed(update("t1", (BUDGET, None), one, changes));
    rig.h.mock.fail_event(ProviderError::NotFound);

    send_due(&rig, AccountKind::Gmail).await;

    let said = |row: &CalendarOutboxRow| (row.last_error.clone().unwrap_or_default(), row.in_doubt);
    let google_words = "Google Calendar could not find the calendar for this event.";
    let graph_words = "Microsoft 365 could not find the calendar for this event.";
    assert_eq!(said(&google), (google_words.to_string(), false));
    assert_eq!(said(&graph), (graph_words.to_string(), false));
    let gone = failed(&rig, update).last_error;
    assert_eq!(
        gone.as_deref(),
        Some("Google Calendar no longer has this event")
    );
}

#[tokio::test(start_paused = true)]
async fn a_deletion_goes_to_its_event() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, budget("e1"));
    let id = rig.seed(delete("t1", (BUDGET, None), ChangeScope::One));

    send_due(&rig, AccountKind::Gmail).await;

    let one = target(BUDGET, None, ChangeScope::One);
    assert_eq!(rig.h.mock.deletes(), vec![one]);
    assert_went(&rig, id);
}

/// An event already gone is what the deletion asked for.
#[tokio::test(start_paused = true)]
async fn a_deletion_of_an_event_already_gone_is_sent() {
    let rig = Rig::new();
    let id = rig.seed(delete("t1", (BUDGET, None), ChangeScope::One));
    rig.h.mock.fail_delete(ProviderError::NotFound);

    send_due(&rig, AccountKind::Gmail).await;

    assert_eq!(rig.h.mock.deletes().len(), 1);
    assert_went(&rig, id);
}

#[tokio::test(start_paused = true)]
async fn a_deletion_of_a_whole_series_goes_to_the_series() {
    let rig = Rig::new();
    let start = NOW + HOUR;
    let occurrence = RemoteEvent {
        series_remote: Some(WEEKLY.into()),
        ..timed_event("weekly_1", start, start + HALF_HOUR)
    };
    rig.h.mock.seed_event(PRIMARY, occurrence);
    let id = rig.seed(delete(
        "t1",
        ("weekly_1", Some(WEEKLY)),
        ChangeScope::Series,
    ));

    send_due(&rig, AccountKind::Gmail).await;

    let whole = target("weekly_1", Some(WEEKLY), ChangeScope::Series);
    assert_eq!(rig.h.mock.deletes(), vec![whole]);
    assert_went(&rig, id);
}

fn guest(address: &str) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role: Role::Required,
        response: Response::NeedsAction,
    }
}

/// The change was made from a reply that left three guests out. The update adds the one
/// guest the user added and removes none: the three stay on the event.
#[tokio::test(start_paused = true)]
async fn an_update_adding_a_guest_to_an_event_with_guests_left_out_adds_only_that_guest() {
    let rig = Rig::new();
    let hidden = ["h1@example.com", "h2@example.com", "h3@example.com"];
    let attendees = (["sam@example.com"].into_iter().chain(hidden))
        .map(guest)
        .collect();
    rig.h.mock.seed_event(
        PRIMARY,
        RemoteEvent {
            attendees,
            ..budget("e1")
        },
    );
    let lee = Guest {
        address: "lee@example.com".into(),
        name: Some("Lee".into()),
        role: Role::Optional,
    };
    let changes = EventChanges {
        added: vec![lee.clone()],
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("e1"));
    rig.seed(update("t1", (BUDGET, None), one, changes));

    send_due(&rig, AccountKind::Gmail).await;

    let updates = rig.h.mock.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].changes.added, vec![lee]);
    assert_eq!(updates[0].changes.removed, Vec::<Untrusted<String>>::new());
    let kept: Vec<String> = rig
        .h
        .mock
        .with(|book| {
            let listed = book.events.get(PRIMARY).into_iter().flatten();
            let event = listed.into_iter().find(|event| event.remote_id == BUDGET);
            event.map(|event| event.attendees.iter().map(|a| a.address.clone()).collect())
        })
        .unwrap_or_default();
    let mut expected = vec!["sam@example.com".to_string()];
    expected.extend(hidden.map(String::from));
    expected.push("lee@example.com".into());
    assert_eq!(kept, expected);
}

/// The link Microsoft 365 gives a Teams meeting, with a path.
const TEAMS_LINK: &str = "https://teams.example/join/abc";

/// A Teams meeting asked for, with `description` beside it.
fn with_teams(description: Option<TextChange>) -> EventChanges {
    EventChanges {
        description,
        meeting: Some(MeetingKind::Teams),
        ..EventChanges::default()
    }
}

/// The changes each update call carried.
fn sent(rig: &Rig) -> Vec<EventChanges> {
    let updates = rig.h.mock.updates().into_iter();
    updates.map(|call| call.changes).collect()
}

/// A retry of a change that adds Teams and rewrites the description, made from `e1`, against
/// the event as `landed` shows it at `e2`.
async fn teams_retry(landed: RemoteEvent) -> (Rig, i64) {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, landed);
    let changes = with_teams(Some(text("Agenda", "New agenda")));
    let one = (ChangeScope::One, Some("e1"));
    let id = rig.seed(update("t1", (BUDGET, None), one, changes));
    set_attempts(&rig, id, 1);
    send_due(&rig, AccountKind::M365).await;
    (rig, id)
}

/// The description landed and the meeting did not: the retry sends only the meeting.
#[tokio::test(start_paused = true)]
async fn a_retried_teams_change_whose_description_landed_sends_only_the_meeting() {
    let landed = RemoteEvent {
        body: Some("New agenda".into()),
        ..budget("e2")
    };

    let (rig, id) = teams_retry(landed).await;

    assert_eq!(sent(&rig), vec![with_teams(None)]);
    assert_went(&rig, id);
}

/// Both landed, and Microsoft 365 wrote the meeting's join text after the description: the
/// retry is no conflict, and sends no description.
#[tokio::test(start_paused = true)]
async fn a_retried_teams_change_whose_description_gained_the_join_text_is_no_conflict() {
    let landed = RemoteEvent {
        body: Some(format!("New agenda\n\nJoin the meeting: {TEAMS_LINK}")),
        join_url: Some(TEAMS_LINK.into()),
        ..budget("e2")
    };

    let (rig, id) = teams_retry(landed).await;

    assert_eq!(sent(&rig), vec![with_teams(None)]);
    assert_went(&rig, id);
}

#[tokio::test(start_paused = true)]
async fn an_update_refused_for_a_description_beside_a_teams_link_fails_with_those_words() {
    let rig = Rig::new();
    rig.h.mock.seed_event(PRIMARY, budget("e1"));
    let refused = ProviderError::permanent(TEAMS_DESCRIPTION);
    rig.h.mock.fail_update(refused);
    let changes = EventChanges {
        description: Some(text("Agenda", "New agenda")),
        ..EventChanges::default()
    };
    let one = (ChangeScope::One, Some("e1"));
    let id = rig.seed(update("t1", (BUDGET, None), one, changes));

    send_due(&rig, AccountKind::M365).await;

    let row = failed(&rig, id);
    assert_eq!(row.last_error.as_deref(), Some(TEAMS_DESCRIPTION));
}
