//! The invitation parser against iCalendar text built here: lines, caps at their limits and one
//! past them, hostile organizers, times, methods, and garbage.

use jiff::Timestamp;
use jiff::civil::date;

use super::ics::{
    MAX_ATTENDEES, MAX_ICS_BYTES, MAX_ICS_LINES, MAX_SUMMARY_CHARS, MAX_TZID_BYTES, MAX_UID_BYTES,
    occurrence_start, parse,
};
use super::invitation::{InvitationFacts, InviteMethod, InviteStart};

/// A plain invitation's event lines.
const BASE: [&str; 7] = [
    "UID:abc-123@example.com",
    "DTSTAMP:20251001T120000Z",
    "SEQUENCE:2",
    "DTSTART:20251008T083000Z",
    "DTEND:20251008T093000Z",
    "SUMMARY:Budget sync",
    "ORGANIZER;CN=Sam:mailto:Sam@Example.com",
];

/// A whole object asking `method`, its first VEVENT holding `event`.
fn object(method: &str, event: &[String]) -> String {
    let mut lines: Vec<String> = [
        "BEGIN:VCALENDAR",
        "PRODID:-//Example//Cal//EN",
        "VERSION:2.0",
    ]
    .map(String::from)
    .to_vec();
    lines.push(format!("METHOD:{method}"));
    lines.push("BEGIN:VEVENT".into());
    lines.extend(event.iter().cloned());
    lines.push("ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:work@example.com".into());
    lines.push("END:VEVENT".into());
    lines.push("END:VCALENDAR".into());
    lines.join("\r\n") + "\r\n"
}

/// The property name a line starts with.
fn name_of(line: &str) -> &str {
    line.split([';', ':']).next().unwrap_or_default()
}

/// `BASE` with each change replacing the lines of its name; a change without `:` only removes.
fn event_with(changes: &[&str]) -> Vec<String> {
    let mut lines: Vec<String> = BASE.map(String::from).to_vec();
    for change in changes {
        lines.retain(|line| name_of(line) != name_of(change));
        if change.contains(':') {
            lines.push((*change).to_string());
        }
    }
    lines
}

fn request(changes: &[&str]) -> Option<InvitationFacts> {
    parse(&object("REQUEST", &event_with(changes)))
}

/// What `parse` gave, taken as an invitation: an assertion naming `what` fails without one.
trait Found {
    fn found(self, what: &str) -> InvitationFacts;
}

impl Found for Option<InvitationFacts> {
    #[track_caller]
    fn found(self, what: &str) -> InvitationFacts {
        assert!(self.is_some(), "no invitation read: {what}");
        self.expect("asserted above")
    }
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn plain() -> InvitationFacts {
    InvitationFacts {
        ical_uid: Some("abc-123@example.com".into()),
        sequence: 2,
        organizer: Some("sam@example.com".into()),
        attendees: vec!["work@example.com".into()],
        summary: Some("Budget sync".into()),
        starts: Some(InviteStart::Instant {
            start: at("2025-10-08T08:30:00Z"),
            end: at("2025-10-08T09:30:00Z"),
        }),
        ..InvitationFacts::new(InviteMethod::Request)
    }
}

#[test]
fn a_plain_request_gives_its_event() {
    assert_eq!(request(&[]), Some(plain()));
    let marked = format!("\u{feff}{}", object("REQUEST", &event_with(&[])));
    assert_eq!(parse(&marked), Some(plain()), "after a byte-order mark");
}

#[test]
fn folded_lines_quoted_parameters_and_text_escapes_are_read() {
    let event = event_with(&[
        "SUMMARY;LANGUAGE=en:Budget\\, plan\\; and \\\\ more\r\n  (folded)\r\n\tend",
        "ORGANIZER;CN=\"Sam; Lee: the boss\":mailto:sam@example.com",
    ]);
    let facts = parse(&object("REQUEST", &event)).found("read");
    assert_eq!(
        facts.summary.as_deref(),
        Some("Budget, plan; and \\ more (folded)end")
    );
    assert_eq!(facts.organizer.as_deref(), Some("sam@example.com"));
    let lf_only = object("REQUEST", &event_with(&[])).replace("\r\n", "\n");
    assert_eq!(parse(&lf_only), Some(plain()), "bare LF line ends are read");
}

#[test]
fn names_parameters_and_components_are_read_in_any_case() {
    let lower = [
        "begin:vcalendar",
        "method:request",
        "begin:vevent",
        "uid:abc-123@example.com",
        "dtstart;tzid=Europe/London:20251008T093000",
        "organizer:mailto:sam@example.com",
        "attendee:mailto:work@example.com",
        "end:vevent",
        "end:vcalendar",
    ]
    .join("\r\n");
    let start = at("2025-10-08T08:30:00Z");
    let expected = InvitationFacts {
        ical_uid: Some("abc-123@example.com".into()),
        organizer: Some("sam@example.com".into()),
        attendees: vec!["work@example.com".into()],
        starts: Some(InviteStart::Instant { start, end: start }),
        ..InvitationFacts::new(InviteMethod::Request)
    };
    assert_eq!(parse(&lower), Some(expected));
}

#[test]
fn time_zone_and_alarm_parts_are_not_read_as_the_event() {
    let mut lines: Vec<String> = [
        "BEGIN:VCALENDAR",
        "METHOD:REQUEST",
        "BEGIN:VTIMEZONE",
        "TZID:Europe/London",
        "BEGIN:STANDARD",
        "DTSTART:19701025T020000",
        "RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU",
        "END:STANDARD",
        "END:VTIMEZONE",
        "BEGIN:VEVENT",
    ]
    .map(String::from)
    .to_vec();
    lines.extend(event_with(&[]));
    lines.extend(
        [
            "BEGIN:VALARM",
            "ACTION:EMAIL",
            "SUMMARY:Alarm words",
            "ATTENDEE:mailto:alarm@example.com",
            "END:VALARM",
            "ATTENDEE:mailto:work@example.com",
            "END:VEVENT",
            "END:VCALENDAR",
        ]
        .map(String::from),
    );
    assert_eq!(parse(&lines.join("\r\n")), Some(plain()));
}

#[test]
fn the_input_is_read_up_to_its_byte_cap_and_refused_past_it() {
    let short = object("REQUEST", &event_with(&["DESCRIPTION:"]));
    let filler = "x".repeat(MAX_ICS_BYTES - short.len());
    let full = object("REQUEST", &event_with(&[&format!("DESCRIPTION:{filler}")]));
    assert_eq!(full.len(), MAX_ICS_BYTES);
    assert_eq!(parse(&full), Some(plain()), "at the cap");
    let over = object("REQUEST", &event_with(&[&format!("DESCRIPTION:{filler}x")]));
    assert_eq!(parse(&over), None, "one byte past it");
}

#[test]
fn the_input_is_read_up_to_its_line_cap_and_refused_past_it() {
    let lines_in = |extra: usize| {
        let mut event = event_with(&[]);
        event.extend((0..extra).map(|i| format!("X-FILL:{i}")));
        object("REQUEST", &event)
    };
    let base_lines = lines_in(0).lines().count();
    let full = lines_in(MAX_ICS_LINES - base_lines);
    assert_eq!(full.lines().count(), MAX_ICS_LINES);
    assert_eq!(parse(&full), Some(plain()), "at the cap");
    assert_eq!(
        parse(&lines_in(MAX_ICS_LINES - base_lines + 1)),
        None,
        "one past it"
    );
}

#[test]
fn a_uid_is_kept_up_to_its_cap_and_refused_past_it_empty_or_with_a_control() {
    let longest = "u".repeat(MAX_UID_BYTES);
    let facts = request(&[&format!("UID:{longest}")]).found("at the cap");
    assert_eq!(facts.ical_uid.as_deref(), Some(longest.as_str()));
    let refused = [
        format!("UID:{longest}u"),
        "UID:".to_string(),
        "UID:a\\nb".to_string(),
        "UID:a\\Nb".to_string(),
        "UID:a\u{7}b".to_string(),
        "UID".to_string(),
    ];
    for uid in refused {
        assert_eq!(request(&[&uid]), None, "{uid:?}");
    }
    let escaped = request(&["UID:a\\,b"]).found("an escaped comma");
    assert_eq!(escaped.ical_uid.as_deref(), Some("a,b"));
}

#[test]
fn a_sequence_is_kept_up_to_the_largest_i32_and_refused_past_it() {
    let facts = request(&["SEQUENCE:2147483647"]).found("at the cap");
    assert_eq!(facts.sequence, i32::MAX);
    for sequence in ["SEQUENCE:2147483648", "SEQUENCE:-1", "SEQUENCE:two"] {
        assert_eq!(request(&[sequence]), None, "{sequence}");
    }
    assert_eq!(request(&["SEQUENCE"]).map(|f| f.sequence), Some(0));
}

#[test]
fn a_recurrence_id_is_kept_as_written_after_its_name() {
    let cases = [
        (
            "RECURRENCE-ID;TZID=Europe/London:20251008T090000",
            ";TZID=Europe/London:20251008T090000",
        ),
        (
            "RECURRENCE-ID;TZID=\"Pacific Standard Time\":20251008T090000",
            ";TZID=Pacific Standard Time:20251008T090000",
        ),
        ("RECURRENCE-ID;VALUE=DATE:20251008", ";VALUE=DATE:20251008"),
        ("RECURRENCE-ID:20251008T090000Z", ":20251008T090000Z"),
    ];
    for (line, kept) in cases {
        let facts = request(&[line]).found(line);
        assert_eq!(facts.recurrence_id.as_deref(), Some(kept), "{line}");
    }
    let longest = "z".repeat(MAX_TZID_BYTES);
    let facts = request(&[&format!("RECURRENCE-ID;TZID={longest}:20251008T090000")]);
    assert!(facts.is_some(), "a zone name at the cap");
}

#[test]
fn a_kept_recurrence_id_in_utc_or_a_known_zone_names_its_instant() {
    let cases = [
        (":20251008T090000Z", "2025-10-08T09:00:00Z"),
        (
            ";TZID=Europe/London:20251008T090000",
            "2025-10-08T08:00:00Z",
        ),
        (
            ";VALUE=DATE-TIME;TZID=America/New_York:20251008T090000",
            "2025-10-08T13:00:00Z",
        ),
    ];
    for (kept, instant) in cases {
        let expected: Timestamp = instant.parse().unwrap();

        assert_eq!(occurrence_start(kept), Some(expected), "{kept}");
    }
}

#[test]
fn a_kept_recurrence_id_without_an_instant_names_none() {
    let cases = [
        ";VALUE=DATE:20251008",
        ":20251008T090000",
        ";TZID=Pacific Standard Time:20251008T090000",
        ";TZID=Europe/London:2025",
        ";VALUE=PERIOD:20251008T090000Z",
        "20251008T090000Z",
        "",
    ];
    for kept in cases {
        assert_eq!(occurrence_start(kept), None, "{kept}");
    }
    let sound = occurrence_start(":20251008T090000Z");
    assert!(sound.is_some(), "the same instant, written as kept");
}

#[test]
fn a_recurrence_id_outside_its_form_drops_the_invitation() {
    assert!(
        request(&[]).is_some(),
        "the same invitation without one is read"
    );
    let longest = "z".repeat(MAX_TZID_BYTES);
    let refused = [
        "RECURRENCE-ID:tomorrow".to_string(),
        "RECURRENCE-ID;TZID=\"Europe\"London\":20251008T090000".to_string(),
        "RECURRENCE-ID;TZID=Europe\"London:20251008T090000".to_string(),
        "RECURRENCE-ID;TZID=\"Europe\"\"London\":20251008T090000".to_string(),
        "RECURRENCE-ID;TZID=\"a;b\":20251008T090000".to_string(),
        "RECURRENCE-ID;TZID=\"a:b\":20251008T090000".to_string(),
        "RECURRENCE-ID;TZID=\"a,b\":20251008T090000".to_string(),
        "RECURRENCE-ID;TZID=a\u{1b}b:20251008T090000".to_string(),
        format!("RECURRENCE-ID;TZID={longest}z:20251008T090000"),
        "RECURRENCE-ID;VALUE=DATE:20251008T090000".to_string(),
        "RECURRENCE-ID:20251008".to_string(),
        "RECURRENCE-ID;VALUE=PERIOD:20251008T090000Z/PT1H".to_string(),
        "RECURRENCE-ID:20251308T090000".to_string(),
    ];
    for line in refused {
        assert_eq!(request(&[&line]), None, "{line:?}");
    }
}

#[test]
fn attendees_are_read_up_to_their_cap_and_bad_ones_skipped() {
    /// Lines that are not one address, read before the guests in one case.
    const BAD: usize = 10;
    // `bad` lines that are not one address, then `good` guests.
    let guests = |bad: usize, good: usize| -> Vec<String> {
        let mut event = event_with(&[]);
        event.extend((0..bad).map(|i| format!("ATTENDEE:not-mailto-{i}")));
        event.extend((0..good).map(|i| format!("ATTENDEE;RSVP=TRUE:MAILTO:Guest{i}@Example.com")));
        event
    };
    // `object` adds the account's own ATTENDEE line after these.
    let full = parse(&object("REQUEST", &guests(0, MAX_ATTENDEES - 1))).found("at the cap");
    assert_eq!(full.attendees.len(), MAX_ATTENDEES);
    assert_eq!(full.attendees[0], "guest0@example.com");
    assert_eq!(
        full.attendees.last().map(String::as_str),
        Some("work@example.com")
    );
    let over = parse(&object("REQUEST", &guests(0, MAX_ATTENDEES))).found("past it");
    assert_eq!(over.attendees.len(), MAX_ATTENDEES);
    assert!(
        !over.attendees.contains(&"work@example.com".to_string()),
        "the line past the cap is not read"
    );
    // The cap counts lines read, good or not: the account's own line is one past it.
    let skipped = parse(&object("REQUEST", &guests(BAD, MAX_ATTENDEES - BAD))).found("bad first");
    assert_eq!(skipped.attendees.len(), MAX_ATTENDEES - BAD);
    assert!(
        !skipped.attendees.contains(&"work@example.com".to_string()),
        "the line past the cap is not read, though fewer addresses were kept"
    );
    let mut event = event_with(&[]);
    event.extend(
        [
            "ATTENDEE:mailto:a@b.c,d@e.f",
            "ATTENDEE:a@example.com",
            "ATTENDEE;CN=Room:mailto:room@example.com",
        ]
        .map(String::from),
    );
    let facts = parse(&object("REQUEST", &event)).found("read");
    assert_eq!(facts.attendees, ["room@example.com", "work@example.com"]);
}

#[test]
fn hostile_organizers_drop_the_invitation() {
    assert!(
        request(&[]).is_some(),
        "the same invitation from Sam is read"
    );
    let refused = [
        "ORGANIZER:mailto:a@b.c\r\n Bcc: x@y",
        "ORGANIZER:mailto:a@b.c\\r\\nBcc: x@y",
        "ORGANIZER:mailto:a@b.c\rBcc: x@y",
        "ORGANIZER:sam@example.com",
        "ORGANIZER:http://example.com/sam",
        "ORGANIZER:mailto:a@b.c,d@e.f",
        "ORGANIZER:mailto:Sam <sam@example.com>",
        "ORGANIZER:mailto:",
    ];
    for line in refused {
        assert_eq!(request(&[line]), None, "{line:?}");
    }
}

#[test]
fn a_line_break_before_a_header_ends_the_organizer_line_there() {
    let facts = request(&["ORGANIZER:mailto:a@b.c\r\nBcc: x@y"]).found("read");
    assert_eq!(facts.organizer.as_deref(), Some("a@b.c"));
}

#[test]
fn an_invitation_without_an_organizer_keeps_none() {
    let facts = request(&["ORGANIZER"]).found("read");
    assert_eq!(facts.organizer, None);
}

#[test]
fn a_summary_loses_its_control_characters_and_is_cut() {
    let facts = request(&["SUMMARY:\u{1b}[31mRed\u{1b}[0m alert\u{7}\\nnow"]).found("read");
    assert_eq!(facts.summary.as_deref(), Some("[31mRed[0m alertnow"));
    let upper = request(&["SUMMARY:one\\Ntwo"]).found("an upper-case escape");
    assert_eq!(upper.summary.as_deref(), Some("onetwo"));
    let longest = "s".repeat(MAX_SUMMARY_CHARS);
    let facts = request(&[&format!("SUMMARY:{longest}")]).found("at the cap");
    assert_eq!(facts.summary.as_deref(), Some(longest.as_str()));
    let facts = request(&[&format!("SUMMARY:{longest}é")]).found("past it");
    assert_eq!(facts.summary.as_deref(), Some(longest.as_str()));
    for empty in ["SUMMARY:\u{1b}\u{7}", "SUMMARY"] {
        assert_eq!(request(&[empty]).found(empty).summary, None, "{empty:?}");
    }
}

#[test]
fn utc_known_zone_and_date_starts_are_placed_in_time() {
    let london = request(&[
        "DTSTART;TZID=Europe/London:20251008T090000",
        "DTEND;TZID=Europe/London:20251008T100000",
    ])
    .found("read");
    assert_eq!(
        london.starts,
        Some(InviteStart::Instant {
            start: at("2025-10-08T08:00:00Z"),
            end: at("2025-10-08T09:00:00Z"),
        }),
        "British Summer Time is an hour ahead of UTC"
    );
    let all_day =
        request(&["DTSTART;VALUE=DATE:20251008", "DTEND;VALUE=DATE:20251009"]).found("read");
    assert_eq!(
        all_day.starts,
        Some(InviteStart::Date {
            start: date(2025, 10, 8),
            end: date(2025, 10, 9),
        })
    );
}

#[test]
fn an_unknown_zone_or_none_keeps_the_wall_clock_as_text() {
    let windows = request(&[
        "DTSTART;TZID=\"Pacific Standard Time\":20251008T090000",
        "DTEND;TZID=\"Pacific Standard Time\":20251008T100000",
    ])
    .found("read");
    assert_eq!(
        windows.starts,
        Some(InviteStart::Text {
            text: "2025-10-08 09:00 Pacific Standard Time".into()
        })
    );
    let floating = request(&["DTSTART:20251008T090000", "DTEND:20251008T100000"]).found("read");
    assert_eq!(
        floating.starts,
        Some(InviteStart::Text {
            text: "2025-10-08 09:00".into()
        }),
        "a floating time is not taken for UTC"
    );
    let labels = [
        (
            "DTSTART;TZID=\"(UTC-05:00) Eastern Time (US & Canada)\":20251008T090000",
            "2025-10-08 09:00 (UTC-05:00) Eastern Time (US & Canada)",
        ),
        // jiff's own zone for "unknown", which would place the time as UTC.
        (
            "DTSTART;TZID=Etc/Unknown:20251008T090000",
            "2025-10-08 09:00 Etc/Unknown",
        ),
    ];
    for (line, text) in labels {
        let starts = request(&[line]).found(line).starts;
        let expected = Some(InviteStart::Text { text: text.into() });
        assert_eq!(starts, expected, "{line}");
    }
}

#[test]
fn a_missing_or_mismatched_end_is_the_start() {
    let start = at("2025-10-08T08:30:00Z");
    let same = Some(InviteStart::Instant { start, end: start });
    assert_eq!(request(&["DTEND"]).found("DTEND").starts, same);
    let other_form = request(&["DTEND;VALUE=DATE:20251009"]).found("DTEND;VALUE=DATE:20251009");
    assert_eq!(other_form.starts, same);
    let before = request(&["DTEND:20251008T080000Z"]).found("DTEND:20251008T080000Z");
    assert_eq!(before.starts, same);
    let day = date(2025, 10, 8);
    let dated = request(&["DTSTART;VALUE=DATE:20251008", "DTEND"]).found("a dated start");
    assert_eq!(
        dated.starts,
        Some(InviteStart::Date {
            start: day,
            end: day
        })
    );
}

#[test]
fn an_unreadable_start_keeps_the_invitation_without_one() {
    for line in [
        "DTSTART:soon",
        "DTSTART;TZID=\"a\u{7}b\":20251008T090000",
        "DTSTART:20251032T090000Z",
        "DTSTART",
    ] {
        let facts = request(&[line]).found(line);
        assert_eq!(facts.starts, None, "{line:?}");
    }
}

#[test]
fn a_repeated_property_keeps_its_first_value() {
    let mut event = event_with(&[]);
    event.extend(
        [
            "UID:second@example.com",
            "SUMMARY:Second",
            "ORGANIZER:not an address",
            "DTSTART:20261008T083000Z",
        ]
        .map(String::from),
    );
    assert_eq!(parse(&object("REQUEST", &event)), Some(plain()));
}

#[test]
fn rrule_marks_the_invitation_recurring() {
    let facts = request(&["RRULE:FREQ=WEEKLY;COUNT=4"]).found("read");
    assert!(facts.recurring);
}

#[test]
fn a_cancellation_is_kept_and_other_methods_are_not() {
    let cancel = parse(&object("CANCEL", &event_with(&[]))).found("read");
    assert_eq!(
        cancel,
        InvitationFacts {
            method: InviteMethod::Cancel,
            ..plain()
        }
    );
    let lower = parse(&object("request", &event_with(&[])));
    assert_eq!(lower, Some(plain()), "METHOD is read in any case");
    for method in ["REPLY", "PUBLISH", "COUNTER", ""] {
        assert_eq!(parse(&object(method, &event_with(&[]))), None, "{method}");
    }
    let no_method = object("REQUEST", &event_with(&[])).replace("METHOD:REQUEST\r\n", "");
    assert_eq!(parse(&no_method), None);
}

#[test]
fn only_the_first_event_is_read() {
    let first = object("REQUEST", &event_with(&[]));
    let second = [
        "BEGIN:VEVENT",
        "UID:other@example.com",
        "SUMMARY:Other",
        "ORGANIZER:mailto:x@example.com",
        "END:VEVENT",
        "END:VCALENDAR",
    ]
    .join("\r\n");
    let both = first.replace("END:VCALENDAR\r\n", &second);
    assert_eq!(parse(&both), Some(plain()));
}

#[test]
fn only_the_first_calendar_is_read() {
    let empty = |method: &str| format!("BEGIN:VCALENDAR\r\nMETHOD:{method}\r\nEND:VCALENDAR\r\n");
    let full = object("REQUEST", &event_with(&[]));
    let cancel = object("CANCEL", &event_with(&[]));
    let no_method = full.replace("METHOD:REQUEST\r\n", "");
    let cases = [
        (format!("{}{cancel}", empty("REQUEST")), None),
        (format!("{no_method}{}", empty("REQUEST")), None),
        (format!("{full}{cancel}"), Some(plain())),
    ];
    for (text, expected) in cases {
        assert_eq!(parse(&text), expected, "{text}");
    }
}

#[test]
fn an_end_naming_another_component_drops_an_event_not_yet_ended() {
    let full = object("REQUEST", &event_with(&[]));
    let mut stray = event_with(&[]);
    stray.insert(1, "END:VALARM".into());
    assert_eq!(parse(&object("REQUEST", &stray)), None, "inside the event");
    assert_eq!(parse(&format!("END:VEVENT\r\n{full}")), None, "before it");
    let after = full.replace("END:VCALENDAR", "END:VALARM\r\nEND:VCALENDAR");
    assert_eq!(parse(&after), Some(plain()), "after the event has ended");
}

#[test]
fn an_object_without_a_whole_event_is_refused() {
    let no_event = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n";
    assert_eq!(parse(no_event), None);
    let full = object("REQUEST", &event_with(&[]));
    assert!(parse(&full).is_some(), "the whole object is read");
    let cut = full.split("END:VEVENT").next().unwrap();
    assert_eq!(parse(cut), None, "an event that never ends");
    let outside = full.replace("BEGIN:VCALENDAR\r\n", "");
    assert_eq!(parse(&outside), None, "no calendar around it");
    let inner = "BEGIN:X-WRAPPER\r\nBEGIN:VEVENT\r\nUID:evil@example.com\r\nEND:VEVENT\r\n\
                 END:X-WRAPPER\r\nBEGIN:VEVENT\r\n";
    let nested = full.replacen("BEGIN:VEVENT\r\n", inner, 1);
    assert_eq!(parse(&nested), Some(plain()), "nested in another part");
    let before = "BEGIN:VEVENT\r\nUID:before@example.com\r\nEND:VEVENT\r\n";
    let lone = format!("{before}BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n");
    assert_eq!(parse(&lone), None, "an event before the calendar");
    let both = format!("{before}{full}");
    assert_eq!(parse(&both), Some(plain()), "and one in it");
}

/// Bytes from a fixed linear congruential sequence: the same garbage on every run.
fn garbage(seed: u64, len: usize) -> String {
    const PIECES: [&str; 14] = [
        "BEGIN:VEVENT\r\n",
        "END:VEVENT\r\n",
        "BEGIN:VCALENDAR\r\n",
        "METHOD:REQUEST\r\n",
        ";TZID=\"",
        ":mailto:",
        "\\",
        "\r\n ",
        "\r",
        "é",
        "\u{1b}",
        "\"",
        "DTSTART",
        "UID:",
    ];
    /// The multiplier of the 64-bit linear congruential generator.
    const MULTIPLIER: u64 = 6_364_136_223_846_793_005;
    /// The top five bits pick one of 32 choices: a piece, or (past the 14) one character.
    const PICK_SHIFT: u32 = 59;
    /// Middle bits choose that character.
    const CHAR_SHIFT: u32 = 40;
    /// The printable ASCII characters, from the space on.
    const PRINTABLE: u64 = 95;
    let mut state = seed;
    let mut out = String::new();
    while out.len() < len {
        state = state.wrapping_mul(MULTIPLIER).wrapping_add(1);
        let pick = usize::try_from(state >> PICK_SHIFT).unwrap();
        if let Some(piece) = PIECES.get(pick) {
            out.push_str(piece);
        } else {
            let offset = u8::try_from((state >> CHAR_SHIFT) % PRINTABLE).unwrap();
            out.push(char::from(b' ' + offset));
        }
    }
    out
}

#[test]
fn garbage_and_truncated_objects_never_panic() {
    for seed in 0..64 {
        let _ = parse(&garbage(seed, 4096));
    }
    let full = object(
        "REQUEST",
        &event_with(&["RECURRENCE-ID;TZID=\"Europe/London\":20251008T090000"]),
    );
    for (cut, _) in full.char_indices() {
        let _ = parse(&full[..cut]);
    }
}
