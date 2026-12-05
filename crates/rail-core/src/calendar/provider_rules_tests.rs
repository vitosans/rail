//! Microsoft 365's zone refusal, branch by branch in its order: a zone jiff cannot load, a zone
//! with no Windows name, and a repeating start or end whose wall time happens twice.

use jiff::Timestamp;
use jiff::civil::date;
use jiff::tz::TimeZone;

use super::event::EventTimes;
use super::provider_rules::{
    after_with_join_text, happens_twice, microsoft_zone_refusal, no_microsoft_zone,
};
use crate::ops::calendar::UNKNOWN_ZONE;

const LOS_ANGELES: &str = "America/Los_Angeles";
/// A zone jiff knows and the Windows zone table lacks.
const TROLL: &str = "Antarctica/Troll";
const MADE_UP: &str = "Mars/Olympus_Mons";
const START_TWICE: &str = "01:30 on 2026-11-01 happens twice in America/Los_Angeles, and \
    Microsoft 365 does not say which one a series would start at; start it at another time or \
    on another day.";
const END_TWICE: &str = "01:30 on 2026-11-01 happens twice in America/Los_Angeles, and \
    Microsoft 365 does not say which one a series would end at; end it at another time or on \
    another day.";

fn at(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_second()
}

fn timed(from: &str, to: &str) -> EventTimes {
    EventTimes::Timed {
        starts_at: at(from),
        ends_at: at(to),
    }
}

fn all_day() -> EventTimes {
    EventTimes::AllDay {
        start_date: "2026-11-01".into(),
        end_date: "2026-11-02".into(),
    }
}

/// An hour on an ordinary day.
fn an_hour() -> EventTimes {
    timed("2026-12-02T17:00:00Z", "2026-12-02T18:00:00Z")
}

#[test]
fn a_zone_jiff_cannot_load_gives_the_zone_words_whatever_the_event() {
    for (times, repeats) in [(an_hour(), false), (an_hour(), true), (all_day(), false)] {
        assert_eq!(
            microsoft_zone_refusal(&times, repeats, MADE_UP),
            Some(UNKNOWN_ZONE.to_string()),
            "{times:?} repeats {repeats}"
        );
    }
}

#[test]
fn a_zone_with_no_windows_name_refuses_all_day_and_repeating_events_and_names_the_zone() {
    let words = "Rail has no Microsoft 365 name for the time zone Antarctica/Troll, so it cannot \
                 add all-day or repeating events in it.";
    assert_eq!(no_microsoft_zone(TROLL), words);
    for (times, repeats) in [(all_day(), false), (all_day(), true), (an_hour(), true)] {
        assert_eq!(
            microsoft_zone_refusal(&times, repeats, TROLL),
            Some(words.to_string()),
            "{times:?} repeats {repeats}"
        );
    }
}

#[test]
fn a_timed_one_off_needs_no_windows_name() {
    assert_eq!(microsoft_zone_refusal(&an_hour(), false, TROLL), None);
}

#[test]
fn zones_whose_cldr_windows_zone_has_a_stale_offset_refuse_all_day_and_series_but_take_one_offs() {
    for zone in [
        "America/Scoresbysund",
        "Antarctica/Casey",
        "Antarctica/Vostok",
    ] {
        let words = Some(no_microsoft_zone(zone));
        assert_eq!(
            microsoft_zone_refusal(&all_day(), false, zone),
            words,
            "{zone}"
        );
        assert_eq!(
            microsoft_zone_refusal(&an_hour(), true, zone),
            words,
            "{zone}"
        );
        assert_eq!(
            microsoft_zone_refusal(&an_hour(), false, zone),
            None,
            "{zone}"
        );
    }
}

#[test]
fn a_repeating_start_that_happens_twice_is_refused_whichever_instant_it_is() {
    // 01:30 on 2026-11-01 in Los Angeles: 08:30 UTC before the clocks go back, 09:30 after.
    for start in ["2026-11-01T08:30:00Z", "2026-11-01T09:30:00Z"] {
        let times = timed(start, "2026-11-01T11:00:00Z");
        assert_eq!(
            microsoft_zone_refusal(&times, true, LOS_ANGELES),
            Some(START_TWICE.to_string()),
            "{start}"
        );
    }
}

#[test]
fn a_repeating_end_that_happens_twice_is_refused() {
    // From 00:30 to the earlier 01:30 that day.
    let times = timed("2026-11-01T07:30:00Z", "2026-11-01T08:30:00Z");
    assert_eq!(
        microsoft_zone_refusal(&times, true, LOS_ANGELES),
        Some(END_TWICE.to_string())
    );
}

#[test]
fn a_start_that_happens_twice_is_named_before_an_end_that_does() {
    let times = timed("2026-11-01T08:30:00Z", "2026-11-01T08:45:00Z");
    assert_eq!(
        microsoft_zone_refusal(&times, true, LOS_ANGELES),
        Some(START_TWICE.to_string())
    );
}

#[test]
fn a_one_off_at_a_time_that_happens_twice_goes_in_utc_and_is_not_refused() {
    let times = timed("2026-11-01T08:30:00Z", "2026-11-01T09:30:00Z");
    assert_eq!(microsoft_zone_refusal(&times, false, LOS_ANGELES), None);
}

#[test]
fn events_microsoft_365_can_take_are_not_refused() {
    let zones = [LOS_ANGELES, "Asia/Kolkata", "Etc/UTC"];
    for zone in zones {
        for (times, repeats) in [(an_hour(), true), (all_day(), true), (all_day(), false)] {
            assert_eq!(
                microsoft_zone_refusal(&times, repeats, zone),
                None,
                "{zone}"
            );
        }
    }
}

#[test]
fn a_wall_time_the_clocks_skip_is_not_one_that_happens_twice() {
    let los_angeles = TimeZone::get(LOS_ANGELES).unwrap();
    assert!(!happens_twice(
        date(2026, 3, 8).at(2, 30, 0, 0),
        &los_angeles
    ));
    assert!(happens_twice(
        date(2026, 11, 1).at(1, 30, 0, 0),
        &los_angeles
    ));
    assert!(!happens_twice(
        date(2026, 11, 1).at(2, 30, 0, 0),
        &los_angeles
    ));
}

#[test]
fn a_repeating_event_on_the_day_the_clocks_go_forward_is_not_refused_here() {
    // 03:30 on 2026-03-08 in Los Angeles, the hour after the skipped one.
    let times = timed("2026-03-08T10:30:00Z", "2026-03-08T11:30:00Z");
    assert_eq!(microsoft_zone_refusal(&times, true, LOS_ANGELES), None);
}

#[test]
fn the_zone_named_in_the_words_is_the_one_given() {
    let words = microsoft_zone_refusal(&all_day(), false, "antarctica/troll").unwrap();
    assert!(words.contains("antarctica/troll"), "{words}");
}

/// A meeting's join link, with a path, as `https_link` writes one.
const JOIN: Option<&str> = Some("https://teams.example/join/abc");

#[test]
fn a_description_followed_by_a_line_break_and_join_text_with_the_link_is_already_there() {
    let fresh = "Agenda\nJoin the meeting: https://teams.example/join/abc\nMeeting ID: 1";
    assert!(after_with_join_text(fresh, "Agenda", JOIN));
    let crlf = "Agenda\r\n\r\nJoin: https://teams.example/join/abc\r\n";
    assert!(
        after_with_join_text(crlf, "Agenda\r\n", JOIN),
        "CRLF read as LF"
    );
}

#[test]
fn anything_short_of_the_description_a_line_break_and_the_link_is_not_already_there() {
    let joined = "Agenda\nJoin: https://teams.example/join/abc";
    let cases = [
        ("an empty description", joined, "", JOIN),
        (
            "join text alone",
            "\nJoin: https://teams.example/join/abc",
            "",
            JOIN,
        ),
        (
            "a longer first line",
            "Hi there\nJoin: https://teams.example/join/abc",
            "Hi",
            JOIN,
        ),
        (
            "no line break",
            "Agenda Join: https://teams.example/join/abc",
            "Agenda",
            JOIN,
        ),
        ("no join link", joined, "Agenda", None),
        (
            "another link",
            joined,
            "Agenda",
            Some("https://teams.example/join/xyz"),
        ),
        (
            "the link before the text",
            "https://teams.example/join/abc\nAgenda",
            "Agenda",
            JOIN,
        ),
        ("the description alone", "Agenda", "Agenda", JOIN),
    ];
    for (case, fresh, after, join) in cases {
        assert!(!after_with_join_text(fresh, after, join), "{case}");
    }
}
