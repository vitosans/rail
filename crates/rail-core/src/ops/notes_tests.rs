//! Notes as the operations show them: the text rules both front ends share, the checks that
//! need no store, each request and answer on the wire, and no `Debug` of a note's text.

use std::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::notes::{NOT_SENT_YET, digest, no_note, normalize, note_line, note_text};
use super::{
    CalendarEventsRequest, CalendarNoteRequest, CalendarNotesRequest, DayNoteLine, ErrorCode,
    EventNoteLine, MAX_LINE_CHARS, MAX_NOTE_BYTES, NOTE_LINE_CHARS, NOTE_TOO_LARGE, NoteBase,
    NoteBody, NoteReply, NoteSetOutcome, NoteSetReply, NoteSetRequest, NoteTarget, NoteWhen,
    NotesReply, OpError, Untrusted,
};
use crate::daemon::MAX_FRAME_BYTES;

/// The text no `Debug` may show.
const SECRET: &str = "PRIVATE-NOTE-TEXT";
/// SHA-256 of "abc" (FIPS 180-2, appendix B.1).
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
/// SHA-256 of no bytes.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const LOS_ANGELES: &str = "America/Los_Angeles";
const NOT_A_DAY: &str = "the day is not a date written YYYY-MM-DD";
const DAY: &str = "2026-12-02";

fn day(day: &str) -> NoteTarget {
    NoteTarget::Day { day: day.into() }
}

/// An event note read whole, its title `summary`.
fn body(text: &str, summary: &str) -> NoteBody {
    NoteBody {
        text: text.into(),
        digest: digest(text),
        updated_at: 7,
        note_id: Some(5),
        summary: Some(Untrusted::new(summary.into())),
    }
}

fn answer(outcome: NoteSetOutcome) -> NoteSetReply {
    NoteSetReply { outcome }
}

fn stale(current: Option<NoteBody>) -> NoteSetReply {
    answer(NoteSetOutcome::Stale { current })
}

fn refusal(error: &OpError) -> (ErrorCode, &str) {
    (error.code, error.message.as_str())
}

/// `value` is `expected` on the wire, and `expected` reads back as `value`.
fn wire<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, expected: &Value) {
    assert_eq!(&serde_json::to_value(value).unwrap(), expected);
    let read: T = serde_json::from_value(expected.clone()).unwrap();
    assert_eq!(&read, value);
}

fn reads<T: DeserializeOwned>(value: Value) -> bool {
    serde_json::from_value::<T>(value).is_ok()
}

#[test]
fn normalize_drops_one_byte_order_mark_and_ends_every_line_with_a_line_feed() {
    let crlf_and_cr = "\u{feff}Agenda\r\nfirst\rsecond\r\r\nthird";
    assert_eq!(normalize(crlf_and_cr), "Agenda\nfirst\nsecond\n\nthird");
    assert_eq!(normalize("\u{feff}\u{feff}x"), "\u{feff}x", "only one mark");
    assert_eq!(normalize("x\u{feff}"), "x\u{feff}", "only a leading one");
}

#[test]
fn normalize_trims_the_end_and_keeps_leading_spaces_and_blank_lines_inside() {
    let padded = "  indented\n\n\nafter a gap\n\n \t\r\n";
    assert_eq!(normalize(padded), "  indented\n\n\nafter a gap");
    assert_eq!(normalize(" \r\n\t\n"), "");
    assert_eq!(normalize(""), "");
}

#[test]
fn digest_is_the_lowercase_hex_sha256_of_the_text() {
    assert_eq!(digest("abc"), ABC_SHA256);
    assert_eq!(digest(""), EMPTY_SHA256);
    assert_eq!(digest("é").len(), 64);
}

#[test]
fn note_line_skips_blank_lines_and_trims_the_first_one() {
    let expected = ("Bring the sheet.".to_string(), false);
    assert_eq!(note_line("\n  \t\n  Bring the sheet.  \n"), expected);
    assert_eq!(note_line(""), (String::new(), false));
    assert_eq!(note_line(" \n\t"), (String::new(), false));
}

#[test]
fn note_line_cuts_at_its_limit_and_says_more_when_cut_or_followed() {
    let exact = "é".repeat(NOTE_LINE_CHARS);
    assert_eq!(note_line(&exact), (exact.clone(), false));
    let long = format!("{exact}z");
    assert_eq!(note_line(&long), (exact, true), "cut, with no ellipsis");
    assert_eq!(note_line("first\n\n  \nsecond"), ("first".into(), true));
    assert_eq!(note_line("first\n\n  \n "), ("first".into(), false));
}

#[test]
fn a_note_is_at_most_64_kib_after_normalize() {
    assert_eq!(NOTE_TOO_LARGE, "A note is at most 64 KiB.");
    let too_large = (ErrorCode::InvalidInput, NOTE_TOO_LARGE);
    let full = "a".repeat(MAX_NOTE_BYTES);
    assert_eq!(note_text(&full).unwrap(), full);
    let over = note_text(&format!("{full}b")).unwrap_err();
    assert_eq!(refusal(&over), too_large);
    let padded = format!("\u{feff}{full}\r\n  \n\t");
    assert_eq!(note_text(&padded).unwrap(), full, "normalize first");
    let wide = "é".repeat(MAX_NOTE_BYTES / 2);
    assert_eq!(note_text(&wide).unwrap(), wide);
    let wider = note_text(&format!("{wide}é")).unwrap_err();
    assert_eq!(refusal(&wider), too_large, "bytes count, not characters");
}

/// Control characters are the worst case on the wire: JSON writes each as six bytes.
#[test]
fn the_largest_note_of_control_characters_fits_a_frame_each_way() {
    let worst = "\u{1}".repeat(MAX_NOTE_BYTES);
    assert_eq!(note_text(&worst).unwrap(), worst, "they are not trimmed");
    let base = NoteBase::Digest {
        digest: digest(&worst),
    };
    let request = NoteSetRequest {
        target: day(DAY),
        text: worst.clone(),
        base,
    };
    let read = body(&worst, &"\u{1}".repeat(MAX_LINE_CHARS));
    let encoded = [
        serde_json::to_vec(&request).unwrap(),
        serde_json::to_vec(&stale(Some(read.clone()))).unwrap(),
        serde_json::to_vec(&NoteReply { note: Some(read) }).unwrap(),
    ];
    for bytes in encoded.map(|encoded| encoded.len()) {
        assert!(bytes > 6 * MAX_NOTE_BYTES, "{bytes}");
        assert!(bytes < MAX_FRAME_BYTES, "{bytes}");
    }
}

#[test]
fn a_day_is_written_yyyy_mm_dd_in_the_years_1_to_9999() {
    let expected = (ErrorCode::InvalidInput, NOT_A_DAY);
    let refused = [
        ["2026-2-3", "0000-01-01", "10000-01-01"],
        ["2026-02-30", " 2026-12-02", ""],
    ];
    for text in refused.concat() {
        let error = day(text).checked().unwrap_err();
        assert_eq!(refusal(&error), expected, "{text:?}");
    }
    for text in ["0001-01-01", "9999-12-31", DAY] {
        assert!(day(text).checked().is_ok(), "{text}");
    }
}

#[test]
fn an_event_not_sent_yet_is_refused_and_other_ids_go_on_to_the_daemon() {
    let words = "This event is not sent yet, so it cannot have a note.";
    assert_eq!(NOT_SENT_YET, words);
    let error = NoteTarget::Event { id: -3 }.checked().unwrap_err();
    assert_eq!(refusal(&error), (ErrorCode::InvalidInput, words));
    for id in [0, 812] {
        assert!(NoteTarget::Event { id }.checked().is_ok(), "{id}");
    }
    assert!(NoteTarget::Note { id: 5 }.checked().is_ok());
    assert_eq!(refusal(&no_note(5)), (ErrorCode::NotFound, "no note k5"));
}

/// The days from `from` up to `to` in `zone`, as `calendar.events` takes them.
fn events_span(from: &str, to: &str, zone: &str) -> CalendarEventsRequest {
    CalendarEventsRequest {
        from: from.into(),
        to: to.into(),
        time_zone: zone.into(),
        account: None,
        calendars: None,
    }
}

#[test]
fn a_notes_span_is_checked_as_an_events_span_in_the_same_words() {
    let spans = [
        events_span("2026-11-31", "2026-12-01", LOS_ANGELES),
        events_span("2026-12-01", "2026-12-01", LOS_ANGELES),
        events_span("2026-01-01", "2027-02-06", LOS_ANGELES),
        events_span("2026-11-02", "2026-11-03", "Mars/Olympus_Mons"),
        events_span("2026-01-01", "2027-02-05", LOS_ANGELES),
        events_span("2026-11-02", "2026-11-03", LOS_ANGELES),
    ];
    let mut passed = 0;
    for events in &spans {
        let notes = CalendarNotesRequest {
            from: events.from.clone(),
            to: events.to.clone(),
            time_zone: events.time_zone.clone(),
        };
        match (notes.checked(), events.checked()) {
            (Ok(n), Ok(e)) => {
                assert_eq!((n.from, n.to, n.instants()), (e.from, e.to, e.instants()));
                passed += 1;
            }
            (Err(n), Err(e)) => assert_eq!(n, e, "{events:?}"),
            (n, e) => panic!("{events:?}: {n:?} against {e:?}"),
        }
    }
    assert_eq!(passed, 2, "the 400-day span and the Monday pass");
}

#[test]
fn targets_and_bases_are_objects_named_by_their_kind() {
    let event = NoteTarget::Event { id: 812 };
    let targets = [
        (day(DAY), json!({"kind": "day", "day": DAY})),
        (event, json!({"kind": "event", "id": 812})),
        (NoteTarget::Note { id: 5 }, json!({"kind": "note", "id": 5})),
    ];
    for (target, expected) in &targets {
        wire(target, expected);
    }
    let digest_base = NoteBase::Digest {
        digest: ABC_SHA256.into(),
    };
    let bases = [
        (NoteBase::Empty, json!({"kind": "empty"})),
        (digest_base, json!({"kind": "digest", "digest": ABC_SHA256})),
        (NoteBase::Any, json!({"kind": "any"})),
    ];
    for (base, expected) in &bases {
        wire(base, expected);
    }
    let request = CalendarNoteRequest {
        target: NoteTarget::Note { id: 5 },
    };
    wire(&request, &json!({"target": {"kind": "note", "id": 5}}));
}

#[test]
fn each_answer_to_a_save_has_its_wire_shape() {
    let saved = answer(NoteSetOutcome::Saved {
        digest: ABC_SHA256.into(),
    });
    let current = json!({"text": "abc", "digest": ABC_SHA256, "updated_at": 7, "note_id": 5,
        "summary": {"untrusted": "Weekly sync"}});
    let changed = stale(Some(body("abc", "Weekly sync")));
    let answers = [
        (saved, json!({"kind": "saved", "digest": ABC_SHA256})),
        (answer(NoteSetOutcome::Removed), json!({"kind": "removed"})),
        (stale(None), json!({"kind": "stale", "current": null})),
        (changed, json!({"kind": "stale", "current": current})),
    ];
    for (reply, outcome) in &answers {
        wire(reply, &json!({ "outcome": outcome }));
    }
}

#[test]
fn a_list_of_notes_has_its_wire_shape() {
    let all_day = NoteWhen::AllDay {
        start_date: "2026-11-03".into(),
    };
    let timed = NoteWhen::Timed { starts_at: 99 };
    let reply = NotesReply {
        days: vec![DayNoteLine {
            day: "2026-11-02".into(),
            first_line: "Bring the sheet.".into(),
            more: true,
        }],
        events: vec![event_line(all_day), event_line(timed)],
        truncated: false,
    };
    let line = |when: Value| {
        json!({"note_id": 5, "event_id": null, "account": "work",
            "summary": {"untrusted": "Weekly sync"}, "when": when,
            "first_line": "Kim is out.", "more": false})
    };
    let expected = json!({
        "days": [{"day": "2026-11-02", "first_line": "Bring the sheet.", "more": true}],
        "events": [
            line(json!({"kind": "all_day", "start_date": "2026-11-03"})),
            line(json!({"kind": "timed", "starts_at": 99})),
        ],
        "truncated": false,
    });
    wire(&reply, &expected);
}

/// A kept note's line, `when` as given.
fn event_line(when: NoteWhen) -> EventNoteLine {
    EventNoteLine {
        note_id: 5,
        event_id: None,
        account: "work".into(),
        summary: Untrusted::new("Weekly sync".into()),
        when,
        first_line: "Kim is out.".into(),
        more: false,
    }
}

#[test]
fn every_request_refuses_a_stray_key_at_every_level() {
    let span = json!({"from": "2026-11-02", "to": "2026-11-03", "time_zone": LOS_ANGELES});
    let targets = [
        json!({"kind": "day", "day": DAY}),
        json!({"kind": "event", "id": 812}),
        json!({"kind": "note", "id": 5}),
    ];
    let bases = [
        json!({"kind": "empty"}),
        json!({"kind": "digest", "digest": ABC_SHA256}),
        json!({"kind": "any"}),
    ];
    let set = |target: &Value, base: &Value| json!({"target": target, "text": "", "base": base});
    let read = |target: &Value| json!({ "target": target });
    assert!(reads::<CalendarNotesRequest>(span.clone()));
    assert!(!reads::<CalendarNotesRequest>(with_stray(&span)));
    for target in &targets {
        assert!(reads::<CalendarNoteRequest>(read(target)), "{target}");
        assert!(!reads::<CalendarNoteRequest>(with_stray(&read(target))));
        let bad = with_stray(target);
        assert!(!reads::<CalendarNoteRequest>(read(&bad)), "{bad}");
        assert!(!reads::<NoteSetRequest>(set(&bad, &bases[2])), "{bad}");
    }
    for base in &bases {
        let whole = set(&targets[0], base);
        assert!(reads::<NoteSetRequest>(whole.clone()), "{base}");
        assert!(!reads::<NoteSetRequest>(with_stray(&whole)), "{base}");
        let bad = with_stray(base);
        assert!(!reads::<NoteSetRequest>(set(&targets[0], &bad)), "{bad}");
    }
}

/// `value`, an object, with one key it does not have.
fn with_stray(value: &Value) -> Value {
    let mut stray = value.clone();
    let object = stray.as_object_mut().unwrap();
    object.insert("stray".into(), json!(1));
    stray
}

#[test]
fn no_debug_shows_a_notes_text_a_title_or_an_account() {
    let read = body(SECRET, SECRET);
    let day_line = DayNoteLine {
        day: DAY.into(),
        first_line: SECRET.into(),
        more: true,
    };
    let event = EventNoteLine {
        account: SECRET.into(),
        summary: Untrusted::new(SECRET.into()),
        first_line: SECRET.into(),
        ..event_line(NoteWhen::Timed { starts_at: 99 })
    };
    let request = NoteSetRequest {
        target: NoteTarget::Note { id: 5 },
        text: SECRET.into(),
        base: NoteBase::Any,
    };
    let list = NotesReply {
        days: vec![day_line.clone()],
        events: vec![event.clone()],
        truncated: true,
    };
    let note = NoteReply {
        note: Some(read.clone()),
    };
    let changed = stale(Some(read.clone()));
    let printed = [
        format!("{day_line:?}"),
        format!("{event:?}"),
        format!("{list:?}"),
        format!("{read:?}"),
        format!("{note:?}"),
        format!("{request:?}"),
        format!("{:?}", changed.outcome),
        format!("{changed:?}"),
        format!("{:?}", CalendarNoteRequest { target: day(DAY) }),
    ];
    for shown in &printed {
        assert!(!shown.contains(SECRET), "{shown}");
    }
    let length = format!("{}", SECRET.len());
    for shown in &printed[..8] {
        assert!(shown.contains(&length), "a length shows instead: {shown}");
    }
    assert!(printed[3].contains(&digest(SECRET)), "{}", printed[3]);
}
