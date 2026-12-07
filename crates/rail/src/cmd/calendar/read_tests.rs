//! What `rail calendar list | agenda | show` print, from replies built here, in
//! `America/Los_Angeles`.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::calendar::model::{EventStatus, Response, Role};
use rail_core::ops::{
    AttendeeInfo, CalendarEventsResponse, CalendarInfo, EventDetail, EventSummary, EventWhen,
    Organizer, RowToken, Untrusted, WriteKind, WriteMark, WriteState,
};

use super::*;

const NOW: i64 = 1_790_000_000;
const MINUTE: i64 = 60;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

fn los_angeles() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

fn date(text: &str) -> Date {
    text.parse().unwrap()
}

/// `hour:minute` on `day` in Los Angeles.
fn local(day: &str, hour: i8, minute: i8) -> Timestamp {
    date(day)
        .at(hour, minute, 0, 0)
        .to_zoned_datetime(los_angeles())
        .unwrap()
        .timestamp()
}

fn untrusted(text: &str) -> Untrusted<String> {
    Untrusted::new(text.to_string())
}

/// A calendar of `account` whose last pass held `[from, to)` in Unix seconds.
fn calendar(account: &str, name: &str, window: Option<(Timestamp, Timestamp)>) -> CalendarInfo {
    CalendarInfo {
        id: 1,
        account: account.into(),
        address: "me@example.com".into(),
        name: untrusted(name),
        color: None,
        is_primary: false,
        can_write: true,
        can_meet: None,
        selected: true,
        window_start: window.map(|(from, _)| from.as_second()),
        window_end: window.map(|(_, to)| to.as_second()),
        synced_at: Some(NOW),
    }
}

/// A calendar whose window holds every day these tests read.
fn synced_all() -> Vec<CalendarInfo> {
    let window = (local("2026-01-01", 0, 0), local("2027-12-31", 0, 0));
    vec![calendar("work", "Team", Some(window))]
}

fn timed(id: i64, summary: &str, start: Timestamp, end: Timestamp) -> EventSummary {
    EventSummary {
        id,
        calendar_id: 1,
        summary: untrusted(summary),
        location: None,
        when: EventWhen::Timed {
            starts_at: start.as_second(),
            ends_at: end.as_second(),
            time_zone: None,
        },
        status: EventStatus::Confirmed,
        my_response: Response::Accepted,
        organizer: None,
        join_url: None,
        recurring: false,
        write: None,
    }
}

/// A timed event on `day` in Los Angeles from `(hour, minute)` to `(hour, minute)`.
fn on_day(id: i64, summary: &str, day: &str, from: (i8, i8), to: (i8, i8)) -> EventSummary {
    timed(
        id,
        summary,
        local(day, from.0, from.1),
        local(day, to.0, to.1),
    )
}

fn all_day(id: i64, summary: &str, start: &str, end: &str) -> EventSummary {
    EventSummary {
        when: EventWhen::AllDay {
            start_date: start.into(),
            end_date: end.into(),
        },
        my_response: Response::None,
        // `when` replaces the times, which are only there to fill the struct.
        ..timed(id, summary, Timestamp::UNIX_EPOCH, Timestamp::UNIX_EPOCH)
    }
}

fn answered(event: EventSummary, my_response: Response) -> EventSummary {
    EventSummary {
        my_response,
        ..event
    }
}

/// The agenda of the days from `from` up to `to` over `events`.
fn agenda_of(
    calendars: &[CalendarInfo],
    events: Vec<EventSummary>,
    truncated: bool,
    (from, to): (&str, &str),
) -> Vec<String> {
    let zone = los_angeles();
    let days = local_days(&zone, date(from), date(to)).unwrap();
    let reply = CalendarEventsResponse { events, truncated };
    agenda_lines(calendars, &reply, &AgendaNotes::default(), &days, &zone).unwrap()
}

#[test]
fn the_sync_age_reads_in_minutes_hours_and_days_and_a_future_time_is_just_now() {
    let age = |ago: i64| sync_age(Some(NOW - ago), NOW);
    assert_eq!(sync_age(None, NOW), "not synced yet");
    assert_eq!(age(0), "synced just now");
    assert_eq!(age(MINUTE - 1), "synced just now");
    assert_eq!(age(-10 * MINUTE), "synced just now");
    assert_eq!(age(MINUTE), "synced 1 min ago");
    assert_eq!(age(HOUR - 1), "synced 59 min ago");
    assert_eq!(age(HOUR), "synced 1 h ago");
    assert_eq!(age(DAY - 1), "synced 23 h ago");
    assert_eq!(age(DAY), "synced 1 day ago");
    assert_eq!(age(3 * DAY), "synced 3 days ago");
}

#[test]
fn list_lines_align_the_account_and_name_columns_and_mark_primary_and_read_only() {
    let team = CalendarInfo {
        id: 3,
        is_primary: true,
        synced_at: Some(NOW - 2 * MINUTE),
        ..calendar("work", "Team", None)
    };
    let birthdays = CalendarInfo {
        id: 12,
        can_write: false,
        synced_at: None,
        ..calendar("personal-long", "Birthdays\u{1b}[2J", None)
    };
    let escaped_name = "Birthdays\\u{1b}[2J";
    assert_eq!(
        list_lines(&[team, birthdays], NOW),
        [
            format!(
                "{:<13}  {:<18}  primary  synced 2 min ago  #3",
                "work", "Team"
            ),
            format!(
                "{:<13}  {escaped_name:<18}  read-only  not synced yet  #12",
                "personal-long"
            ),
        ]
    );
}

#[test]
fn local_days_run_from_midnight_to_midnight_over_25_and_23_hour_days() {
    let zone = los_angeles();
    let autumn = local_days(&zone, date("2026-11-01"), date("2026-11-03")).unwrap();
    assert_eq!(autumn.len(), 2);
    assert_eq!(autumn[0].date, date("2026-11-01"));
    assert_eq!(autumn[0].start, local("2026-11-01", 0, 0));
    assert_eq!(autumn[0].end, autumn[1].start);
    let hours = |day: &LocalDay| (day.end.as_second() - day.start.as_second()) / HOUR;
    assert_eq!(hours(&autumn[0]), 25);
    let spring = local_days(&zone, date("2026-03-08"), date("2026-03-09")).unwrap();
    assert_eq!(hours(&spring[0]), 23);
}

#[test]
fn an_agenda_heads_each_day_marks_unsynced_ones_and_lists_all_day_events_first() {
    let window = (local("2026-11-29", 0, 0), local("2026-12-03", 0, 0));
    let calendars = [calendar("work", "Team", Some(window))];
    let (mon, tue) = ("2026-11-30", "2026-12-01");
    let party = EventSummary {
        status: EventStatus::Cancelled,
        ..answered(
            on_day(4, "Party", tue, (10, 0), (11, 0)),
            Response::NeedsAction,
        )
    };
    let untitled = answered(on_day(5, "", tue, (12, 0), (12, 30)), Response::None);
    let review = on_day(3, "Review", mon, (14, 0), (15, 0));
    let events = vec![
        all_day(1, "Offsite", mon, tue),
        on_day(2, "Standup", mon, (9, 0), (9, 30)),
        answered(review, Response::Tentative),
        party,
        untitled,
    ];
    assert_eq!(
        agenda_of(&calendars, events, false, ("2026-11-30", "2026-12-04")),
        [
            "Mon 2026-11-30",
            "  all day      Offsite  #1",
            "  09:00-09:30  Standup  accepted  #2",
            "  14:00-15:00  Review  tentative  #3",
            "Tue 2026-12-01",
            "  10:00-11:00  Party  cancelled  #4",
            "  12:00-12:30  (no title)  #5",
            "Wed 2026-12-02",
            "Thu 2026-12-03",
            "  (not synced)",
        ]
    );
}

#[test]
fn an_event_past_midnight_is_under_both_days_with_the_other_days_weekday() {
    let trip = all_day(9, "Trip", "2026-11-30", "2026-12-02");
    let evening = answered(
        timed(
            8,
            "Evening",
            local("2026-11-30", 22, 0),
            local("2026-12-01", 0, 0),
        ),
        Response::Organizer,
    );
    let late = answered(
        timed(
            7,
            "Late \u{1b}call",
            local("2026-11-30", 23, 0),
            local("2026-12-01", 1, 0),
        ),
        Response::Declined,
    );
    assert_eq!(
        agenda_of(
            &synced_all(),
            vec![trip, evening, late],
            false,
            ("2026-11-30", "2026-12-02")
        ),
        [
            "Mon 2026-11-30",
            "  all day      Trip  #9",
            "  22:00-00:00  Evening  organizer  #8",
            "  23:00-Tue 01:00  Late \\u{1b}call  declined  #7",
            "Tue 2026-12-01",
            "  all day      Trip  #9",
            "  Mon 23:00-01:00  Late \\u{1b}call  declined  #7",
        ]
    );
}

#[test]
fn a_long_summary_is_cut_to_its_column() {
    let long = "x".repeat(SUMMARY_CHARS * 2);
    let event = timed(
        1,
        &long,
        local("2026-11-30", 9, 0),
        local("2026-11-30", 10, 0),
    );
    let lines = agenda_of(
        &synced_all(),
        vec![event],
        false,
        ("2026-11-30", "2026-12-01"),
    );
    let cut = format!("{}…", "x".repeat(SUMMARY_CHARS - 1));
    assert_eq!(lines[1], format!("  09:00-10:00  {cut}  accepted  #1"));
}

#[test]
fn a_truncated_agenda_stops_after_its_last_events_day_and_says_how_many_it_shows() {
    let events = vec![
        timed(
            1,
            "One",
            local("2026-11-30", 9, 0),
            local("2026-11-30", 10, 0),
        ),
        timed(
            2,
            "Two",
            local("2026-12-01", 9, 0),
            local("2026-12-01", 10, 0),
        ),
    ];
    assert_eq!(
        agenda_of(&synced_all(), events, true, ("2026-11-30", "2026-12-05")),
        [
            "Mon 2026-11-30",
            "  09:00-10:00  One  accepted  #1",
            "Tue 2026-12-01",
            "  09:00-10:00  Two  accepted  #2",
            "Showing the first 2 events; use --days or --account to see the rest.",
        ]
    );
    // An event that began before the first day counts as on the first day.
    let trip = vec![all_day(3, "Trip", "2026-11-28", "2026-12-03")];
    assert_eq!(
        agenda_of(&synced_all(), trip, true, ("2026-11-30", "2026-12-05")),
        [
            "Mon 2026-11-30",
            "  all day      Trip  #3",
            "Showing the first 1 events; use --days or --account to see the rest.",
        ]
    );
}

#[test]
fn a_date_the_daemon_sent_that_rail_cannot_read_is_an_error() {
    let zone = los_angeles();
    let days = local_days(&zone, date("2026-11-30"), date("2026-12-01")).unwrap();
    let reply = CalendarEventsResponse {
        events: vec![all_day(1, "Odd", "30/11/2026", "2026-12-01")],
        truncated: false,
    };
    let error =
        agenda_lines(&synced_all(), &reply, &AgendaNotes::default(), &days, &zone).unwrap_err();
    assert!(error.to_string().contains("cannot read"), "{error}");
}

fn attendee(address: &str, name: Option<&str>, response: Response) -> AttendeeInfo {
    AttendeeInfo {
        address: untrusted(address),
        name: name.map(untrusted),
        role: Role::Required,
        response,
    }
}

fn detail(event: EventSummary) -> EventDetail {
    EventDetail {
        event,
        body: None,
        body_cut: false,
        attendees: Vec::new(),
        attendees_left_out: 0,
        etag: None,
    }
}

/// `event` with a queued change of `kind` in `state`, row 14.
fn marked(event: EventSummary, kind: WriteKind, state: WriteState) -> EventSummary {
    EventSummary {
        write: Some(WriteMark {
            row: RowToken {
                row: 14,
                client_token: "t14".into(),
            },
            kind,
            state,
        }),
        ..event
    }
}

#[test]
fn an_agenda_line_marks_an_answer_not_sent_yet_after_its_word() {
    let mon = "2026-11-30";
    let sync = |id: i64, hour: i8| on_day(id, "Sync", mon, (hour, 0), (hour, 30));
    let respond = WriteKind::Respond;
    let cancelled = EventSummary {
        status: EventStatus::Cancelled,
        ..marked(sync(6, 13), respond, WriteState::Queued)
    };
    let events = vec![
        marked(sync(1, 8), respond, WriteState::Queued),
        marked(
            answered(sync(2, 9), Response::Declined),
            respond,
            WriteState::Sending,
        ),
        marked(
            answered(sync(3, 10), Response::Tentative),
            respond,
            WriteState::Failed,
        ),
        marked(sync(4, 11), respond, WriteState::Sent),
        marked(sync(5, 12), WriteKind::Update, WriteState::Queued),
        cancelled,
    ];

    let lines = agenda_of(&synced_all(), events, false, (mon, "2026-12-01"));

    let tails: Vec<&str> = (lines.iter())
        .filter_map(|line| line.split("Sync  ").nth(1))
        .collect();
    assert_eq!(
        tails,
        [
            "accepted (queued)  #1",
            "declined (sending)  #2",
            "tentative (not sent)  #3",
            "accepted  #4",
            "accepted  #5",
            "cancelled  #6",
        ]
    );
}

#[test]
fn show_marks_an_answer_not_sent_yet_on_its_response_line() {
    let sync = on_day(12, "Sync", "2026-11-30", (9, 0), (9, 30));
    let response_line = |event: EventSummary| {
        let lines = detail_lines(&detail(event), &los_angeles()).unwrap();
        lines
            .into_iter()
            .find(|line| line.starts_with("Your response: "))
    };
    let respond = |state| marked(sync.clone(), WriteKind::Respond, state);
    let cases = [
        (respond(WriteState::Queued), "accepted (queued)"),
        (respond(WriteState::Sending), "accepted (sending)"),
        (respond(WriteState::Failed), "accepted (not sent)"),
        (respond(WriteState::Sent), "accepted"),
        (
            marked(sync.clone(), WriteKind::Delete, WriteState::Queued),
            "accepted",
        ),
    ];
    for (event, words) in cases {
        let line = response_line(event);
        assert_eq!(line, Some(format!("Your response: {words}")));
    }

    let cancelled = EventSummary {
        status: EventStatus::Cancelled,
        ..respond(WriteState::Queued)
    };
    let lines = detail_lines(&detail(cancelled), &los_angeles()).unwrap();
    assert_eq!(lines[0], "Sync (cancelled)");
    assert!(
        lines.contains(&"Your response: accepted (queued)".to_string()),
        "{lines:?}"
    );
}

#[test]
fn an_organizers_word_marks_a_change_and_a_failed_deletion_in_the_agenda() {
    let mon = "2026-11-30";
    let own = |id: i64, hour: i8, kind, state| {
        let sync = on_day(id, "Sync", mon, (hour, 0), (hour, 30));
        marked(answered(sync, Response::Organizer), kind, state)
    };
    let (update, delete) = (WriteKind::Update, WriteKind::Delete);
    let events = vec![
        own(1, 8, update, WriteState::Queued),
        own(2, 9, update, WriteState::Sending),
        own(3, 10, update, WriteState::Failed),
        own(4, 11, update, WriteState::Sent),
        own(5, 12, delete, WriteState::Failed),
        own(6, 13, delete, WriteState::Queued),
    ];

    let lines = agenda_of(&synced_all(), events, false, (mon, "2026-12-01"));

    let tails: Vec<&str> = (lines.iter())
        .filter_map(|line| line.split("Sync  ").nth(1))
        .collect();
    let marks = [
        "organizer (changes queued)  #1",
        "organizer (changes sending)  #2",
        "organizer (changes not sent)  #3",
        "organizer  #4",
        "organizer (deletion not sent)  #5",
        "organizer  #6",
    ];
    assert_eq!(tails, marks);
}

#[test]
fn show_marks_the_organizers_change_and_a_deletion_waiting_or_not_sent() {
    let sync = on_day(12, "Sync", "2026-11-30", (9, 0), (9, 30));
    let sync = answered(sync, Response::Organizer);
    let (update, delete) = (WriteKind::Update, WriteKind::Delete);
    let cases = [
        (update, WriteState::Queued, "organizer (changes queued)"),
        (update, WriteState::Failed, "organizer (changes not sent)"),
        (delete, WriteState::Queued, "organizer (deletion queued)"),
        (delete, WriteState::Sending, "organizer (deletion sending)"),
        (delete, WriteState::Failed, "organizer (deletion not sent)"),
        (delete, WriteState::Sent, "organizer"),
    ];

    for (kind, state, words) in cases {
        let event = marked(sync.clone(), kind, state);
        let lines = detail_lines(&detail(event), &los_angeles()).unwrap();
        let line = format!("Your response: {words}");
        assert!(lines.contains(&line), "{line}: {lines:?}");
    }
}

#[test]
fn a_new_event_rail_is_still_adding_says_queued_where_its_id_would_be() {
    let mon = "2026-11-30";
    let lunch = on_day(-7, "Lunch", mon, (12, 0), (12, 30));
    let lunch = answered(lunch, Response::Organizer);
    let events = vec![marked(lunch, WriteKind::Create, WriteState::Queued)];

    let lines = agenda_of(&synced_all(), events, false, (mon, "2026-12-01"));

    let line = (lines.iter()).find(|line| line.contains("Lunch"));
    let line = line.map(String::as_str).unwrap_or_default();
    assert!(line.ends_with("  Lunch  organizer  queued"), "{lines:?}");
}

#[test]
fn show_prints_labelled_lines_the_attendees_and_the_escaped_body_then_the_id() {
    let event = EventSummary {
        location: Some(untrusted("Room\u{202E} 4")),
        organizer: Some(Organizer {
            address: untrusted("dana@example.com"),
            name: Some(untrusted("Dana")),
        }),
        join_url: Some(untrusted("https://meet.google.com/abc")),
        ..timed(
            12,
            "Standup \u{1b}[2J",
            local("2026-11-30", 9, 0),
            local("2026-11-30", 9, 30),
        )
    };
    let shown = EventDetail {
        body: Some(untrusted("Notes:\r\nline two\u{7}\n")),
        attendees: vec![
            attendee("me@example.com", None, Response::Accepted),
            attendee("lee@example.com", Some("Lee"), Response::NeedsAction),
            attendee("room1@example.com", Some("Room 1"), Response::None),
        ],
        ..detail(event)
    };
    assert_eq!(
        detail_lines(&shown, &los_angeles()).unwrap(),
        [
            "Standup \\u{1b}[2J",
            "When: Mon 2026-11-30 09:00-09:30",
            "Where: Room\\u{202e} 4",
            "Organizer: Dana <dana@example.com>",
            "Your response: accepted",
            "Join: https://meet.google.com/abc",
            "Attendees:",
            "  me@example.com  accepted",
            "  Lee <lee@example.com>  needs reply",
            "  Room 1 <room1@example.com>",
            "",
            "Notes:",
            "line two\\u{7}",
            "",
            "#12",
        ]
    );
}

#[test]
fn show_leaves_out_absent_lines_and_says_what_the_reply_cut() {
    let offsite = EventSummary {
        status: EventStatus::Cancelled,
        ..all_day(13, "Offsite", "2026-11-30", "2026-12-02")
    };
    let shown = EventDetail {
        body: Some(untrusted("a long")),
        body_cut: true,
        attendees: vec![attendee("a@example.com", None, Response::Accepted)],
        attendees_left_out: 5,
        ..detail(offsite)
    };
    assert_eq!(
        detail_lines(&shown, &los_angeles()).unwrap(),
        [
            "Offsite (cancelled)",
            "When: Mon 2026-11-30 - Tue 2026-12-01, all day",
            "Attendees:",
            "  a@example.com  accepted",
            "  and 5 more attendees Rail does not show",
            "",
            "a long",
            "(the description goes on; Rail shows the first 256 KiB)",
            "",
            "#13",
        ]
    );
}

#[test]
fn show_writes_one_day_all_day_and_overnight_times_in_full() {
    let when =
        |event: EventSummary| detail_lines(&detail(event), &los_angeles()).unwrap()[1].clone();
    assert_eq!(
        when(all_day(1, "Offsite", "2026-11-30", "2026-12-01")),
        "When: Mon 2026-11-30, all day"
    );
    let overnight = timed(
        2,
        "Late",
        local("2026-11-30", 23, 0),
        local("2026-12-01", 1, 0),
    );
    assert_eq!(
        when(overnight),
        "When: Mon 2026-11-30 23:00 - Tue 2026-12-01 01:00"
    );
    let one_attendee = EventDetail {
        attendees_left_out: 1,
        ..detail(all_day(3, "Offsite", "2026-11-30", "2026-12-01"))
    };
    let lines = detail_lines(&one_attendee, &los_angeles()).unwrap();
    assert!(
        lines.contains(&"  and 1 more attendee Rail does not show".to_string()),
        "{lines:?}"
    );
}

/// 06 #10: the commands page names the three read commands.
#[test]
fn the_commands_page_names_list_agenda_and_show() {
    let docs = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/commands.md"
    ))
    .expect("docs/commands.md at the workspace root");
    for command in ["list", "agenda", "show", "rsvp", "invitations"] {
        let named = format!("`rail calendar {command}");
        assert!(docs.contains(&named), "docs/commands.md lacks {named}`");
    }
}
