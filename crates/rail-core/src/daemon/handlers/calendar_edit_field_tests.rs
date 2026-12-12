//! What `calendar.create` and `calendar.update` refuse, after Rail's own rules, because of what
//! the provider can take: a meeting the calendar cannot make, then on Microsoft 365 a zone with no
//! Windows name or a series start or end that happens twice, then a description changed beside a
//! Teams link. Also the weekdays rule, read on the start's local day. A refusal queues nothing.

use jiff::civil::{date, time};

use super::calendar_edit_tests::{
    CORP_ACCOUNT, Edits, create, create_request, draft, edits, organized, rows,
};
use super::calendar_read_tests::{LOS_ANGELES as LA, WORK, account};
use super::reply_budget::REPLY_BUDGET_BYTES;
use crate::calendar::event::MeetingKind::{self, Meet, Teams};
use crate::calendar::event::{
    EventChanges, EventDraft, EventTimes, Repeat, RepeatEnd, RepeatEvery, TextChange, TimesChange,
};
use crate::calendar::event_rules::wall_instant;
use crate::calendar::model::{RemoteCalendar, RemoteEvent, Response};
use crate::ops::op::CalendarUpdate;
use crate::ops::{
    CalendarCreateRequest, CalendarUpdateRequest, CalendarWriteResponse, ErrorCode, OpError,
    Untrusted, WriteScope,
};
use crate::provider::mock::calendar::{all_day_event, own_calendar};
use crate::store::Store;

/// A zone jiff knows and the Windows zone table lacks.
const TROLL: &str = "Antarctica/Troll";
/// `TROLL` as a request may spell it; the refusal names the zone as Rail stores it, `TROLL`.
const TROLL_AS_SENT: &str = "antarctica/troll";
const NO_ZONE: &str = "Rail has no Microsoft 365 name for the time zone Antarctica/Troll, so it \
    cannot add all-day or repeating events in it.";
const TEAMS: &str = "Microsoft 365 keeps a Teams meeting's join details in its description, so \
    Rail cannot change the description of an event with a meeting link.";
const MEET_ON_CORP: &str =
    "meet is for Google calendars; Work (corp) is Microsoft 365, so use teams.";
const TEAMS_ON_WORK: &str =
    "teams is for Microsoft 365 calendars; Team Plans Q1 (work) is Google, so use meet.";
const NO_MEET: &str = "Google Calendar does not offer Meet on No meet (work).";
const NO_TEAMS: &str = "Microsoft 365 does not offer Teams on No meet (corp).";
const UNREAD: &str = "Rail has not read whether Unread (corp) can make meetings yet; try again \
    after the next sync.";
const START_TWICE: &str = "01:30 on 2026-11-01 happens twice in America/Los_Angeles, and \
    Microsoft 365 does not say which one a series would start at; start it at another time or on \
    another day.";
const END_TWICE: &str = "01:30 on 2026-11-01 happens twice in America/Los_Angeles, and Microsoft \
    365 does not say which one a series would end at; end it at another time or on another day.";
const WEEKEND: &str = "A weekdays repeat must start on a weekday.";
const NO_TITLE: &str = "An event needs a title.";
const LINK_KEPT: &str = "This event already has a meeting link, and a link cannot be removed.";
const SHARED: &str = "Calendar boss@example.com (work) is shared with you, so Rail does not add \
    events to it for its owner.";
const READ_ONLY: &str = "Read only (work) is read-only, so Rail cannot add or change its events.";

/// The rig's ids: the accounts; each account's calendars (one that can make a meeting, one that
/// cannot, one not read yet, and on Google another person's and a read-only one); and its
/// events: a Google one with a link, a Google one without, a Microsoft 365 one with a link, one
/// without, and a Microsoft 365 all-day one.
struct Ids {
    accounts: [i64; 2],
    google: Vec<i64>,
    microsoft: Vec<i64>,
    events: [i64; 5],
}

/// An event the account organizes, with a meeting link and an agenda.
fn linked(remote: &str) -> RemoteEvent {
    RemoteEvent {
        join_url: Some("https://teams.example/join/abc".into()),
        body: Some("Agenda".into()),
        ..organized(remote)
    }
}

/// Calendars named `name`, "No meet" (which cannot make a meeting) and "Unread".
fn calendars(name: &str) -> Vec<RemoteCalendar> {
    let named = |remote: &str, name: &str, can_meet| RemoteCalendar {
        name: name.into(),
        can_meet,
        ..own_calendar(remote)
    };
    let primary = named("primary", name, true);
    let no_meet = named("none", "No meet", false);
    vec![primary, no_meet, named("unread", "Unread", true)]
}

/// The Google account "work" and the Microsoft 365 account "corp", as `Ids` lists them; the
/// "Unread" calendars' `can_meet` is cleared, as before the first sync after an upgrade.
async fn rig() -> (Edits, Ids) {
    let accounts = [account("work", WORK, true), CORP_ACCOUNT.to_string()];
    let (d, ids) = edits(&accounts, |s| {
        let accounts = [s.account("work"), s.account("corp")];
        let read_only = RemoteCalendar {
            name: "Read only".into(),
            can_write: false,
            ..own_calendar("read-only")
        };
        let mut mine = calendars("Team\nPlans\tQ1");
        mine.extend([own_calendar("boss@example.com"), read_only]);
        let google = s.calendars(accounts[0], mine);
        let microsoft = s.calendars(accounts[1], calendars("Work"));
        let mut events = s.events(google[0], vec![linked("g-link"), organized("g-plain")]);
        let mut day = all_day_event("m-day", date(2026, 11, 2), date(2026, 11, 3));
        day.my_response = Response::Organizer;
        let corp = vec![linked("m-link"), organized("m-plain"), day];
        events.extend(s.events(microsoft[0], corp));
        let events = events.try_into().unwrap();
        Ids {
            accounts,
            google,
            microsoft,
            events,
        }
    })
    .await;
    let store = Store::open(&d.paths.db_file()).unwrap();
    for unread in [ids.google[2], ids.microsoft[2]] {
        let clear = "UPDATE calendars SET can_meet = NULL WHERE id = ?1";
        store.conn().execute(clear, [unread]).unwrap();
    }
    (d, ids)
}

/// Check that `answer` is a queued change for `None`, else a refusal as a value with `words`.
fn check(answer: Result<CalendarWriteResponse, OpError>, words: Option<&str>, case: &str) {
    let refused = answer.err().map(|error| (error.code, error.message));
    let words = words.map(|words| (ErrorCode::InvalidInput, words.to_string()));
    assert_eq!(refused, words, "{case}");
}

/// Send each `calendar.create` (calendar, zone, draft) and check what it came to.
async fn creates(d: &Edits, cases: Vec<(i64, &str, EventDraft, Option<&str>)>) {
    for (n, (calendar, zone, draft, words)) in cases.into_iter().enumerate() {
        let token = format!("c-{n}");
        let request = CalendarCreateRequest {
            draft,
            zone: zone.into(),
            ..create_request(calendar, &token)
        };
        check(create(&d.client, &request).await, words, &token);
    }
}

/// Send each `calendar.update` (event, zone, changes) for one occurrence and check what it came
/// to.
async fn updates(d: &Edits, cases: Vec<(i64, &str, EventChanges, Option<&str>)>) {
    for (n, (event, zone, changes, words)) in cases.into_iter().enumerate() {
        let request = CalendarUpdateRequest {
            event,
            scope: WriteScope::One,
            base_etag: None,
            changes,
            zone: zone.into(),
            replaces: None,
            grace: false,
            client_token: format!("u-{n}"),
        };
        let answer = d.client.call::<CalendarUpdate>(&request).await;
        check(answer, words, &request.client_token);
    }
}

/// Every row queued, both accounts.
fn queued(d: &Edits, ids: &Ids) -> usize {
    ids.accounts.iter().map(|&id| rows(d, id).len()).sum()
}

fn meeting(kind: MeetingKind) -> EventDraft {
    EventDraft {
        meeting: Some(kind),
        ..draft()
    }
}

fn timed(from: &str, to: &str) -> EventTimes {
    let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_second();
    EventTimes::Timed {
        starts_at: at(from),
        ends_at: at(to),
    }
}

fn days(start: &str, end: &str) -> EventTimes {
    EventTimes::AllDay {
        start_date: start.into(),
        end_date: end.into(),
    }
}

fn repeating(times: EventTimes, every: RepeatEvery) -> EventDraft {
    let end = RepeatEnd::Never;
    EventDraft {
        times,
        repeat: Some(Repeat { every, end }),
        ..draft()
    }
}

/// The rig's events' stored times: the timed ones' half hour at nine, and the all-day one's day.
fn at_nine() -> EventTimes {
    draft().times
}

fn the_day() -> EventTimes {
    days("2026-11-02", "2026-11-03")
}

fn moved(before: EventTimes, after: EventTimes) -> EventChanges {
    EventChanges {
        times: Some(TimesChange { before, after }),
        ..EventChanges::default()
    }
}

fn text(after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new("Agenda".into()),
        after: after.into(),
    }
}

#[tokio::test]
async fn a_meeting_the_calendar_cannot_make_is_refused_with_its_label_on_one_line() {
    let (d, ids) = rig().await;
    let (g, m) = (&ids.google, &ids.microsoft);
    let [_, g_plain, _, m_plain, _] = ids.events;
    let with = |kind| EventChanges {
        meeting: Some(kind),
        ..EventChanges::default()
    };
    let new = vec![
        (g[0], LA, meeting(Teams), Some(TEAMS_ON_WORK)),
        (m[0], LA, meeting(Meet), Some(MEET_ON_CORP)),
        (g[1], LA, meeting(Meet), Some(NO_MEET)),
        (m[1], LA, meeting(Teams), Some(NO_TEAMS)),
        (m[2], LA, meeting(Teams), Some(UNREAD)),
        (g[1], LA, draft(), None),
        (g[0], LA, meeting(Meet), None),
        (m[0], LA, meeting(Teams), None),
    ];
    let changed = vec![
        (g_plain, LA, with(Teams), Some(TEAMS_ON_WORK)),
        (m_plain, LA, with(Meet), Some(MEET_ON_CORP)),
        (m_plain, LA, with(Teams), None),
    ];

    creates(&d, new).await;
    updates(&d, changed).await;

    assert_eq!(queued(&d, &ids), 4, "only what was not refused");
}

/// A change of the description from a text too large to keep in a reply, beside `changes`.
fn oversize(changes: EventChanges) -> EventChanges {
    let before = Untrusted::new("b".repeat(REPLY_BUDGET_BYTES));
    let after = "New agenda".into();
    EventChanges {
        description: Some(TextChange { before, after }),
        ..changes
    }
}

/// The order test's changes, each with the words of the rule that comes first.
fn changes_in_order(ids: &Ids) -> Vec<(i64, &'static str, EventChanges, Option<&'static str>)> {
    let [_, _, m_link, m_plain, m_day] = ids.events;
    let next_day = days("2026-11-03", "2026-11-04");
    let switched_and_described = EventChanges {
        description: Some(text("New agenda")),
        ..moved(at_nine(), next_day.clone())
    };
    let with_meet = || EventChanges {
        meeting: Some(Meet),
        ..EventChanges::default()
    };
    let moved_with_meet = EventChanges {
        meeting: Some(Meet),
        ..moved(the_day(), next_day)
    };
    let untitled = EventChanges {
        title: Some(text("  ")),
        description: Some(text("New agenda")),
        ..EventChanges::default()
    };
    vec![
        (m_link, TROLL, switched_and_described, Some(NO_ZONE)),
        (m_day, TROLL, moved_with_meet, Some(MEET_ON_CORP)),
        (m_link, LA, untitled, Some(NO_TITLE)),
        (m_link, LA, with_meet(), Some(LINK_KEPT)),
        (m_link, LA, oversize(EventChanges::default()), Some(TEAMS)),
        (m_plain, LA, oversize(with_meet()), Some(MEET_ON_CORP)),
    ]
}

/// Rail's own rules come first (the calendar, the draft, the values, a link kept), then the
/// meeting, the zone and the Teams description, and the size of the kept change last.
#[tokio::test]
async fn when_two_rules_apply_the_first_in_order_gives_the_refusal() {
    let (d, ids) = rig().await;
    let (g, m) = (ids.google[0], ids.microsoft[0]);
    // Sunday 2026-11-01 in Los Angeles.
    let sunday = timed("2026-11-01T17:00:00Z", "2026-11-01T17:30:00Z");
    let weekend = EventDraft {
        meeting: Some(Teams),
        ..repeating(sunday, RepeatEvery::Weekdays)
    };
    let whole_day_meet = EventDraft {
        times: the_day(),
        ..meeting(Meet)
    };
    let too_large = CalendarCreateRequest {
        draft: meeting(Meet),
        text: "a".repeat(REPLY_BUDGET_BYTES),
        ..create_request(m, "large")
    };
    let new = vec![
        (g, LA, weekend, Some(WEEKEND)),
        (m, TROLL, whole_day_meet, Some(MEET_ON_CORP)),
        (ids.google[3], LA, meeting(Teams), Some(SHARED)),
        (ids.google[4], LA, meeting(Teams), Some(READ_ONLY)),
    ];
    let changed = changes_in_order(&ids);

    let large = create(&d.client, &too_large).await;
    check(large, Some(MEET_ON_CORP), "large");
    creates(&d, new).await;
    updates(&d, changed).await;

    assert_eq!(queued(&d, &ids), 0);
}

#[tokio::test]
async fn microsoft_365_refuses_a_zone_it_cannot_name_and_a_series_edge_that_happens_twice() {
    let (d, ids) = rig().await;
    let (g, m) = (ids.google[0], ids.microsoft[0]);
    let an_hour = || timed("2026-11-04T17:00:00Z", "2026-11-04T18:00:00Z");
    // The earlier 01:30 on 2026-11-01 in Los Angeles, a Sunday, and from 00:30 to it.
    let at_the_fold = || timed("2026-11-01T08:30:00Z", "2026-11-01T09:00:00Z");
    let to_the_fold = timed("2026-11-01T07:30:00Z", "2026-11-01T08:30:00Z");
    let whole_day = EventDraft {
        times: the_day(),
        ..draft()
    };
    let one_off = EventDraft {
        times: an_hour(),
        ..draft()
    };
    let daily = |times| repeating(times, RepeatEvery::Daily);
    let cases = vec![
        (m, TROLL, whole_day.clone(), Some(NO_ZONE)),
        (m, TROLL_AS_SENT, whole_day.clone(), Some(NO_ZONE)),
        (m, TROLL, daily(an_hour()), Some(NO_ZONE)),
        (m, LA, daily(at_the_fold()), Some(START_TWICE)),
        (m, LA, daily(to_the_fold), Some(END_TWICE)),
        (m, TROLL, one_off, None),
        (m, LA, daily(the_day()), None),
        (g, TROLL, whole_day, None),
        (g, TROLL, daily(an_hour()), None),
        (g, LA, daily(at_the_fold()), None),
    ];

    creates(&d, cases).await;

    assert_eq!(queued(&d, &ids), 5, "only what was not refused");
}

/// A request carries instants, and no instant falls in the hour the clocks skip: a wall time in
/// it meets the skipped-time words when the event file's times are read, before any request.
#[tokio::test]
async fn a_skipped_time_gets_its_own_words_and_the_hour_after_it_is_queued() {
    let skipped = wall_instant(date(2026, 3, 8), time(2, 30, 0, 0), LA);
    let (d, ids) = rig().await;
    // 03:30 on 2026-03-08 in Los Angeles, the first time after the skipped hour.
    let after = timed("2026-03-08T10:30:00Z", "2026-03-08T11:30:00Z");
    let weekly = repeating(after, RepeatEvery::Weekly);

    creates(&d, vec![(ids.microsoft[0], LA, weekly, None)]).await;

    let words = "02:30 on 2026-03-08 does not exist in America/Los_Angeles: the clocks go forward \
                 then.";
    assert_eq!(skipped, Err(words.to_string()));
    assert_eq!(queued(&d, &ids), 1);
}

/// A change of an all-day event's dates, or to all day, needs the zone's Windows name on
/// Microsoft 365; a timed change goes in UTC, and Google takes the zone itself.
#[tokio::test]
async fn microsoft_365_refuses_an_all_day_date_change_in_a_zone_it_cannot_name() {
    let (d, ids) = rig().await;
    let [_, g_plain, _, m_plain, m_day] = ids.events;
    let next_day = || days("2026-11-03", "2026-11-04");
    // Ten on the Tuesday in Los Angeles, the day after the rig's events.
    let later = || timed("2026-11-03T18:00:00Z", "2026-11-03T18:30:00Z");
    let day_moved = moved(the_day(), next_day());
    let cases = vec![
        (m_day, TROLL, moved(the_day(), next_day()), Some(NO_ZONE)),
        (m_day, TROLL_AS_SENT, day_moved, Some(NO_ZONE)),
        (m_plain, TROLL, moved(at_nine(), next_day()), Some(NO_ZONE)),
        (m_plain, TROLL, moved(at_nine(), later()), None),
        (m_day, TROLL, moved(the_day(), later()), None),
        (g_plain, TROLL, moved(at_nine(), next_day()), None),
    ];

    updates(&d, cases).await;

    assert_eq!(queued(&d, &ids), 3, "only what was not refused");
}

#[tokio::test]
async fn microsoft_365_refuses_a_description_change_on_an_event_with_a_meeting_link() {
    let (d, ids) = rig().await;
    let [g_link, _, m_link, m_plain, _] = ids.events;
    let described = || EventChanges {
        description: Some(text("New agenda")),
        ..EventChanges::default()
    };
    let retitled = EventChanges {
        title: Some(text("Retro")),
        ..EventChanges::default()
    };
    let cases = vec![
        (m_link, LA, described(), Some(TEAMS)),
        (m_link, LA, retitled, None),
        (m_plain, LA, described(), None),
        (g_link, LA, described(), None),
    ];

    updates(&d, cases).await;

    assert_eq!(queued(&d, &ids), 3, "only what was not refused");
}

/// The weekdays rule reads the start's day in the request's zone, not in UTC.
#[tokio::test]
async fn a_weekdays_series_is_judged_on_the_local_day_it_starts() {
    let (d, ids) = rig().await;
    // Friday 2025-10-10 17:30 in Los Angeles is a Saturday in UTC; Sunday 2025-10-12 20:00 there
    // is a Monday in UTC.
    let friday = timed("2025-10-11T00:30:00Z", "2025-10-11T01:00:00Z");
    let sunday = timed("2025-10-13T03:00:00Z", "2025-10-13T03:30:00Z");
    let weekdays = |times| repeating(times, RepeatEvery::Weekdays);
    let g = ids.google[0];
    let cases = vec![
        (g, LA, weekdays(friday), None),
        (g, LA, weekdays(sunday), Some(WEEKEND)),
    ];

    creates(&d, cases).await;

    assert_eq!(queued(&d, &ids), 1);
}
