//! Notes in what `rail calendar agenda | show` print, from replies built here, in
//! `America/Los_Angeles`: a day's note under its heading, `note` on an event that has one, and
//! `show`'s `Your note:` block.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::calendar::model::{EventStatus, Response};
use rail_core::ops::{
    CalendarEventsResponse, CalendarInfo, DayNoteLine, EventDetail, EventNoteLine, EventSummary,
    EventWhen, NoteBody, NoteWhen, NotesReply, Untrusted,
};

use super::*;

const MON: &str = "2026-11-30";
const TUE: &str = "2026-12-01";
const NOTES_TRUNCATED_LINE: &str = "(more notes than one answer holds; narrow --days)";

fn los_angeles() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

/// `hour:minute` on `day` in Los Angeles.
fn local(day: &str, hour: i8, minute: i8) -> Timestamp {
    let at = day.parse::<Date>().unwrap().at(hour, minute, 0, 0);
    at.to_zoned_datetime(los_angeles()).unwrap().timestamp()
}

fn untrusted(text: &str) -> Untrusted<String> {
    Untrusted::new(text.to_string())
}

/// The one calendar, whose last pass held the days from `first` up to `end`.
fn synced(first: &str, end: &str) -> Vec<CalendarInfo> {
    vec![CalendarInfo {
        id: 1,
        account: "work".into(),
        address: "me@example.com".into(),
        name: untrusted("Team"),
        color: None,
        is_primary: true,
        can_write: true,
        can_meet: None,
        selected: true,
        window_start: Some(local(first, 0, 0).as_second()),
        window_end: Some(local(end, 0, 0).as_second()),
        synced_at: Some(local(first, 0, 0).as_second()),
    }]
}

/// Event `id`, accepted, on Monday from `hour`:00 to `hour`:30.
fn on_monday(id: i64, summary: &str, hour: i8) -> EventSummary {
    EventSummary {
        id,
        calendar_id: 1,
        summary: untrusted(summary),
        location: None,
        when: EventWhen::Timed {
            starts_at: local(MON, hour, 0).as_second(),
            ends_at: local(MON, hour, 30).as_second(),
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

fn day_note(day: &str, first_line: &str, more: bool) -> DayNoteLine {
    DayNoteLine {
        day: day.into(),
        first_line: first_line.into(),
        more,
    }
}

/// Note `note_id` on the event `event_id`, or a kept note when there is none.
fn event_note(note_id: i64, event_id: Option<i64>) -> EventNoteLine {
    EventNoteLine {
        note_id,
        event_id,
        account: "work".into(),
        summary: untrusted("Noted"),
        when: NoteWhen::Timed {
            starts_at: local(MON, 9, 0).as_second(),
        },
        first_line: "Ask about Q4.".into(),
        more: false,
    }
}

fn notes(days: Vec<DayNoteLine>, events: Vec<EventNoteLine>, truncated: bool) -> AgendaNotes {
    let reply = NotesReply {
        days,
        events,
        truncated,
    };
    AgendaNotes::of(&reply).unwrap()
}

/// The agenda of the days from `from` up to `to` over `events`, with `notes`.
fn agenda_with(
    calendars: &[CalendarInfo],
    (events, truncated): (Vec<EventSummary>, bool),
    notes: &AgendaNotes,
    (from, to): (&str, &str),
) -> Vec<String> {
    let zone = los_angeles();
    let days = local_days(&zone, from.parse().unwrap(), to.parse().unwrap()).unwrap();
    let reply = CalendarEventsResponse { events, truncated };
    agenda_lines(calendars, &reply, notes, &days, &zone).unwrap()
}

#[test]
fn a_days_note_is_under_its_heading_before_not_synced() {
    let days = vec![
        day_note(MON, "Bring the sheet.", true),
        day_note(TUE, "Pack.", false),
    ];
    let events = vec![on_monday(2, "Standup", 9)];
    let (noted, calendars) = (notes(days, Vec::new(), false), synced(MON, TUE));

    let lines = agenda_with(&calendars, (events, false), &noted, (MON, "2026-12-02"));

    assert_eq!(
        lines,
        [
            "Mon 2026-11-30",
            "  note: Bring the sheet. …",
            "  09:00-09:30  Standup  accepted  #2",
            "Tue 2026-12-01",
            "  note: Pack.",
            "  (not synced)",
        ]
    );
}

#[test]
fn an_event_with_a_note_says_note_before_its_id_and_a_kept_note_marks_nothing() {
    let budget = EventSummary {
        my_response: Response::NeedsAction,
        ..on_monday(812, "Budget sync", 9)
    };
    let events = vec![
        budget,
        on_monday(813, "Standup", 10),
        on_monday(5, "Lunch", 12),
    ];
    // The kept note's own id is 5, the id of an event it does not belong to.
    let notes_of_events = vec![event_note(1, Some(812)), event_note(5, None)];
    let noted = notes(Vec::new(), notes_of_events, false);

    let lines = agenda_with(&synced(MON, TUE), (events, false), &noted, (MON, TUE));

    assert_eq!(
        lines,
        [
            "Mon 2026-11-30",
            "  09:00-09:30  Budget sync  needs reply  note  #812",
            "  10:00-10:30  Standup  accepted  #813",
            "  12:00-12:30  Lunch  accepted  #5",
        ]
    );
}

#[test]
fn a_truncated_notes_reply_ends_the_agenda_after_the_showing_line() {
    let days = vec![day_note(MON, "Plan.", false), day_note(TUE, "Pack.", false)];
    let cut = notes(days, Vec::new(), true);
    let one = || vec![on_monday(1, "One", 9)];
    let synced = synced(MON, "2026-12-03");

    let events_cut = agenda_with(&synced, (one(), true), &cut, (MON, "2026-12-03"));
    let whole = agenda_with(&synced, (one(), false), &cut, (MON, "2026-12-02"));

    assert_eq!(
        events_cut,
        [
            "Mon 2026-11-30",
            "  note: Plan.",
            "  09:00-09:30  One  accepted  #1",
            "Showing the first 1 events; use --days or --account to see the rest.",
            NOTES_TRUNCATED_LINE,
        ]
    );
    assert_eq!(
        whole,
        [
            "Mon 2026-11-30",
            "  note: Plan.",
            "  09:00-09:30  One  accepted  #1",
            "Tue 2026-12-01",
            "  note: Pack.",
            NOTES_TRUNCATED_LINE,
        ]
    );
}

#[test]
fn with_no_notes_the_agenda_prints_what_it_printed_before() {
    let events = || {
        let offsite = EventSummary {
            when: EventWhen::AllDay {
                start_date: MON.into(),
                end_date: TUE.into(),
            },
            my_response: Response::None,
            ..on_monday(1, "Offsite", 0)
        };
        vec![offsite, on_monday(2, "Standup", 9)]
    };
    let empty = notes(Vec::new(), Vec::new(), false);
    let calendars = synced(MON, TUE);
    let span = (MON, "2026-12-02");

    let with_empty = agenda_with(&calendars, (events(), false), &empty, span);
    let with_default = agenda_with(&calendars, (events(), false), &AgendaNotes::default(), span);

    let before = [
        "Mon 2026-11-30",
        "  all day      Offsite  #1",
        "  09:00-09:30  Standup  accepted  #2",
        "Tue 2026-12-01",
        "  (not synced)",
    ];
    assert_eq!(with_empty, before);
    assert_eq!(with_default, before);
}

/// What `show` prints of `event` with `body` and the note `note`.
fn shown(event: EventSummary, body: &str, note: Option<&str>) -> Vec<String> {
    let detail = EventDetail {
        event,
        body: Some(untrusted(body)),
        body_cut: false,
        attendees: Vec::new(),
        attendees_left_out: 0,
        etag: None,
    };
    let note = note.map(|text| NoteBody {
        text: text.into(),
        digest: String::new(),
        updated_at: 0,
        note_id: Some(1),
        summary: None,
    });
    let lines = detail_lines(&detail, &los_angeles()).unwrap();
    with_note(lines, note.as_ref())
}

#[test]
fn show_puts_your_note_after_the_body_before_the_id_and_no_note_changes_nothing() {
    let standup = || on_monday(12, "Standup", 9);

    let noted = shown(standup(), "Agenda:\nitem\n", Some("Plan\n\n\tline two"));
    let without = shown(standup(), "Agenda:\nitem\n", None);

    let before = [
        "Standup",
        "When: Mon 2026-11-30 09:00-09:30",
        "Your response: accepted",
        "",
        "Agenda:",
        "item",
        "",
        "#12",
    ];
    assert_eq!(without, before);
    let note = ["", "Your note:", "Plan", "", "\tline two"];
    assert_eq!(noted, [&before[..6], &note, &before[6..]].concat());
}

#[test]
fn a_notes_lines_are_escaped_as_the_where_line_is_and_a_tab_stays() {
    let event = EventSummary {
        location: Some(untrusted("Room\u{202e} 4")),
        ..on_monday(12, "Standup", 9)
    };
    let text = "Room\u{202e} 4\n\u{1b}[2Jgone\nup\u{2028}down\n\tindented \u{2066}x";

    let lines = shown(event, "", Some(text));

    let where_line = "Where: Room\\u{202e} 4".to_string();
    assert!(lines.contains(&where_line), "{lines:?}");
    let note = lines.iter().position(|line| line == "Your note:").unwrap();
    let escaped = [
        "Room\\u{202e} 4",
        "\\u{1b}[2Jgone",
        "up\\u{2028}down",
        "\tindented \\u{2066}x",
        "",
        "#12",
    ];
    assert_eq!(lines[note + 1..], escaped);
}
