//! What `rail calendar notes` prints, from replies built here, in `America/Los_Angeles`, and how
//! its `--from` reads a day.

use color_eyre::eyre::eyre;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::ops::{DayNoteLine, EventNoteLine, NoteWhen, NotesReply, Untrusted};

use super::*;

/// A Monday.
const TODAY: &str = "2026-12-07";
const NOTES_TRUNCATED_LINE: &str = "(more notes than one answer holds; narrow --days)";

fn los_angeles() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

fn date(text: &str) -> Date {
    text.parse().unwrap()
}

/// `hour:minute` on `day` in Los Angeles, as a timed note's start.
fn at(day: &str, hour: i8, minute: i8) -> NoteWhen {
    let local = date(day).at(hour, minute, 0, 0);
    let starts_at = local.to_zoned_datetime(los_angeles()).unwrap();
    NoteWhen::Timed {
        starts_at: starts_at.timestamp().as_second(),
    }
}

fn all_day(day: &str) -> NoteWhen {
    NoteWhen::AllDay {
        start_date: day.into(),
    }
}

fn day_note(day: &str, first_line: &str, more: bool) -> DayNoteLine {
    DayNoteLine {
        day: day.into(),
        first_line: first_line.into(),
        more,
    }
}

/// Note `note_id` on the event `event_id` (none for a kept note) titled `summary`.
fn event_note(
    (note_id, event_id): (i64, Option<i64>),
    summary: &str,
    when: NoteWhen,
    first_line: &str,
) -> EventNoteLine {
    EventNoteLine {
        note_id,
        event_id,
        account: "work".into(),
        summary: Untrusted::new(summary.to_string()),
        when,
        first_line: first_line.into(),
        more: false,
    }
}

fn reply(days: Vec<DayNoteLine>, events: Vec<EventNoteLine>, truncated: bool) -> NotesReply {
    NotesReply {
        days,
        events,
        truncated,
    }
}

/// What `notes --from <from>` prints of `reply`.
fn lines_of(reply: &NotesReply, from: &str) -> Vec<String> {
    notes_lines(reply, date(from), &los_angeles()).unwrap()
}

#[test]
fn each_note_has_its_line_under_its_days_heading_the_days_note_first() {
    let (wed, thu) = ("2026-12-02", "2026-12-03");
    let events = vec![
        event_note((4, Some(810)), "Offsite", all_day(wed), "Packed."),
        event_note(
            (7, Some(812)),
            "Budget sync",
            at(wed, 8, 30),
            "Ask about Q4.",
        ),
        event_note((5, None), "Weekly sync", at(wed, 9, 0), "Kim is out."),
        event_note((6, Some(813)), "", all_day(thu), "Went well."),
    ];
    let days = vec![day_note(wed, "Bring the sheet.", false)];

    let lines = lines_of(&reply(days, events, false), "2026-11-30");

    assert_eq!(
        lines,
        [
            "Wed 2026-12-02",
            "  note         Bring the sheet.",
            "  all day      Offsite  Packed.  #810",
            "  08:30        Budget sync  Ask about Q4.  #812",
            "  09:00        Weekly sync (not in Rail now)  Kim is out.  k5",
            "Thu 2026-12-03",
            "  all day      (no title)  Went well.  #813",
        ]
    );
}

#[test]
fn a_note_on_an_event_that_began_before_from_is_under_from_with_its_weekday() {
    let events = vec![
        event_note((1, Some(810)), "Trip", all_day("2026-11-27"), "Passport."),
        event_note(
            (2, Some(811)),
            "Late call",
            at("2026-11-29", 23, 0),
            "Ran over.",
        ),
        event_note((3, None), "Standup", at("2026-11-30", 8, 30), "Short."),
    ];

    let lines = lines_of(&reply(Vec::new(), events, false), "2026-11-30");

    assert_eq!(
        lines,
        [
            "Mon 2026-11-30",
            "  all day      Trip  Passport.  #810",
            "  Sun 23:00    Late call  Ran over.  #811",
            "  08:30        Standup (not in Rail now)  Short.  k3",
        ]
    );
}

#[test]
fn a_summary_is_cut_at_40_and_a_first_line_at_50_after_escaping() {
    let summary = format!("\u{1b}{}", "x".repeat(60));
    let first = format!("\u{1b}{}", "y".repeat(60));
    let note = EventNoteLine {
        more: true,
        ..event_note((1, Some(812)), &summary, at("2026-11-30", 8, 30), &first)
    };

    let lines = lines_of(&reply(Vec::new(), vec![note], false), "2026-11-30");

    let summary = format!("\\u{{1b}}{}…", "x".repeat(40 - 7));
    let first = format!("\\u{{1b}}{}…", "y".repeat(50 - 7));
    assert_eq!(lines[1], format!("  08:30        {summary}  {first}  #812"));
    assert_eq!(lines[1].matches('…').count(), 2, "{}", lines[1]);
}

#[test]
fn more_adds_an_ellipsis_once_when_the_cut_has_not_said_so() {
    let cut = format!("{}…", "z".repeat(49));
    let cases = [
        ("Short", false, "Short".to_string()),
        ("Short", true, "Short …".to_string()),
        ("Wait…", true, "Wait… …".to_string()),
        (&"z".repeat(50), true, format!("{} …", "z".repeat(50))),
        (&"z".repeat(51), true, cut.clone()),
        (&"z".repeat(51), false, cut),
    ];

    for (line, more, shown) in cases {
        assert_eq!(first_line_text(line, more), shown, "{line:?} more={more}");
    }
    let days = vec![day_note("2026-11-30", "Bring the sheet.", true)];
    let lines = lines_of(&reply(days, Vec::new(), false), "2026-11-30");
    assert_eq!(lines[1], "  note         Bring the sheet. …");
}

/// 46 characters as written, 51 once the escape is spelled out: cut, so `more` adds nothing.
#[test]
fn a_cut_is_counted_after_escaping_so_it_adds_no_second_ellipsis() {
    let line = format!("\u{1b}{}", "a".repeat(45));

    let shown = first_line_text(&line, true);

    assert_eq!(shown, format!("\\u{{1b}}{}…", "a".repeat(43)));
    assert!(!shown.ends_with(" …"), "{shown}");
}

#[test]
fn an_event_notes_more_adds_the_ellipsis_after_a_line_not_cut() {
    let note = EventNoteLine {
        more: true,
        ..event_note(
            (1, Some(812)),
            "Budget sync",
            at("2026-11-30", 8, 30),
            "Ask about Q4.",
        )
    };

    let lines = lines_of(&reply(Vec::new(), vec![note], false), "2026-11-30");

    assert_eq!(
        lines,
        [
            "Mon 2026-11-30",
            "  08:30        Budget sync  Ask about Q4. …  #812"
        ]
    );
}

#[test]
fn no_notes_give_no_lines_and_the_sentence_names_the_first_and_last_day() {
    let none = reply(Vec::new(), Vec::new(), false);

    let lines = lines_of(&none, "2026-10-08");
    let sentence = no_notes_line(date("2026-10-08"), date("2026-12-07")).unwrap();

    assert_eq!(lines, Vec::<String>::new());
    assert_eq!(sentence, "No notes from Thu 2026-10-08 to Sun 2026-12-06.");
    let error = no_notes_line(Date::MIN, Date::MIN).unwrap_err();
    assert!(error.to_string().contains(OUT_OF_RANGE), "{error}");
}

#[test]
fn one_note_gives_its_lines_and_no_sentence() {
    let one = reply(
        vec![day_note("2026-10-08", "Plan.", false)],
        Vec::new(),
        false,
    );

    let lines = lines_of(&one, "2026-10-08");

    assert_eq!(lines, ["Thu 2026-10-08", "  note         Plan."]);
}

#[test]
fn a_truncated_reply_ends_with_the_line_that_says_to_narrow_the_days() {
    let days = vec![day_note("2026-11-30", "Plan.", false)];

    let cut = lines_of(&reply(days, Vec::new(), true), "2026-11-30");
    let nothing_kept = lines_of(&reply(Vec::new(), Vec::new(), true), "2026-11-30");

    assert_eq!(
        cut,
        [
            "Mon 2026-11-30",
            "  note         Plan.",
            NOTES_TRUNCATED_LINE
        ]
    );
    assert_eq!(nothing_kept, [NOTES_TRUNCATED_LINE]);
}

#[test]
fn a_day_or_time_rail_cannot_read_is_an_error() {
    let zone = los_angeles();
    let event = |when| {
        reply(
            Vec::new(),
            vec![event_note((1, None), "x", when, "y")],
            false,
        )
    };
    let replies = [
        event(NoteWhen::Timed {
            starts_at: i64::MAX,
        }),
        event(all_day("30/11/2026")),
        reply(vec![day_note("2026-13-01", "y", false)], Vec::new(), false),
    ];

    for unreadable in replies {
        let error = notes_lines(&unreadable, date("2026-11-30"), &zone).unwrap_err();
        assert_eq!(error.to_string(), UNREADABLE_TIME);
    }
}

/// The escapes take 23 characters (`\u{1b}`, `[2J`, `Room`, `\u{202e}`, ` 4`), so 26 of the
/// 40 `x` fit before the `…` at 50, and the cut leaves no room for ` …`.
#[test]
fn agendas_note_line_is_escaped_and_cut_at_50_with_one_ellipsis() {
    let first = format!("\u{1b}[2JRoom\u{202e} 4{}", "x".repeat(40));
    let days = vec![day_note("2026-11-30", &first, true)];

    let notes = AgendaNotes::of(&reply(days, Vec::new(), false)).unwrap();
    let line = notes.day_line(date("2026-11-30")).unwrap();

    let shown = format!("\\u{{1b}}[2JRoom\\u{{202e}} 4{}…", "x".repeat(26));
    assert_eq!(line, format!("  note: {shown}"));
    assert_eq!(line.matches('…').count(), 1, "{line}");
    assert!(!line.ends_with(" …"), "{line}");
}

#[test]
fn agenda_notes_of_an_unreadable_day_fails_in_unreadable_times_words() {
    let days = vec![day_note("2026-13-01", "y", false)];

    let Err(error) = AgendaNotes::of(&reply(days, Vec::new(), false)) else {
        panic!("an unreadable day was read");
    };

    assert_eq!(error.to_string(), UNREADABLE_TIME);
}

#[test]
fn from_takes_a_day_as_the_go_to_prompt_does_and_defaults_to_30_days_ago() {
    let from = |text: Option<&str>| from_day(text, || Ok(date(TODAY))).unwrap();

    assert_eq!(from(Some("2026-12-02")), date("2026-12-02"));
    assert_eq!(from(Some("Fri")), date("2026-12-11"));
    assert_eq!(from(Some("dec 2")), date("2027-12-02"), "the next one");
    assert_eq!(from(None), date("2026-11-07"));
}

#[test]
fn from_refuses_an_event_a_note_or_anything_else_in_its_words() {
    for (text, words) in [
        ("812", "not a day: 812"),
        ("k5", "not a day: k5"),
        ("nope\u{1b}", "not a day: nope\\u{1b}"),
    ] {
        let error = from_day(Some(text), || Ok(date(TODAY))).unwrap_err();
        assert_eq!(error.to_string(), words);
    }
    let no_zone = from_day(Some("fri"), || Err(eyre!("set TZ"))).unwrap_err();
    assert_eq!(no_zone.to_string(), "set TZ");
}

/// The commands page names `rail calendar notes`.
#[test]
fn the_commands_page_names_notes() {
    let docs = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/commands.md"
    ))
    .expect("docs/commands.md at the workspace root");
    let named = "`rail calendar notes";
    assert!(docs.contains(named), "docs/commands.md lacks {named}`");
}
