//! `calendar.update` through a real daemon, over a store the test seeds before the daemon
//! starts: the row on both scopes, the series and switch rules, what a read cut, the values,
//! and the zone. The guest changes and the guest cap are in `guest_tests`, a failed change
//! saved again in `replace_tests`, a change judged against the waiting changes drawn over the
//! event in `shown_tests`, the values and the order of the checks in `values_tests`, a token
//! sent again and the grace in `replay_tests`. A refusal queues nothing.

mod guest_tests;
mod replace_tests;
mod replay_tests;
mod shown_tests;
mod values_tests;

use jiff::civil::date;
use serde_json::json;

use super::calendar_edit_tests::{
    CORP_ACCOUNT, new_event, one_calendar, organized, rows, token, weekly, work_with, written,
};
use super::calendar_read_tests::LOS_ANGELES;
use super::calendar_respond_tests::{DAY, HALF_HOUR, nine};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{EventChanges, EventTimes, Guest, TextChange, TimesChange};
use crate::calendar::model::{Attendee, RemoteEvent, Response, Role};
use crate::daemon::DaemonClient;
use crate::ops::op::CalendarUpdate;
use crate::ops::{
    BODY_REPLY_BYTES, CalendarUpdateRequest, CalendarWriteResponse, ErrorCode, OpError,
    PROVISIONAL, Untrusted, WriteScope,
};
use crate::provider::mock::calendar::all_day_event;
use crate::store::calendar_outbox::{CalendarOutboxKind, CalendarOutboxRow, NewCalendarWrite};

const NOTHING: &str = "Nothing to change.";
const TOO_MANY: &str = "Rail keeps an event to 200 guests, so it cannot add more.";
const NAMED_TWICE: &str = "A guest is named more than once in these changes; name each once.";
const SWITCH: &str = "One occurrence of a series cannot switch between a time and all day.";
const UNKNOWN_ZONE: &str =
    "the time zone is not an IANA name Rail knows, such as America/Los_Angeles";

fn changes_to(event: i64, scope: WriteScope, changes: EventChanges) -> CalendarUpdateRequest {
    CalendarUpdateRequest {
        event,
        scope,
        base_etag: Some("e1".into()),
        changes,
        zone: LOS_ANGELES.into(),
        replaces: None,
        grace: false,
        client_token: "tok-1".into(),
    }
}

async fn update(
    client: &DaemonClient,
    request: &CalendarUpdateRequest,
) -> Result<CalendarWriteResponse, OpError> {
    client.call::<CalendarUpdate>(request).await
}

/// A refusal's code and words; a request that was answered fails the test with its answer.
fn refusal(result: Result<CalendarWriteResponse, OpError>) -> (ErrorCode, String) {
    let error = result.expect_err("the request is refused");
    (error.code, error.message)
}

fn invalid(words: &str) -> (ErrorCode, String) {
    (ErrorCode::InvalidInput, words.to_string())
}

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.into()),
        after: after.into(),
    }
}

fn retitled(before: &str, after: &str) -> EventChanges {
    EventChanges {
        title: Some(text(before, after)),
        ..EventChanges::default()
    }
}

fn guest(address: &str, role: Role) -> Guest {
    Guest {
        address: address.into(),
        name: None,
        role,
    }
}

fn attendee(address: &str, role: Role) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role,
        response: Response::NeedsAction,
    }
}

fn adding(guests: Vec<Guest>) -> EventChanges {
    EventChanges {
        added: guests,
        ..EventChanges::default()
    }
}

/// The stand-up the account organizes, with `attendees`.
fn with_guests(attendees: Vec<Attendee>) -> RemoteEvent {
    RemoteEvent {
        attendees,
        ..organized("standup")
    }
}

/// `count` guests, `g000@example.com` on.
fn guests(count: usize) -> Vec<Attendee> {
    (0..count)
        .map(|n| attendee(&format!("g{n:03}@example.com"), Role::Required))
        .collect()
}

/// The change a row queued.
fn queued_changes(row: &CalendarOutboxRow) -> Option<EventChanges> {
    match &row.change {
        Some(CalendarChange::Update { changes, .. }) => Some(changes.clone()),
        _ => None,
    }
}

/// A change's row as the tests compare it: the kind, scope, event and series; the UID, label
/// and start; the change.
type UpdateFields = (
    (CalendarOutboxKind, ChangeScope, Option<i64>, Option<String>),
    (Option<String>, String, Option<i64>),
    Option<CalendarChange>,
);

fn update_fields(row: &CalendarOutboxRow) -> UpdateFields {
    (
        (row.kind, row.scope, row.event_id, row.series_remote.clone()),
        (row.ical_uid.clone(), row.label.clone(), row.starts_at),
        row.change.clone(),
    )
}

/// A change moving the stand-up's 09:00 half hour to `after`.
fn times_to(after: EventTimes) -> EventChanges {
    EventChanges {
        times: Some(TimesChange {
            before: EventTimes::Timed {
                starts_at: nine(),
                ends_at: nine() + HALF_HOUR,
            },
            after,
        }),
        ..EventChanges::default()
    }
}

/// The fields of the row `changes` to `event` queues: its scope, series and base etag as
/// queued, and the UID, label and start the row takes.
fn queued_update(
    (event, changes): (i64, EventChanges),
    (scope, series, etag): (ChangeScope, Option<&str>, Option<&str>),
    (uid, label, starts): (Option<&str>, &str, i64),
) -> UpdateFields {
    let label = label.to_string();
    let change = CalendarChange::Update {
        base_etag: etag.map(str::to_string),
        changes,
        zone: LOS_ANGELES.into(),
    };
    let named = (Some(event), series.map(str::to_string));
    (
        (CalendarOutboxKind::Update, scope, named.0, named.1),
        (uid.map(str::to_string), label, Some(starts)),
        Some(change),
    )
}

#[tokio::test]
async fn a_change_queues_a_row_naming_the_event_and_its_series_on_both_scopes() {
    let (d, held) = work_with(vec![organized("lone"), weekly("w1", 1), weekly("w2", 2)]).await;
    let moved = EventChanges {
        title: retitled("Event lone", "Budget sync").title,
        ..times_to(EventTimes::Timed {
            starts_at: nine() + HALF_HOUR,
            ends_at: nine() + 2 * HALF_HOUR,
        })
    };
    let (one, series) = (WriteScope::One, WriteScope::Series);
    let (w1, w2) = (retitled("Event w1", "Retro"), retitled("Event w2", "Retro"));
    let (in_weekly, etag) = (Some("weekly"), Some("e1"));
    let cases = [
        (one, moved, (ChangeScope::One, None, etag)),
        (one, w1, (ChangeScope::One, in_weekly, etag)),
        (series, w2, (ChangeScope::Series, in_weekly, None)),
    ];
    let starts = [nine() + HALF_HOUR, nine() + DAY, nine() + 2 * DAY];
    let uids = [None, Some("uid-w1"), Some("uid-w2")];
    let labels = ["Budget sync", "Retro", "Retro"];

    for (n, (scope, changes, queued)) in cases.into_iter().enumerate() {
        let event = held.events[n];
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(event, scope, changes.clone())
        };
        let answer = update(&d.client, &request).await;
        let listed = rows(&d, held.account);
        assert_eq!(listed.len(), n + 1, "{answer:?}");
        assert_eq!(answer, Ok(written(listed[n].id, &format!("tok-{n}"))));
        let shown = (uids[n], labels[n], starts[n]);
        let expected = queued_update((event, changes), queued, shown);
        assert_eq!(update_fields(&listed[n]), expected);
        let remote = listed[n].event_remote.as_deref();
        assert_eq!(remote, Some(["lone", "w1", "w2"][n]));
    }
}

/// A change that sets no title is labelled with the event's own title.
#[tokio::test]
async fn a_change_without_a_title_is_labelled_with_the_events_title() {
    let (d, held) = work_with(vec![organized("lone")]).await;
    let place = EventChanges {
        place: Some(text("", "Room 4")),
        ..EventChanges::default()
    };

    let answer = update(
        &d.client,
        &changes_to(held.events[0], WriteScope::One, place),
    )
    .await;

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{answer:?}");
    assert_eq!(listed[0].label, "Event lone");
}

/// The store relies on it: a whole series' times would draw every occurrence at one instant.
#[tokio::test]
async fn a_raw_series_change_with_times_is_refused_and_a_lone_events_series_first() {
    let (d, held) = work_with(vec![organized("lone"), weekly("w1", 1)]).await;
    let raw = |event: i64| {
        let request = json!({
            "event": event, "scope": "series", "zone": LOS_ANGELES, "client_token": "tok-1",
            "changes": {"times": {
                "before": {"kind": "timed", "starts_at": nine(), "ends_at": nine() + HALF_HOUR},
                "after": {"kind": "timed", "starts_at": nine() + DAY, "ends_at": nine() + DAY + HALF_HOUR},
            }},
        });
        serde_json::from_value::<CalendarUpdateRequest>(request).unwrap()
    };
    let series_times =
        "A change to the whole series cannot move it; change one occurrence instead.";

    let moved = refusal(update(&d.client, &raw(held.events[1])).await);
    let lone = refusal(update(&d.client, &raw(held.events[0])).await);

    assert_eq!(moved, invalid(series_times));
    assert_eq!(
        lone,
        invalid("This event does not repeat, so it has no series.")
    );
    assert_eq!(rows(&d, held.account), []);
}

fn to_all_day() -> EventChanges {
    times_to(EventTimes::AllDay {
        start_date: "2026-11-02".into(),
        end_date: "2026-11-03".into(),
    })
}

#[tokio::test]
async fn a_switch_to_all_day_is_taken_on_a_lone_event_and_refused_on_an_occurrence() {
    let (d, held) = work_with(vec![organized("lone"), weekly("w1", 1)]).await;
    let request = |event, token: &str| CalendarUpdateRequest {
        client_token: token.into(),
        ..changes_to(event, WriteScope::One, to_all_day())
    };

    let lone = update(&d.client, &request(held.events[0], "tok-lone")).await;
    let occurrence = refusal(update(&d.client, &request(held.events[1], "tok-w1")).await);

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{lone:?}");
    assert_eq!(listed[0].start_date.as_deref(), Some("2026-11-02"));
    assert_eq!(occurrence, invalid(SWITCH));
}

#[tokio::test]
async fn a_switch_to_a_time_is_taken_on_a_lone_all_day_event_and_refused_on_an_occurrence() {
    let all_day = |remote: &str, series: Option<&str>| RemoteEvent {
        series_remote: series.map(str::to_string),
        my_response: Response::Organizer,
        ..all_day_event(remote, date(2026, 11, 2), date(2026, 11, 3))
    };
    let events = vec![all_day("holiday", None), all_day("aw1", Some("weekly"))];
    let (d, held) = work_with(events).await;
    let timed = EventChanges {
        times: Some(TimesChange {
            before: EventTimes::AllDay {
                start_date: "2026-11-02".into(),
                end_date: "2026-11-03".into(),
            },
            after: EventTimes::Timed {
                starts_at: nine(),
                ends_at: nine() + HALF_HOUR,
            },
        }),
        ..EventChanges::default()
    };
    let request = |event, token: &str| CalendarUpdateRequest {
        client_token: token.into(),
        ..changes_to(event, WriteScope::One, timed.clone())
    };

    let lone = update(&d.client, &request(held.events[0], "tok-lone")).await;
    let occurrence = refusal(update(&d.client, &request(held.events[1], "tok-aw1")).await);

    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{lone:?}");
    assert_eq!(listed[0].starts_at, Some(nine()));
    assert_eq!(occurrence, invalid(SWITCH));
}

/// The switch is judged on the occurrence's own times, not on the `before` the request carries.
#[tokio::test]
async fn a_switch_is_judged_on_the_occurrences_own_times_not_the_requests_before() {
    let all_day_weekly = RemoteEvent {
        series_remote: Some("weekly".into()),
        my_response: Response::Organizer,
        ..all_day_event("aw1", date(2026, 11, 2), date(2026, 11, 3))
    };
    let (d, held) = work_with(vec![weekly("w1", 1), all_day_weekly]).await;
    let day = |start: &str, end: &str| EventTimes::AllDay {
        start_date: start.into(),
        end_date: end.into(),
    };
    let timed = |starts_at: i64| EventTimes::Timed {
        starts_at,
        ends_at: starts_at + HALF_HOUR,
    };
    let moving = |before, after| EventChanges {
        times: Some(TimesChange { before, after }),
        ..EventChanges::default()
    };
    let to_days = moving(
        day("2026-11-03", "2026-11-04"),
        day("2026-11-05", "2026-11-06"),
    );
    let to_times = moving(timed(nine()), timed(nine() + DAY));

    for (n, (event, changes)) in [(held.events[0], to_days), (held.events[1], to_times)]
        .into_iter()
        .enumerate()
    {
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(event, WriteScope::One, changes)
        };
        let refused = refusal(update(&d.client, &request).await);
        assert_eq!(refused, invalid(SWITCH), "{request:?}");
    }
    assert_eq!(rows(&d, held.account), []);
}

/// The tokens, the provisional id, an unseen event and an unseen row come first, as for a
/// deletion; a change to an event the account does not organize is refused.
#[tokio::test]
async fn a_change_checks_its_tokens_and_ids_before_the_event() {
    let invited = RemoteEvent {
        my_response: Response::NeedsAction,
        ..organized("invited")
    };
    let (d, held) = work_with(vec![invited]).await;
    let request = |event: i64, replaces: Option<i64>| CalendarUpdateRequest {
        replaces: replaces.map(|row| token(row, "t-gone")),
        ..changes_to(event, WriteScope::One, retitled("Event invited", "Lunch"))
    };
    let not_found = |words: &str| (ErrorCode::NotFound, words.to_string());
    let bad_row = invalid("a row id is a positive number");
    let answer_it = "You did not organize this event, so Rail cannot change or delete it; answer \
                     it instead.";
    let cases = [
        (request(-4, Some(0)), bad_row.clone()),
        (request(held.events[0], Some(-1)), bad_row),
        (request(-4, None), invalid(PROVISIONAL)),
        (request(0, None), not_found("no calendar event #0")),
        (request(999, Some(999)), not_found("no calendar event #999")),
        (
            request(held.events[0], Some(77)),
            not_found("no queued change r77"),
        ),
        (request(held.events[0], None), invalid(answer_it)),
    ];

    for (request, refused) in cases {
        assert_eq!(
            refusal(update(&d.client, &request).await),
            refused,
            "{request:?}"
        );
    }
    assert_eq!(rows(&d, held.account), []);
}

#[tokio::test]
async fn the_zone_is_queued_in_its_database_spelling_and_an_unknown_one_refused() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let request = |zone: &str| CalendarUpdateRequest {
        zone: zone.into(),
        ..changes_to(
            held.events[0],
            WriteScope::One,
            retitled("Event standup", "Standup"),
        )
    };

    let unknown = refusal(update(&d.client, &request("Etc/Unknown")).await);
    let lower = update(&d.client, &request("america/los_angeles")).await;

    assert_eq!(unknown, invalid(UNKNOWN_ZONE));
    let listed = rows(&d, held.account);
    assert_eq!(listed.len(), 1, "{lower:?}");
    let zone = match &listed[0].change {
        Some(CalendarChange::Update { zone, .. }) => zone.clone(),
        other => format!("{other:?}"),
    };
    assert_eq!(zone, LOS_ANGELES);
}

/// Events whose description, title or place a read cut, on calendar `primary`.
fn cut_events() -> Vec<RemoteEvent> {
    let big = RemoteEvent {
        body: Some("b".repeat(BODY_REPLY_BYTES + 1)),
        ..organized("big")
    };
    let long = RemoteEvent {
        summary: "t".repeat(1_025),
        location: Some("p".repeat(1_025)),
        ..organized("long")
    };
    vec![big, long]
}

fn described(after: &str) -> EventChanges {
    EventChanges {
        description: Some(text("old", after)),
        ..EventChanges::default()
    }
}

#[tokio::test]
async fn a_change_to_what_a_read_cut_is_refused_and_any_other_change_queued() {
    let (d, held) = work_with(cut_events()).await;
    let [big, long] = held.events[..] else {
        panic!("two events")
    };
    let elsewhere = |field: &str| {
        format!(
            "This event's {field} is longer than Rail shows, so Rail cannot change it; change it in Google Calendar."
        )
    };
    let place = EventChanges {
        place: Some(text("p", "Room 4")),
        ..EventChanges::default()
    };
    let cases = [
        (big, described("New agenda"), Some(elsewhere("description"))),
        (long, retitled("t", "Short"), Some(elsewhere("title"))),
        (long, place, Some(elsewhere("place"))),
        (big, retitled("Event big", "Bigger"), None),
        (long, described("New agenda"), None),
    ];

    for (n, (event, changes, words)) in cases.into_iter().enumerate() {
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(event, WriteScope::One, changes)
        };
        let answer = update(&d.client, &request).await;
        let refused = answer.err().map(|error| (error.code, error.message));
        assert_eq!(refused, words.as_deref().map(invalid), "case {n}");
    }
    assert_eq!(
        rows(&d, held.account).len(),
        2,
        "the two changes to what was not cut"
    );
}

#[tokio::test]
async fn what_a_read_cut_on_microsoft_365_is_changed_in_outlook() {
    let (d, held) = one_calendar(&[CORP_ACCOUNT.to_string()], "corp", cut_events()).await;
    let [big, long] = held.events[..] else {
        panic!("two events")
    };
    let outlook = |field: &str| {
        format!(
            "This event's {field} is longer than Rail shows, so Rail cannot change it; change \
             it in Outlook."
        )
    };
    let place = EventChanges {
        place: Some(text("p", "Room 4")),
        ..EventChanges::default()
    };
    let cases = [
        (big, described("x"), Some(outlook("description"))),
        (long, retitled("t", "Short"), Some(outlook("title"))),
        (long, place, Some(outlook("place"))),
        (big, retitled("Event big", "Bigger"), None),
    ];

    for (n, (event, changes, words)) in cases.into_iter().enumerate() {
        let request = CalendarUpdateRequest {
            client_token: format!("tok-{n}"),
            ..changes_to(event, WriteScope::One, changes)
        };
        let answer = update(&d.client, &request).await;
        let refused = answer.err().map(|error| (error.code, error.message));
        assert_eq!(refused, words.as_deref().map(invalid), "case {n}");
    }
    let queued = rows(&d, held.account).len();
    assert_eq!(queued, 1, "the title change on the big event");
}

/// Account `account_id`'s `change` to its event `event` (store id and remote id), queued with
/// `token`.
fn change_row(
    account_id: i64,
    (event, remote): (i64, &str),
    change: CalendarChange,
    token: &str,
) -> NewCalendarWrite {
    NewCalendarWrite {
        change,
        event_id: Some(event),
        event_remote: Some(remote.into()),
        create_key: None,
        ..new_event(account_id, "primary", token, "unused")
    }
}
