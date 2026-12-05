//! The order of `calendar.events` and the bounds of every calendar reply, through a real
//! daemon: a long span fills to the reply budget and keeps its earliest events, and
//! `calendar.event` cuts what the provider sent so its answer always fits one frame.

use jiff::civil::{Date, date};
use serde_json::json;

use super::calendar_read_tests::{
    LOS_ANGELES, WORK, account, event, events, local, reads, remotes, span,
};
use crate::calendar::model::{Attendee, EventTime, RemoteEvent, Response, Role};
use crate::daemon::MAX_FRAME_BYTES;
use crate::ops::{ATTENDEE_REPLY_BYTES, BODY_REPLY_BYTES, EventDetail, EventWhen, MAX_LINE_CHARS};
use crate::ops::{WriteKind, WriteState};
use crate::provider::mock::calendar::{all_day_event, timed_event};

/// One meeting a Teams invitation makes, as test 4 sizes it.
const TEAMS_SUMMARY_CHARS: usize = 34;
const TEAMS_LINK_CHARS: usize = 243;
const TEAMS_MEETINGS: i64 = 2_000;
const TEN_MINUTES: i64 = 600;
const HALF_HOUR: i64 = 1_800;
/// A body twice the size the old frame limit would ever allow.
const HUGE_BODY_BYTES: usize = 2 * 1024 * 1024;
const MANY_ATTENDEES: usize = 5_000;
/// Longer than any one-line field may be.
const LONG_FIELD_CHARS: usize = 5_000;
const LONG_LINK_CHARS: usize = 2_000;
/// Past the one-line limit, so every such field is cut.
const OVER_LIMIT_CHARS: usize = MAX_LINE_CHARS + 100;
/// At about 12 KiB each once cut and encoded, far more than their 256 KiB budget holds.
const WORST_ATTENDEES: usize = 1_000;
/// The one character the JSON encoder writes longest (`\u0001`, six bytes).
const CONTROL: &str = "\u{1}";

fn monday() -> Date {
    date(2026, 11, 2)
}

/// A one-calendar daemon whose events are `seeded`; the store ids of the events, in order.
async fn one_calendar(seeded: Vec<RemoteEvent>) -> (super::calendar_read_tests::Reads, Vec<i64>) {
    let remotes: Vec<String> = seeded.iter().map(|e| e.remote_id.clone()).collect();
    reads(&[account("work", WORK, true)], move |seed| {
        let calendar = seed.calendar_of(("work", WORK), "primary", seeded);
        remotes
            .iter()
            .map(|remote| seed.event_id(calendar, remote))
            .collect()
    })
    .await
}

fn half_hour(remote: &str, start: i64) -> RemoteEvent {
    timed_event(remote, start, start + HALF_HOUR)
}

fn encoded_len<T: serde::Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

#[tokio::test]
async fn each_day_lists_all_day_events_first_then_timed_ones_by_start_then_by_id() {
    let (mon, tue, wed) = (monday(), date(2026, 11, 3), date(2026, 11, 4));
    let (h, _) = one_calendar(vec![
        half_hour("mon-9-a", local(mon, 9, 0)),
        all_day_event("tue-all-day", tue, wed),
        half_hour("tue-8", local(tue, 8, 0)),
        // After 16:00 in Los Angeles: already Tuesday in UTC.
        half_hour("mon-20", local(mon, 20, 0)),
        half_hour("mon-9-b", local(mon, 9, 0)),
        all_day_event("mon-all-day", mon, tue),
        half_hour("mon-8", local(mon, 8, 0)),
    ])
    .await;

    let reply = events(&h.client, &span("2026-11-02", "2026-11-04"))
        .await
        .unwrap();
    let expected = [
        "mon-all-day",
        "mon-8",
        "mon-9-a",
        "mon-9-b",
        "mon-20",
        "tue-all-day",
        "tue-8",
    ];
    assert_eq!(remotes(&reply), expected);
    assert!(!reply.truncated);
}

/// A meeting a Teams invitation makes: a 34-character summary, a room, the event's own zone,
/// an organizer and a 243-character join link.
fn teams_meeting(index: i64, start: i64) -> RemoteEvent {
    let summary = format!("Quarterly planning review #{index:04} ok");
    assert_eq!(summary.chars().count(), TEAMS_SUMMARY_CHARS);
    let mut link = String::from("https://teams.microsoft.com/l/meetup-join/19%3ameeting_");
    link.push_str(&"a".repeat(TEAMS_LINK_CHARS - link.len()));
    RemoteEvent {
        summary,
        location: Some("Building 4, Room 210".into()),
        time: EventTime::Timed {
            start: jiff::Timestamp::from_second(start).unwrap(),
            end: jiff::Timestamp::from_second(start + HALF_HOUR).unwrap(),
            zone: Some(LOS_ANGELES.into()),
        },
        organizer_name: Some("Dana Organizer".into()),
        organizer_address: Some("dana@example.com".into()),
        join_url: Some(link),
        ..half_hour(&format!("teams-{index}"), start)
    }
}

#[tokio::test]
async fn two_thousand_teams_meetings_stop_at_the_budget_keep_the_earliest_and_fit_a_frame() {
    let first = local(monday(), 0, 0);
    let meetings = (0..TEAMS_MEETINGS)
        .map(|index| teams_meeting(index, first + index * TEN_MINUTES))
        .collect();
    let (h, _) = one_calendar(meetings).await;

    let reply = events(&h.client, &span("2026-11-02", "2026-11-30"))
        .await
        .unwrap();
    assert!(reply.truncated);
    let kept = reply.events.len();
    assert!(kept > 0 && kept < 2_000, "{kept} events kept");
    for (index, summary) in reply.events.iter().enumerate() {
        let expected = format!("Quarterly planning review #{index:04} ok");
        assert_eq!(summary.summary.get(), &expected, "the earliest come first");
    }
    let size = encoded_len(&reply);
    assert!(size < MAX_FRAME_BYTES, "{size} bytes in {kept} events");
}

#[tokio::test]
async fn an_event_reads_back_with_its_body_and_its_attendees_in_order() {
    let guest = |address: &str, role, response| Attendee {
        address: address.into(),
        name: Some(address.to_uppercase()),
        role,
        response,
    };
    let start = local(monday(), 9, 0);
    let (h, ids) = one_calendar(vec![RemoteEvent {
        body: Some("Agenda\nfirst".into()),
        series_remote: Some("weekly".into()),
        attendees: vec![
            guest("dana@example.com", Role::Required, Response::Organizer),
            guest("w@example.com", Role::Optional, Response::NeedsAction),
        ],
        ..half_hour("weekly-1", start)
    }])
    .await;

    let detail = event(&h.client, ids[0]).await.unwrap();
    assert_eq!(detail.event.id, ids[0]);
    assert!(detail.event.recurring);
    assert_eq!(
        detail.body.as_ref().map(|b| b.get().as_str()),
        Some("Agenda\nfirst")
    );
    assert!(!detail.body_cut);
    let seen: Vec<_> = detail
        .attendees
        .iter()
        .map(|a| (a.address.get().as_str(), a.role, a.response))
        .collect();
    let expected = [
        ("dana@example.com", Role::Required, Response::Organizer),
        ("w@example.com", Role::Optional, Response::NeedsAction),
    ];
    assert_eq!(seen, expected);
    assert_eq!(detail.attendees_left_out, 0);
}

#[tokio::test]
async fn an_event_answers_the_etag_stored_with_it_and_none_without_one() {
    let start = local(monday(), 9, 0);
    let (h, ids) = one_calendar(vec![
        RemoteEvent {
            etag: Some("\"3181161784712000\"".into()),
            ..half_hour("tagged", start)
        },
        half_hour("untagged", start),
    ])
    .await;

    let tagged = event(&h.client, ids[0]).await.unwrap();
    let untagged = event(&h.client, ids[1]).await.unwrap();

    assert_eq!(tagged.etag.as_deref(), Some("\"3181161784712000\""));
    assert_eq!(untagged.etag, None);
}

#[tokio::test]
async fn an_etag_past_the_line_limit_is_left_out_and_one_at_it_comes_back_whole() {
    let start = local(monday(), 9, 0);
    let tagged = |remote: &str, chars: usize| RemoteEvent {
        etag: Some("e".repeat(chars)),
        ..half_hour(remote, start)
    };
    let (h, ids) = one_calendar(vec![
        tagged("at-limit", MAX_LINE_CHARS),
        tagged("past-limit", MAX_LINE_CHARS + 1),
    ])
    .await;

    let at_limit = event(&h.client, ids[0]).await.unwrap();
    let past_limit = event(&h.client, ids[1]).await.unwrap();

    assert_eq!(at_limit.etag, Some("e".repeat(MAX_LINE_CHARS)));
    assert_eq!(past_limit.etag, None, "never cut");
}

#[tokio::test]
async fn an_events_debug_shows_its_etag() {
    let (h, ids) = one_calendar(vec![RemoteEvent {
        etag: Some("W/\"DwAAABYAAAA\"".into()),
        ..half_hour("tagged", local(monday(), 9, 0))
    }])
    .await;

    let shown = format!("{:?}", event(&h.client, ids[0]).await.unwrap());

    assert!(
        shown.contains(r#"etag: Some("W/\"DwAAABYAAAA\"")"#),
        "{shown}"
    );
}

#[tokio::test]
async fn a_two_mib_body_of_control_characters_is_cut_within_its_budget() {
    let body = format!("é{}", CONTROL.repeat(HUGE_BODY_BYTES));
    let (h, ids) = one_calendar(vec![RemoteEvent {
        body: Some(body.clone()),
        ..half_hour("long", local(monday(), 9, 0))
    }])
    .await;

    let detail = event(&h.client, ids[0]).await.unwrap();
    assert!(detail.body_cut);
    let sent = detail.body.as_ref().unwrap().get();
    assert!(
        body.starts_with(sent.as_str()),
        "a prefix, cut between characters"
    );
    let size = encoded_len(&detail.body);
    assert!(size <= BODY_REPLY_BYTES, "{size}");
    assert!(
        size > BODY_REPLY_BYTES - CONTROL.len() * 6,
        "{size}: cut no shorter than needed"
    );
}

/// `count` attendees, each with a distinct address and a `name_chars`-character name.
fn crowd(count: usize, name_chars: usize, fill: &str) -> Vec<Attendee> {
    (0..count)
        .map(|index| Attendee {
            address: format!("guest{index}@example.com"),
            name: Some(fill.repeat(name_chars)),
            role: Role::Required,
            response: Response::NeedsAction,
        })
        .collect()
}

#[tokio::test]
async fn five_thousand_attendees_with_long_names_are_sent_up_to_their_budget() {
    let (h, ids) = one_calendar(vec![RemoteEvent {
        attendees: crowd(MANY_ATTENDEES, MAX_LINE_CHARS, "n"),
        ..half_hour("crowded", local(monday(), 9, 0))
    }])
    .await;

    let detail = event(&h.client, ids[0]).await.unwrap();
    let (sent, left_out) = (detail.attendees.len(), detail.attendees_left_out as usize);
    assert!(sent > 0 && left_out > 0, "{sent} sent, {left_out} left out");
    assert_eq!(sent + left_out, MANY_ATTENDEES);
    for (index, attendee) in detail.attendees.iter().enumerate() {
        assert_eq!(attendee.address.get(), &format!("guest{index}@example.com"));
    }
    let size = encoded_len(&detail.attendees);
    assert!(size <= ATTENDEE_REPLY_BYTES, "{size}");
}

#[tokio::test]
async fn a_long_summary_is_cut_and_a_long_link_and_an_unknown_zone_are_left_out() {
    let start = local(monday(), 9, 0);
    let (h, ids) = one_calendar(vec![RemoteEvent {
        summary: "s".repeat(LONG_FIELD_CHARS),
        join_url: Some(format!(
            "https://example.com/{}",
            "l".repeat(LONG_LINK_CHARS)
        )),
        time: EventTime::Timed {
            start: jiff::Timestamp::from_second(start).unwrap(),
            end: jiff::Timestamp::from_second(start + HALF_HOUR).unwrap(),
            zone: Some("Mars/Olympus_Mons".into()),
        },
        ..half_hour("long-fields", start)
    }])
    .await;

    let detail = event(&h.client, ids[0]).await.unwrap();
    let summary = detail.event.summary.get();
    assert_eq!(summary.chars().count(), MAX_LINE_CHARS);
    assert!(summary.ends_with('…'));
    assert!(detail.event.join_url.is_none());
    let EventWhen::Timed { time_zone, .. } = &detail.event.when else {
        panic!("a timed event stays timed");
    };
    assert_eq!(time_zone, &None);
}

/// Every one-line field past its limit in control characters, a 2 MiB body and more
/// attendees with such names and addresses than their budget holds.
fn worst_event(start: i64) -> RemoteEvent {
    let long = || CONTROL.repeat(OVER_LIMIT_CHARS);
    let mut attendees = crowd(WORST_ATTENDEES, OVER_LIMIT_CHARS, CONTROL);
    for (index, attendee) in attendees.iter_mut().enumerate() {
        attendee.address = format!("{index:04}{}", long());
    }
    RemoteEvent {
        summary: long(),
        location: Some(long()),
        body: Some(CONTROL.repeat(HUGE_BODY_BYTES)),
        organizer_name: Some(long()),
        organizer_address: Some(long()),
        join_url: Some(format!("https://{}", CONTROL.repeat(MAX_LINE_CHARS - 8))),
        attendees,
        ..half_hour("worst", start)
    }
}

/// `calendar.event` answers a waiting new event's `-row` with its draft, behind the same
/// readable-calendar check as a stored event; any other id below zero is no event.
#[tokio::test]
async fn a_waiting_new_events_detail_is_its_draft_and_no_other_id_below_zero_is_an_event() {
    let (start, end) = (local(monday(), 9, 0), local(monday(), 10, 0));
    let new = json!({"kind": "create", "zone": LOS_ANGELES, "text": "", "draft": {
        "title": "Budget sync", "place": "", "description": "Agenda", "meeting": null,
        "times": {"kind": "timed", "starts_at": start, "ends_at": end}, "repeat": null,
        "guests": [{"address": "dana@example.com", "name": null, "role": "required"}]}});
    let answer = json!({"kind": "respond", "answer": "accepted", "comment": null, "notify": true});
    let home = ("home", "h@example.com");
    let accounts = [account("work", WORK, true), account(home.0, home.1, false)];
    let (h, rows) = reads(&accounts, |seed| {
        let lunch = seed.calendar_of(("work", WORK), "primary", vec![half_hour("lunch", 0)]);
        let lunch = (seed.event_id(lunch, "lunch"), "lunch");
        seed.calendar_of(home, "primary", Vec::new());
        let (work, home) = (seed.account("work", WORK), seed.account(home.0, home.1));
        [
            seed.queue(work, "t1", new.clone(), None),
            seed.queue(work, "t2", answer, Some(lunch)),
            seed.queue(home, "t3", new, None),
        ]
    })
    .await;

    let detail = event(&h.client, -rows[0]).await;

    let refusal = detail.as_ref().err().map(|error| error.message.as_str());
    assert_eq!(refusal, None);
    let detail = detail.unwrap();
    let body = detail.body.map(|body| body.get().clone());
    let said = (
        detail.event.id,
        detail.event.summary.get().as_str(),
        body.as_deref(),
    );
    assert_eq!(said, (-rows[0], "Budget sync", Some("Agenda")));
    let guest = &detail.attendees[0];
    let guest = (
        guest.address.get().as_str(),
        guest.response,
        detail.attendees.len(),
    );
    assert_eq!(guest, ("dana@example.com", Response::NeedsAction, 1));
    let mark = detail.event.write.map(|w| (w.row.row, w.kind, w.state));
    assert_eq!(mark, Some((rows[0], WriteKind::Create, WriteState::Queued)));
    for missing in [-999, -rows[1], -rows[2]] {
        let refused = event(&h.client, missing).await.unwrap_err();
        assert_eq!(refused.message, format!("no calendar event #{missing}"));
    }
}

#[tokio::test]
async fn an_event_with_every_field_at_its_limit_fits_one_frame() {
    let (h, ids) = one_calendar(vec![worst_event(local(monday(), 9, 0))]).await;

    let detail: EventDetail = event(&h.client, ids[0]).await.unwrap();
    assert!(detail.body_cut);
    assert!(detail.attendees_left_out > 0);
    assert!(
        detail.event.join_url.is_some(),
        "a link at the limit is kept"
    );
    let size = encoded_len(&detail);
    assert!(size < MAX_FRAME_BYTES, "{size}");
}
