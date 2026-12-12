//! The event file Rail writes and reads back: untouched saves of stored events, the file's
//! headers by mode, its form rules, and a failed change opened again.

use jiff::civil::{self, date, time};
use rail_core::calendar::event_rules::{
    LINK_KEPT, MIXED_TIMES, NO_REPEAT_CHANGE, NO_TITLE, SERIES_TIMES,
};
use rail_core::calendar::model::{EventStatus, Response, Role};
use rail_core::config::AccountKind;
use rail_core::ops::{
    AttendeeInfo, EventChanges, EventDetail, EventSummary, EventTimes, EventWhen, Guest,
    MeetingKind, Organizer, Repeat, RepeatEnd, RepeatEvery, RoleChange, TextChange, TimesChange,
};

use super::changes::{changes, draft, reopen};
use super::values::{NO, REPEAT_WORDS};
use super::{
    FileContext, FileError, FileMode, FileTime, HEADERS, Outcome, ParsedFile, UNCHANGED, parse,
    render,
};

pub(super) const ZONE: &str = "America/Los_Angeles";
/// The page that explains the event file.
const DOCS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/calendar.md");
const DOCS_HEADING: &str = "\n## Writing an event\n";
pub(super) const OWN: &str = "me@example.com";
/// A stored guest's address that mail would refuse.
pub(super) const X500: &str = "/o=exchangelabs/ou=x/cn=recipients/cn=a1b2";
const ROOM: &str = "room4@resource.example.com";

pub(super) fn ctx(mode: FileMode) -> FileContext {
    FileContext {
        mode,
        zone: ZONE.into(),
        own_address: OWN.into(),
        offer_meeting: true,
        provider: AccountKind::Gmail,
    }
}

/// Unix seconds of the wall time `wall` (`"2025-10-08T08:30:30"`) in `ZONE`.
pub(super) fn at(wall: &str) -> i64 {
    wall.parse::<civil::DateTime>()
        .expect("wall time")
        .in_tz(ZONE)
        .expect("zone")
        .timestamp()
        .as_second()
}

pub(super) fn timed(start: &str, end: &str) -> EventWhen {
    EventWhen::Timed {
        starts_at: at(start),
        ends_at: at(end),
        time_zone: Some(ZONE.into()),
    }
}

pub(super) fn all_day(start: &str, end_excl: &str) -> EventWhen {
    EventWhen::AllDay {
        start_date: start.into(),
        end_date: end_excl.into(),
    }
}

pub(super) fn guest(address: &str, name: Option<&str>, role: Role) -> AttendeeInfo {
    AttendeeInfo {
        address: address.into(),
        name: name.map(Into::into),
        role,
        response: Response::NeedsAction,
    }
}

/// An event the account organizes, in Room 4, with the account, two guests and a room.
pub(super) fn event(summary: &str, when: EventWhen) -> EventDetail {
    EventDetail {
        event: EventSummary {
            id: 812,
            calendar_id: 1,
            summary: summary.into(),
            location: Some("Room 4".into()),
            when,
            status: EventStatus::Confirmed,
            my_response: Response::Organizer,
            organizer: Some(Organizer {
                address: OWN.into(),
                name: None,
            }),
            join_url: None,
            recurring: false,
            write: None,
        },
        body: Some("Agenda in the doc.".into()),
        body_cut: false,
        attendees: vec![
            guest(OWN, Some("Me"), Role::Required),
            guest("sam@example.com", None, Role::Required),
            guest("dana@example.com", Some("Dana Reyes"), Role::Required),
            guest(ROOM, Some("Room 4"), Role::Resource),
        ],
        attendees_left_out: 0,
        etag: Some("e1".into()),
    }
}

/// The budget sync from 08:30:30 to 09:00 on 2025-10-08.
pub(super) fn budget() -> EventDetail {
    event(
        "Budget sync",
        timed("2025-10-08T08:30:30", "2025-10-08T09:00"),
    )
}

/// A stored event with an empty title, times with seconds, a description with CRLF line ends
/// and a final newline, and 201 guests: one named, one whose name holds a comma, one whose
/// address mail refuses. The account itself and a room are on it too.
pub(super) fn stored() -> EventDetail {
    let mut shown = event("", timed("2025-10-08T08:30:30", "2025-10-08T09:00:00"));
    shown.body = Some("Agenda\r\nNotes\r\n".into());
    shown.attendees = vec![
        guest(OWN, Some("Me"), Role::Required),
        guest("dana@example.com", Some("Dana Reyes"), Role::Required),
        guest("sam@example.com", Some("Reyes, Sam"), Role::Optional),
        guest(X500, None, Role::Required),
        guest(ROOM, Some("Room 4"), Role::Resource),
    ];
    shown.attendees.extend((1..=198).map(|n| {
        let role = if n % 2 == 0 {
            Role::Optional
        } else {
            Role::Required
        };
        guest(&format!("guest{n}@example.com"), None, role)
    }));
    shown
}

/// `text` read for `ctx`, which must succeed.
pub(super) fn parsed(text: &str, ctx: &FileContext, has_link: bool) -> ParsedFile {
    match parse(text, ctx, has_link) {
        Ok(file) => file,
        Err(error) => panic!("the file should read: {error:?}"),
    }
}

/// What `saved` changes in the file of `shown`, which must be a change.
pub(super) fn changed(shown: &EventDetail, saved: &str, ctx: &FileContext) -> EventChanges {
    match changes(shown, saved, ctx) {
        Ok(Outcome::Changed(changes)) => *changes,
        other => panic!("expected a change, got {other:?}"),
    }
}

pub(super) fn line_error(line: usize, message: &str) -> FileError {
    FileError {
        line: Some(line),
        message: message.into(),
    }
}

pub(super) fn value_error(message: &str) -> FileError {
    FileError {
        line: None,
        message: message.into(),
    }
}

#[test]
fn an_untouched_save_of_a_stored_event_changes_nothing() {
    let mut long = budget();
    long.event.summary = "x".repeat(1_025).into();
    let mut two_lines = budget();
    two_lines.event.summary = "Budget\nsync".into();
    let mut whole_days = stored();
    whole_days.event.when = all_day("2025-10-08", "2025-10-10");
    for shown in [stored(), whole_days, long, two_lines] {
        for mode in [FileMode::EditOne, FileMode::EditSeries] {
            let ctx = ctx(mode);
            let file = render(&shown, &ctx);
            assert_eq!(
                changes(&shown, &file, &ctx),
                Ok(Outcome::Unchanged),
                "{file}"
            );
        }
    }
    assert_eq!(UNCHANGED, "No changes, so nothing was saved.");
}

#[test]
fn the_file_writes_each_header_in_order_without_the_room_or_the_account() {
    let file = render(&budget(), &ctx(FileMode::EditOne));
    assert_eq!(
        file,
        "Title: Budget sync\nStart: 2025-10-08 08:30\nEnd: 2025-10-08 09:00\nWhere: Room 4\n\
         Guests: sam@example.com, Dana Reyes <dana@example.com>\nOptional:\nMeeting: no\n\n\
         Agenda in the doc."
    );
}

#[test]
fn a_series_file_has_no_times_and_a_meeting_line_only_when_one_can_be_added() {
    let series = render(&budget(), &ctx(FileMode::EditSeries));
    assert_eq!(
        series,
        "Title: Budget sync\nWhere: Room 4\n\
         Guests: sam@example.com, Dana Reyes <dana@example.com>\nOptional:\nMeeting: no\n\n\
         Agenda in the doc."
    );
    let no_meetings = FileContext {
        offer_meeting: false,
        ..ctx(FileMode::EditOne)
    };
    assert!(!render(&budget(), &no_meetings).contains("Meeting"));
    let mut linked = budget();
    linked.event.join_url = Some("https://meet.example.com/abc".into());
    assert!(!render(&linked, &ctx(FileMode::EditOne)).contains("Meeting"));
    assert!(!render(&budget(), &ctx(FileMode::EditOne)).contains("Repeat"));
}

#[test]
fn an_all_day_event_is_written_with_its_last_day_and_nothing_after_the_blank_line_when_bare() {
    let mut shown = event("Offsite", all_day("2025-10-08", "2025-10-10"));
    shown.body = None;
    shown.event.location = None;
    shown.attendees = vec![guest("lee@example.com", Some("Lee"), Role::Optional)];
    assert_eq!(
        render(&shown, &ctx(FileMode::EditOne)),
        "Title: Offsite\nStart: 2025-10-08\nEnd: 2025-10-09\nWhere:\nGuests:\n\
         Optional: Lee <lee@example.com>\nMeeting: no\n\n"
    );
}

#[test]
fn names_and_text_are_written_on_one_line_and_names_are_quoted_when_they_must_be() {
    let mut shown = budget();
    shown.event.summary = "Budget\tsync\r\n".into();
    shown.event.location = Some("Room\n4".into());
    shown.body = Some("one\r\ntwo\r\n".into());
    shown.attendees = vec![
        guest("a@example.com", Some("Reyes, Dana"), Role::Required),
        guest("b@example.com", Some("Dana \"DR\" Reyes"), Role::Required),
        guest("c@example.com", Some("A <b> \\ c"), Role::Required),
        guest("d@example.com", Some("Line\nbreak"), Role::Required),
        guest("e@example.com", Some("Back\\slash"), Role::Required),
    ];
    let file = render(&shown, &ctx(FileMode::EditOne));
    assert!(file.starts_with("Title: Budget sync  \n"), "{file}");
    assert!(file.contains("\nWhere: Room 4\n"), "{file}");
    assert!(
        file.contains(
            "\nGuests: \"Reyes, Dana\" <a@example.com>, \"Dana \\\"DR\\\" Reyes\" <b@example.com>, \
             \"A <b> \\\\ c\" <c@example.com>, Line break <d@example.com>, \
             Back\\slash <e@example.com>\n"
        ),
        "{file}"
    );
    assert!(file.ends_with("\n\none\ntwo\n"), "{file}");
}

#[test]
fn crlf_and_continuation_lines_are_read_as_mail_reads_them() {
    let text = "Title: Budget\r\n  sync\r\nwhere: Room 4\r\n\r\nLine one\r\nLine two\r\n\r\n";
    let file = parsed(text, &ctx(FileMode::EditOne), false);
    assert_eq!(file.title.as_deref(), Some("Budget sync"));
    assert_eq!(file.place.as_deref(), Some("Room 4"));
    assert_eq!(file.description, "Line one\nLine two");
    assert_eq!(file.start, None);
    assert_eq!(file.guests, None);
}

#[test]
fn a_create_file_is_read_in_its_own_forms() {
    let text = "Title: Budget sync\nStart: 2025-10-08 08:30\nEnd: 2025-10-08 09:00\n\
                Where: Room 4\nGuests: sam@example.com, \"Reyes, Dana\" <dana@example.com>\n\
                Optional: lee@example.com\nMeeting: MEET\nRepeat: weekly\n\nAgenda.\n";
    let file = parsed(text, &ctx(FileMode::Create), false);
    let start = FileTime::At(date(2025, 10, 8), time(8, 30, 0, 0));
    assert_eq!(file.start, Some(start));
    assert_eq!(start.to_string(), "2025-10-08 08:30");
    assert_eq!(
        file.guests,
        Some(vec![
            "sam@example.com".to_string(),
            "\"Reyes, Dana\" <dana@example.com>".to_string(),
        ])
    );
    assert_eq!(file.optional, Some(vec!["lee@example.com".to_string()]));
    assert_eq!(file.meeting, Some(rail_core::ops::MeetingKind::Meet));
    assert!(file.repeat.is_some());
    assert_eq!(file.description, "Agenda.");
    let empty = parsed(
        "Start: 2025-10-08\nEnd: 2025-10-09\nMeeting:\nRepeat:\n",
        &ctx(FileMode::Create),
        false,
    );
    assert_eq!((empty.title, empty.place, empty.guests), (None, None, None));
    assert_eq!((empty.meeting, empty.repeat.is_none()), (None, true));
    assert_eq!(empty.end, Some(FileTime::Day(date(2025, 10, 9))));
}

#[test]
fn a_line_that_is_no_header_or_an_unknown_header_is_refused_with_its_line() {
    let edit = ctx(FileMode::EditOne);
    let refusal = |text: &str| parse(text, &edit, false).err();
    assert_eq!(
        refusal("Title: x\nZone: UTC\n\n"),
        Some(line_error(2, "unknown header \"Zone\""))
    );
    assert_eq!(
        refusal(" sync\nTitle: x\n"),
        Some(line_error(
            1,
            "a continuation line with no header before it"
        ))
    );
    assert_eq!(
        refusal("Title: x\nno colon here\n"),
        Some(line_error(2, "expected \"Name: value\""))
    );
}

#[test]
fn a_header_given_twice_is_refused_on_its_second_line() {
    let refusal = parse(
        "Title: a\nWhere: b\ntitle: c\n",
        &ctx(FileMode::EditOne),
        false,
    );
    assert_eq!(
        refusal.err(),
        Some(line_error(3, "Title is given twice; keep one."))
    );
}

#[test]
fn each_header_outside_its_mode_is_refused_with_its_words() {
    let series = ctx(FileMode::EditSeries);
    let one = ctx(FileMode::EditOne);
    let cases = [
        (
            &series,
            false,
            "Title: x\nStart: 2025-10-08 08:30\n",
            SERIES_TIMES,
        ),
        (
            &series,
            false,
            "Title: x\nEnd: 2025-10-08 09:00\n",
            SERIES_TIMES,
        ),
        (&one, false, "Title: x\nRepeat: no\n", NO_REPEAT_CHANGE),
        (
            &series,
            false,
            "Title: x\nRepeat: weekly\n",
            NO_REPEAT_CHANGE,
        ),
        (&one, true, "Title: x\nMeeting: no\n", LINK_KEPT),
        (&series, true, "Title: x\nMeeting: meet\n", LINK_KEPT),
    ];
    for (ctx, has_link, text, words) in cases {
        assert_eq!(
            parse(text, ctx, has_link).err(),
            Some(line_error(2, words)),
            "{text}"
        );
    }
    let accepted = "Title: x\nStart: 2025-10-08\nEnd: 2025-10-08\nMeeting: teams\nRepeat: daily\n";
    assert!(parse(accepted, &ctx(FileMode::Create), false).is_ok());
    assert!(parse("Meeting: meet\n", &one, false).is_ok());
}

#[test]
fn a_header_written_in_the_wrong_form_is_refused_with_its_line_and_its_words() {
    let start =
        "Start is not a date and time written YYYY-MM-DD HH:MM, or a date written YYYY-MM-DD.";
    let end = "End is not a date and time written YYYY-MM-DD HH:MM, or a date written YYYY-MM-DD.";
    let meeting = "Meeting is no, meet or teams.";
    let repeat = "Repeat is no, daily, weekdays, weekly, every 2 weeks, monthly or yearly, \
                  optionally followed by until YYYY-MM-DD or N times.";
    let cases = [
        ("Start: tomorrow\n", start),
        ("Start: 2025-02-30\n", start),
        ("Start: 2025-10-08 24:00\n", start),
        ("Start: 2025-10-08 8:30\n", start),
        ("Start:\n", start),
        ("End: 2025-10-08 09:00 PST\n", end),
        ("Meeting: zoom\n", meeting),
        ("Repeat: fortnightly\n", repeat),
        ("Repeat: weekly until 2025-13-01\n", repeat),
        ("Repeat: weekly 3\n", repeat),
        ("Repeat: no until 2025-12-01\n", repeat),
    ];
    for (text, words) in cases {
        let file = format!("Title: x\n{text}");
        let refusal = parse(&file, &ctx(FileMode::Create), false).err();
        assert_eq!(refusal, Some(line_error(2, words)), "{text}");
    }
}

#[test]
fn a_create_needs_a_start_and_an_end_of_one_form() {
    let create = ctx(FileMode::Create);
    let needs = value_error("An event needs a Start and an End.");
    for text in [
        "Title: x\n",
        "Title: x\nStart: 2025-10-08\n",
        "End: 2025-10-08\n",
    ] {
        assert_eq!(
            parse(text, &create, false).err(),
            Some(needs.clone()),
            "{text}"
        );
    }
    let mixed = "Title: x\nStart: 2025-10-08\nEnd: 2025-10-08 09:00\n";
    assert_eq!(
        parse(mixed, &create, false).err(),
        Some(value_error(MIXED_TIMES))
    );
    let edit = ctx(FileMode::EditOne);
    assert_eq!(
        parse(mixed, &edit, false).err(),
        Some(value_error(MIXED_TIMES))
    );
    assert!(parse("Title: x\n", &edit, false).is_ok());
}

#[test]
fn a_failed_change_opened_again_keeps_what_changed_on_the_event_since() {
    let one = ctx(FileMode::EditOne);
    let retitled =
        render(&budget(), &one).replacen("Title: Budget sync", "Title: Budget review", 1);
    let failed = changed(&budget(), &retitled, &one);
    let mut fresh = budget();
    fresh.event.location = Some("Room 9".into());
    let reopened = reopen(&fresh, &failed, &one);
    let mut expected = fresh.clone();
    expected.event.summary = "Budget review".into();
    assert_eq!(reopened, render(&expected, &one));
    let title = TextChange {
        before: "Budget sync".into(),
        after: "Budget review".into(),
    };
    let only_title = EventChanges {
        title: Some(title),
        ..EventChanges::default()
    };
    assert_eq!(changed(&fresh, &reopened, &one), only_title);
}

/// A failed change to `budget()`'s place, times, description, guests and meeting.
fn failed_change() -> EventChanges {
    let lee = Guest {
        address: "lee@example.com".into(),
        name: Some("Lee".into()),
        role: Role::Optional,
    };
    EventChanges {
        place: Some(TextChange {
            before: "Room 4".into(),
            after: String::new(),
        }),
        times: Some(TimesChange {
            before: EventTimes::from(&budget().event.when),
            after: EventTimes::Timed {
                starts_at: at("2025-10-08T10:00"),
                ends_at: at("2025-10-08T11:00"),
            },
        }),
        description: Some(TextChange {
            before: "Agenda in the doc.".into(),
            after: "Agenda moved.".into(),
        }),
        added: vec![
            lee,
            Guest {
                address: "kim@example.com".into(),
                name: None,
                role: Role::Optional,
            },
        ],
        removed: vec!["sam@example.com".into()],
        role_changed: vec![RoleChange {
            address: "DANA@example.com".into(),
            role: Role::Optional,
        }],
        meeting: Some(MeetingKind::Meet),
        ..EventChanges::default()
    }
}

#[test]
fn each_failed_value_is_written_over_the_guests_and_fields_the_event_has_now() {
    let one = ctx(FileMode::EditOne);
    let mut fresh = budget();
    fresh
        .attendees
        .push(guest("kim@example.com", None, Role::Required));
    let reopened = reopen(&fresh, &failed_change(), &one);
    let expected = "Title: Budget sync\nStart: 2025-10-08 10:00\nEnd: 2025-10-08 11:00\nWhere:\n\
                    Guests:\nOptional: Dana Reyes <dana@example.com>, kim@example.com, \
                    Lee <lee@example.com>\nMeeting: meet\n\nAgenda moved.";
    assert_eq!(reopened, expected);
    let moved = |address: &str| RoleChange {
        address: address.into(),
        role: Role::Optional,
    };
    let again = EventChanges {
        times: Some(TimesChange {
            before: EventTimes::from(&fresh.event.when),
            ..failed_change().times.expect("times")
        }),
        added: failed_change().added.into_iter().take(1).collect(),
        role_changed: vec![moved("dana@example.com"), moved("kim@example.com")],
        ..failed_change()
    };
    assert_eq!(changed(&fresh, &reopened, &one), again);
    let mut linked = fresh;
    linked.event.join_url = Some("https://meet.example.com/abc".into());
    let file = reopen(&linked, &failed_change(), &one);
    assert!(!file.contains("Meeting:"), "{file}");
}

#[test]
fn a_create_file_gives_its_new_event_without_the_account() {
    let create = ctx(FileMode::Create);
    let text = "Title: Planning\nStart: 2025-10-08 10:00\nEnd: 2025-10-08 11:00\nWhere: Room 2\n\
                Guests: Me <ME@example.com>, sam@example.com\n\
                Optional: \"Reyes, Dana\" <dana@example.com>\nMeeting: meet\n\
                Repeat: weekly 4 times\n\nBring notes.\n";
    let made = draft(text, &create).expect("a new event");
    let fields = (
        made.title.as_str(),
        made.place.as_str(),
        made.description.as_str(),
    );
    assert_eq!(fields, ("Planning", "Room 2", "Bring notes."));
    let times = EventTimes::Timed {
        starts_at: at("2025-10-08T10:00"),
        ends_at: at("2025-10-08T11:00"),
    };
    assert_eq!(made.times, times);
    let guests: Vec<_> = (made.guests.iter())
        .map(|guest| (guest.address.as_str(), guest.name.as_deref(), guest.role))
        .collect();
    let expected = [
        ("sam@example.com", None, Role::Required),
        ("dana@example.com", Some("Reyes, Dana"), Role::Optional),
    ];
    assert_eq!(guests, expected);
    let repeat = Repeat {
        every: RepeatEvery::Weekly,
        end: RepeatEnd::Times { count: 4 },
    };
    assert_eq!(
        (made.meeting, made.repeat),
        (Some(MeetingKind::Meet), Some(repeat))
    );
}

#[test]
fn a_create_file_of_a_title_and_days_gives_an_event_with_nothing_else() {
    let create = ctx(FileMode::Create);
    let bare = draft(
        "Title: Offsite\nStart: 2025-10-08\nEnd: 2025-10-09\n",
        &create,
    );
    let bare = bare.expect("a new event");
    let days = EventTimes::AllDay {
        start_date: "2025-10-08".into(),
        end_date: "2025-10-10".into(),
    };
    assert_eq!(bare.times, days);
    assert!(bare.place.is_empty() && bare.description.is_empty() && bare.guests.is_empty());
    assert_eq!((bare.meeting, bare.repeat), (None, None));
    let untitled = draft("Start: 2025-10-08\nEnd: 2025-10-08\n", &create).err();
    assert_eq!(untitled, Some(value_error(NO_TITLE)));
}

#[test]
fn the_calendar_docs_show_each_header_and_each_repeat_word_of_the_file() {
    let docs = std::fs::read_to_string(DOCS).expect("docs/calendar.md at the workspace root");
    let contents = "- [Writing an event](#writing-an-event)\n";
    let line = contents.trim_end();
    assert!(docs.contains(contents), "the contents lack `{line}`");
    let Some(start) = docs.find(DOCS_HEADING) else {
        panic!("docs/calendar.md lacks its \"Writing an event\" section");
    };
    let rest = &docs[start + DOCS_HEADING.len()..];
    let section = rest.find("\n## ").map_or(rest, |end| &rest[..end]);
    for header in HEADERS {
        let line = format!("\n{}:", header.name());
        assert!(section.contains(&line), "the section lacks `{line}`");
    }
    for (word, _) in REPEAT_WORDS {
        let quoted = format!("`{word}`");
        assert!(section.contains(&quoted), "the section lacks {quoted}");
    }
    let repeat = (section.split("\n- "))
        .find(|bullet| bullet.starts_with("**Repeat**"))
        .expect("the section has a Repeat bullet");
    let no = format!("`{NO}`");
    assert!(repeat.contains(&no), "the Repeat bullet lacks {no}");
}
