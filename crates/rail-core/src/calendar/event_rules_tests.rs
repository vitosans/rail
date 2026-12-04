//! The value rules of a new event and of a change: the zone and wall times, the order of the
//! times, the repeat, the text caps, the guests, the description's trim, and the order in which
//! a draft's rules run.

use jiff::Timestamp;
use jiff::civil::{Date, Time, Weekday, date};
use jiff::tz::TimeZone;

use super::event::{EventDraft, EventTimes, Guest, Repeat, RepeatEnd, RepeatEvery};
use super::event_rules::{
    MAX_DESCRIPTION_BYTES, MAX_FIELD_CHARS, MAX_GUESTS, check_description, check_place,
    check_repeat, check_times, check_title, checked_draft, event_zone, local_start_date,
    plain_description, wall_instant,
};
use super::model::Role;

pub(super) const LOS_ANGELES: &str = "America/Los_Angeles";
const UNKNOWN_ZONE: &str =
    "the time zone is not an IANA name Rail knows, such as America/Los_Angeles";
const OUT_OF_RANGE: &str = "the days are outside the range of dates Rail handles";
const END_BEFORE_START: &str = "End must come after Start.";
const WEEKEND: &str = "A weekdays repeat must start on a weekday.";
const HALF_HOUR: i64 = 1_800;

fn at(hour: i8, minute: i8) -> Time {
    Time::new(hour, minute, 0, 0).unwrap()
}

fn utc(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_second()
}

fn timed(starts_at: i64, ends_at: i64) -> EventTimes {
    EventTimes::Timed { starts_at, ends_at }
}

fn all_day(start_date: &str, end_date: &str) -> EventTimes {
    EventTimes::AllDay {
        start_date: start_date.into(),
        end_date: end_date.into(),
    }
}

fn repeat(every: RepeatEvery, end: RepeatEnd) -> Repeat {
    Repeat { every, end }
}

fn until(day: &str) -> RepeatEnd {
    RepeatEnd::Until { date: day.into() }
}

pub(super) fn refused<T>(words: &str) -> Result<T, String> {
    Err(words.to_string())
}

#[test]
fn a_time_the_clocks_skip_is_refused_and_the_hour_after_it_is_taken() {
    let day = date(2026, 3, 8);

    assert_eq!(
        wall_instant(day, at(2, 30), LOS_ANGELES),
        refused(
            "02:30 on 2026-03-08 does not exist in America/Los_Angeles: the clocks go forward then."
        )
    );
    assert_eq!(
        wall_instant(day, at(3, 0), LOS_ANGELES),
        Ok(utc("2026-03-08T10:00:00Z"))
    );
}

#[test]
fn a_time_that_happens_twice_takes_the_earlier_instant() {
    let instant = wall_instant(date(2026, 11, 1), at(1, 30), LOS_ANGELES);

    assert_eq!(instant, Ok(utc("2026-11-01T08:30:00Z")), "at -07:00");
}

#[test]
fn an_unknown_zone_and_a_day_past_the_last_instant_are_refused_with_the_existing_words() {
    let day = date(2026, 3, 8);

    assert_eq!(
        wall_instant(day, at(9, 0), "Mars/Olympus_Mons"),
        refused(UNKNOWN_ZONE)
    );
    assert_eq!(event_zone("").err().as_deref(), Some(UNKNOWN_ZONE));
    assert_eq!(
        wall_instant(date(9999, 12, 31), at(23, 59), LOS_ANGELES),
        refused(OUT_OF_RANGE)
    );
}

#[test]
fn an_end_at_or_before_its_start_is_refused() {
    let start = utc("2026-03-08T17:00:00Z");

    assert_eq!(check_times(&timed(start, start + HALF_HOUR)), Ok(()));
    assert_eq!(check_times(&timed(start, start)), refused(END_BEFORE_START));
    assert_eq!(
        check_times(&timed(start, start - 1)),
        refused(END_BEFORE_START)
    );
    assert_eq!(check_times(&all_day("2026-03-08", "2026-03-09")), Ok(()));
    assert_eq!(
        check_times(&all_day("2026-03-08", "2026-03-08")),
        refused(END_BEFORE_START)
    );
    assert_eq!(
        check_times(&all_day("2026-03-09", "2026-03-08")),
        refused(END_BEFORE_START)
    );
}

#[test]
fn a_date_not_written_yyyy_mm_dd_is_refused_with_the_name_of_its_field() {
    let daily_until = |day| repeat(RepeatEvery::Daily, until(day));

    assert_eq!(
        check_times(&all_day("2026-3-8", "2026-03-09")),
        refused("Start is not a date written YYYY-MM-DD")
    );
    assert_eq!(
        check_times(&all_day("2026-03-08", "2026-3-9")),
        refused("End is not a date written YYYY-MM-DD")
    );
    assert_eq!(
        check_repeat(&daily_until("2026-3-9"), date(2026, 3, 8)),
        refused("The repeat's end is not a date written YYYY-MM-DD")
    );
}

#[test]
fn an_instant_outside_the_dates_rail_handles_is_refused() {
    let zone = TimeZone::get(LOS_ANGELES).unwrap();

    assert_eq!(check_times(&timed(i64::MIN, 0)), refused(OUT_OF_RANGE));
    assert_eq!(check_times(&timed(0, i64::MAX)), refused(OUT_OF_RANGE));
    assert_eq!(
        local_start_date(&timed(i64::MAX, i64::MAX), &zone),
        refused(OUT_OF_RANGE)
    );
}

#[test]
fn each_repeat_is_taken_on_a_start_that_fits_it() {
    let fitting: [(RepeatEvery, Date); 10] = [
        (RepeatEvery::Daily, date(2025, 10, 31)),
        (RepeatEvery::Weekdays, date(2025, 10, 6)),
        (RepeatEvery::Weekdays, date(2025, 10, 10)),
        (RepeatEvery::Weekly, date(2025, 10, 11)),
        (RepeatEvery::EveryTwoWeeks, date(2025, 10, 12)),
        (RepeatEvery::Monthly, date(2026, 1, 28)),
        (RepeatEvery::Yearly, date(2028, 2, 28)),
        (RepeatEvery::Yearly, date(2028, 3, 1)),
        (RepeatEvery::Yearly, date(2026, 1, 31)),
        (RepeatEvery::Yearly, date(2026, 1, 29)),
    ];

    for (every, start) in fitting {
        let accepted = check_repeat(&repeat(every, RepeatEnd::Never), start);
        assert_eq!(accepted, Ok(()), "{every:?} from {start}");
    }
}

#[test]
fn each_repeat_refusal_has_its_words() {
    let weekend = WEEKEND;
    let month_end = "Google and Microsoft 365 handle months without that day differently; \
        start the series on the 28th or earlier.";
    let leap_day = "Google and Microsoft 365 handle years without 29 February differently; \
        start the series on another day.";
    let refusals: [(RepeatEvery, Date, &str); 6] = [
        (RepeatEvery::Weekdays, date(2025, 10, 11), weekend),
        (RepeatEvery::Weekdays, date(2025, 10, 12), weekend),
        (RepeatEvery::Monthly, date(2026, 1, 29), month_end),
        (RepeatEvery::Monthly, date(2026, 1, 30), month_end),
        (RepeatEvery::Monthly, date(2026, 1, 31), month_end),
        (RepeatEvery::Yearly, date(2028, 2, 29), leap_day),
    ];

    for (every, start, words) in refusals {
        let answer = check_repeat(&repeat(every, RepeatEnd::Never), start);
        assert_eq!(answer, refused(words), "{every:?} from {start}");
    }
}

#[test]
fn a_repeat_may_end_on_its_start_day_but_not_the_day_before() {
    let start = date(2026, 3, 8);
    let weekly_until = |day| repeat(RepeatEvery::Weekly, until(day));

    assert_eq!(check_repeat(&weekly_until("2026-03-08"), start), Ok(()));
    assert_eq!(
        check_repeat(&weekly_until("2026-03-07"), start),
        refused("The repeat ends before the event starts.")
    );
}

#[test]
fn a_repeat_runs_one_to_999_times() {
    let start = date(2026, 3, 8);
    let times = |count| repeat(RepeatEvery::Daily, RepeatEnd::Times { count });
    let words = "A repeat runs 1 to 999 times.";

    assert_eq!(check_repeat(&times(0), start), refused(words));
    assert_eq!(check_repeat(&times(1), start), Ok(()));
    assert_eq!(check_repeat(&times(999), start), Ok(()));
    assert_eq!(check_repeat(&times(1_000), start), refused(words));
}

#[test]
fn a_weekdays_repeat_reads_its_start_on_the_local_day() {
    // 17:30 on Friday 2025-10-10 in Los Angeles is 00:30 on Saturday in UTC.
    let zone = TimeZone::get(LOS_ANGELES).unwrap();
    let starts_at = wall_instant(date(2025, 10, 10), at(17, 30), LOS_ANGELES).unwrap();
    let times = timed(starts_at, starts_at + HALF_HOUR);
    let in_utc = TimeZone::UTC.to_datetime(Timestamp::from_second(starts_at).unwrap());

    let start = local_start_date(&times, &zone);

    assert_eq!(in_utc.date().weekday(), Weekday::Saturday);
    assert_eq!(start, Ok(date(2025, 10, 10)));
    // A new event reads it the same way; 17:30 on Sunday there is Monday in UTC.
    let weekdays_from = |starts_at| EventDraft {
        times: timed(starts_at, starts_at + HALF_HOUR),
        repeat: Some(repeat(RepeatEvery::Weekdays, RepeatEnd::Never)),
        ..draft()
    };
    let sunday = wall_instant(date(2025, 10, 12), at(17, 30), LOS_ANGELES).unwrap();
    assert!(checked_draft(&weekdays_from(starts_at), LOS_ANGELES, OWN).is_ok());
    let refused_sunday = checked_draft(&weekdays_from(sunday), LOS_ANGELES, OWN);
    assert_eq!(refused_sunday.unwrap_err(), WEEKEND);
    assert_eq!(
        local_start_date(&all_day("2025-10-11", "2025-10-12"), &zone),
        Ok(date(2025, 10, 11))
    );
}

pub(super) const OWN: &str = "me@example.com";
pub(super) const DANA: &str = "dana@example.com";
pub(super) const TOO_MANY: &str = "Rail keeps an event to 200 guests, so it cannot add more.";
pub(super) const ROOM: &str = "Rail does not add rooms or equipment as guests.";

pub(super) fn guest(address: &str, name: Option<&str>, role: Role) -> Guest {
    Guest {
        address: address.into(),
        name: name.map(Into::into),
        role,
    }
}

/// `count` required guests with distinct addresses and no names.
pub(super) fn crowd(count: usize) -> Vec<Guest> {
    (0..count)
        .map(|index| guest(&format!("guest{index}@example.com"), None, Role::Required))
        .collect()
}

/// A new event every rule takes: 09:30 to 10:00 on Monday 2026-03-09 in Los Angeles.
pub(super) fn draft() -> EventDraft {
    let starts_at = utc("2026-03-09T16:30:00Z");
    EventDraft {
        title: "Budget sync".into(),
        place: "Room 4".into(),
        times: timed(starts_at, starts_at + HALF_HOUR),
        description: "Agenda".into(),
        guests: vec![guest(DANA, Some("Dana Reyes"), Role::Required)],
        meeting: None,
        repeat: None,
    }
}

#[test]
fn each_text_cap_takes_its_limit_and_refuses_one_more() {
    let title = format!("é{}", "t".repeat(MAX_FIELD_CHARS - 1));
    let place = format!("é{}", "p".repeat(MAX_FIELD_CHARS - 1));
    let description = format!("é{}", "d".repeat(MAX_DESCRIPTION_BYTES - 2));

    assert_eq!((title.chars().count(), title.len()), (1_024, 1_025));
    assert_eq!(check_title(&title), Ok(()));
    assert_eq!(
        check_title(&format!("{title}t")),
        refused("The title is longer than 1,024 characters.")
    );
    assert_eq!((place.chars().count(), place.len()), (1_024, 1_025));
    assert_eq!(check_place(&place), Ok(()));
    assert_eq!(
        check_place(&format!("{place}p")),
        refused("Where is longer than 1,024 characters.")
    );
    assert_eq!(check_place(""), Ok(()));
    assert_eq!(
        (description.len(), description.chars().count()),
        (65_536, 65_535)
    );
    assert_eq!(check_description(&description), Ok(()));
    assert_eq!(
        check_description(&format!("{description}d")),
        refused("The description is longer than 64 KiB.")
    );
}

#[test]
fn an_empty_or_blank_title_is_refused() {
    for title in ["", " \t "] {
        assert_eq!(check_title(title), refused("An event needs a title."));
    }
}

#[test]
fn a_description_drops_returns_before_line_ends_and_the_blanks_that_end_it() {
    assert_eq!(plain_description("a\r\nb  \r\n\r\n"), "a\nb");
    assert_eq!(plain_description("a\r\r\nb"), "a\nb");
    assert_eq!(plain_description("a\rb"), "a\rb");
    assert_eq!(plain_description("a  \nb\t \n\n"), "a  \nb");
    assert_eq!(plain_description(" \n\t\r\n"), "");
}

/// A draft that breaks every rule gives the first rule's words; with that fault mended, the
/// next one's, down to the last.
#[test]
fn a_draft_with_two_faults_gives_the_first_ones_words() {
    let both = [
        guest(DANA, None, Role::Required),
        guest(DANA, None, Role::Optional),
    ];
    let room = guest("room4@example.com", None, Role::Resource);
    let every_fault = EventDraft {
        title: String::new(),
        place: "x".repeat(MAX_FIELD_CHARS + 1),
        times: timed(utc("2026-03-09T17:00:00Z"), utc("2026-03-09T16:00:00Z")),
        description: "x".repeat(MAX_DESCRIPTION_BYTES + 1),
        guests: [vec![room], both.to_vec(), crowd(MAX_GUESTS + 1)].concat(),
        meeting: None,
        repeat: Some(repeat(RepeatEvery::Daily, until("2026-03-01"))),
    };
    let fault = |draft: &EventDraft| checked_draft(draft, LOS_ANGELES, OWN).unwrap_err();
    let mut mended = every_fault.clone();

    let in_mars = checked_draft(&every_fault, "Mars/Olympus_Mons", OWN);
    assert_eq!(in_mars.unwrap_err(), UNKNOWN_ZONE);
    assert_eq!(fault(&mended), END_BEFORE_START);
    mended.times = draft().times;
    assert_eq!(fault(&mended), "An event needs a title.");
    mended.title = "Budget sync".into();
    assert_eq!(fault(&mended), "Where is longer than 1,024 characters.");
    mended.place = String::new();
    assert_eq!(fault(&mended), "The description is longer than 64 KiB.");
    mended.description = String::new();
    assert_eq!(fault(&mended), "The repeat ends before the event starts.");
    mended.repeat = None;
    assert_eq!(fault(&mended), ROOM);
    mended.guests.remove(0);
    let in_both = "dana@example.com is in Guests and Optional; keep it in one.";
    assert_eq!(fault(&mended), in_both);
    mended.guests.drain(..both.len());
    assert_eq!(fault(&mended), TOO_MANY);
}

#[test]
fn a_checked_draft_comes_back_whole_without_the_accounts_own_address() {
    let dana = guest(DANA, Some("Dana Reyes"), Role::Required);
    let sent = EventDraft {
        guests: vec![dana.clone(), guest("ME@example.com", None, Role::Optional)],
        repeat: Some(repeat(RepeatEvery::Weekly, RepeatEnd::Times { count: 10 })),
        ..draft()
    };

    let checked = checked_draft(&sent, LOS_ANGELES, OWN);

    let expected = EventDraft {
        guests: vec![dana],
        ..sent.clone()
    };
    assert_eq!(checked, Ok(expected));
}
