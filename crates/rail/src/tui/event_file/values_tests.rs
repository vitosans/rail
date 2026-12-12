//! What a saved event file changes, and the rules its new values follow: times, repeats,
//! guests and caps.

use jiff::Timestamp;
use jiff::civil::{date, time};
use rail_core::calendar::event_rules::{
    END_BEFORE_START, LEAP_DAY_START, LONG_DESCRIPTION, LONG_PLACE, LONG_TITLE, MIXED_TIMES,
    MONTH_END_START, NO_TITLE, OCCURRENCE_SWITCH, REPEAT_COUNT, TOO_MANY_GUESTS,
    UNTIL_BEFORE_START, WEEKEND_START, both_roles, refused_guest, skipped_time,
};
use rail_core::calendar::model::Role;
use rail_core::config::AccountKind;
use rail_core::ops::{
    AttendeeInfo, CutField, EventChanges, EventDetail, EventTimes, Guest, MAX_DESCRIPTION_BYTES,
    MAX_FIELD_CHARS, MeetingKind, Repeat, RepeatEnd, RepeatEvery, RoleChange, TextChange,
    TimesChange, Untrusted, cut_refusal, event_zone, parse_recipient,
};

use super::changes::{changes, draft};
use super::tests::{
    OWN, X500, ZONE, all_day, at, budget, changed, ctx, event, guest, parsed, stored, timed,
    value_error,
};
use super::{FileContext, FileMode, Outcome, render};

/// The file of `shown` for `ctx` with its text `from` written as `to`.
pub(super) fn edited(shown: &EventDetail, ctx: &FileContext, from: &str, to: &str) -> String {
    let file = render(shown, ctx);
    assert!(file.contains(from), "{from:?} is not in {file}");
    file.replacen(from, to, 1)
}

pub(super) fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.to_string()),
        after: after.to_string(),
    }
}

pub(super) fn shown(address: &str) -> Untrusted<String> {
    Untrusted::new(address.to_string())
}

pub(super) fn timed_times(start: &str, end: &str) -> EventTimes {
    EventTimes::Timed {
        starts_at: at(start),
        ends_at: at(end),
    }
}

pub(super) fn days(start: &str, end_excl: &str) -> EventTimes {
    EventTimes::AllDay {
        start_date: start.into(),
        end_date: end_excl.into(),
    }
}

/// `count` required guests, `g1@example.com` onwards.
pub(super) fn guests(count: usize) -> Vec<AttendeeInfo> {
    (1..=count)
        .map(|n| guest(&format!("g{n}@example.com"), None, Role::Required))
        .collect()
}

/// `budget()` with its title on two lines.
fn two_line_budget() -> EventDetail {
    let mut shown_event = budget();
    shown_event.event.summary = "Budget\nsync".into();
    shown_event
}

/// Each case's edit of `two_line_budget()`'s file, its text `from` written as `to`, changes
/// exactly the case's fields.
fn assert_each_change<const N: usize>(cases: [(&str, &str, EventChanges); N]) {
    let (shown_event, one) = (two_line_budget(), ctx(FileMode::EditOne));
    for (from, to, expected) in cases {
        let saved = edited(&shown_event, &one, from, to);
        assert_eq!(changed(&shown_event, &saved, &one), expected, "{to}");
    }
}

#[test]
fn each_changed_text_header_gives_that_field_alone_with_the_value_the_event_showed() {
    assert_each_change([
        (
            "Title: Budget sync",
            "Title: Budget review",
            EventChanges {
                title: Some(text("Budget\nsync", "Budget review")),
                ..EventChanges::default()
            },
        ),
        (
            "Where: Room 4",
            "Where: Room 9",
            EventChanges {
                place: Some(text("Room 4", "Room 9")),
                ..EventChanges::default()
            },
        ),
        (
            "Where: Room 4",
            "Where:",
            EventChanges {
                place: Some(text("Room 4", "")),
                ..EventChanges::default()
            },
        ),
        (
            "Agenda in the doc.",
            "Agenda moved.\r\n\r\n",
            EventChanges {
                description: Some(text("Agenda in the doc.", "Agenda moved.")),
                ..EventChanges::default()
            },
        ),
    ]);
}

#[test]
fn each_changed_time_guest_or_meeting_header_gives_that_field_alone() {
    let lee = Guest {
        address: "lee@example.com".into(),
        name: Some("Lee".into()),
        role: Role::Optional,
    };
    assert_each_change([
        (
            "Start: 2025-10-08 08:30",
            "Start: 2025-10-08 08:00",
            EventChanges {
                times: Some(TimesChange {
                    before: timed_times("2025-10-08T08:30:30", "2025-10-08T09:00"),
                    after: timed_times("2025-10-08T08:00", "2025-10-08T09:00"),
                }),
                ..EventChanges::default()
            },
        ),
        (
            "Optional:",
            "Optional: Lee <lee@example.com>",
            EventChanges {
                added: vec![lee],
                ..EventChanges::default()
            },
        ),
        (
            "Guests: sam@example.com, ",
            "Guests: ",
            EventChanges {
                removed: vec![shown("sam@example.com")],
                ..EventChanges::default()
            },
        ),
        (
            "Meeting: no",
            "Meeting: meet",
            EventChanges {
                meeting: Some(MeetingKind::Meet),
                ..EventChanges::default()
            },
        ),
    ]);
}

#[test]
fn a_header_left_out_of_an_edit_keeps_the_events_value() {
    let (shown_event, one) = (two_line_budget(), ctx(FileMode::EditOne));
    for line in ["Title: Budget sync\n", "Where: Room 4\n", "Optional:\n"] {
        let left_out = edited(&shown_event, &one, line, "");
        let outcome = changes(&shown_event, &left_out, &one);
        assert_eq!(outcome, Ok(Outcome::Unchanged), "{line}");
    }
}

#[test]
fn moving_only_the_end_keeps_the_seconds_of_the_start() {
    let one = ctx(FileMode::EditOne);
    let saved = edited(
        &stored(),
        &one,
        "End: 2025-10-08 09:00",
        "End: 2025-10-08 09:30",
    );
    let expected = EventChanges {
        times: Some(TimesChange {
            before: timed_times("2025-10-08T08:30:30", "2025-10-08T09:00:00"),
            after: timed_times("2025-10-08T08:30:30", "2025-10-08T09:30"),
        }),
        ..EventChanges::default()
    };
    assert_eq!(changed(&stored(), &saved, &one), expected);
}

#[test]
fn a_new_display_name_or_letter_case_is_no_change() {
    let one = ctx(FileMode::EditOne);
    let saved = edited(
        &budget(),
        &one,
        "Dana Reyes <dana@example.com>",
        "\"Reyes, D.\" <DANA@Example.com>",
    );
    assert_eq!(changes(&budget(), &saved, &one), Ok(Outcome::Unchanged));
}

#[test]
fn moving_a_guest_to_optional_changes_only_its_role() {
    let one = ctx(FileMode::EditOne);
    let saved = edited(
        &budget(),
        &one,
        "Guests: sam@example.com, Dana Reyes <dana@example.com>\nOptional:",
        "Guests: Dana Reyes <dana@example.com>\nOptional: sam@example.com",
    );
    let expected = EventChanges {
        role_changed: vec![RoleChange {
            address: shown("sam@example.com"),
            role: Role::Optional,
        }],
        ..EventChanges::default()
    };
    assert_eq!(changed(&budget(), &saved, &one), expected);
}

#[test]
fn rooms_and_the_account_stay_out_of_the_changes() {
    let one = ctx(FileMode::EditOne);
    let saved = edited(
        &budget(),
        &one,
        "Guests: sam@example.com, Dana Reyes <dana@example.com>",
        "Guests:",
    );
    let expected = EventChanges {
        removed: vec![shown("sam@example.com"), shown("dana@example.com")],
        ..EventChanges::default()
    };
    assert_eq!(changed(&budget(), &saved, &one), expected);
}

/// The Start and End lines of `budget()`'s file.
const BUDGET_TIMES: &str = "Start: 2025-10-08 08:30\nEnd: 2025-10-08 09:00";

/// A two-day all-day event.
pub(super) fn offsite() -> EventDetail {
    event("Offsite", all_day("2025-10-08", "2025-10-10"))
}

#[test]
fn times_and_whole_days_are_read_with_an_inclusive_end() {
    let one = ctx(FileMode::EditOne);
    let to_days = edited(
        &budget(),
        &one,
        BUDGET_TIMES,
        "Start: 2025-10-08\nEnd: 2025-10-09",
    );
    let after = |shown: &EventDetail, saved: &str| changed(shown, saved, &one).times;
    let expected = days("2025-10-08", "2025-10-10");
    assert_eq!(after(&budget(), &to_days).map(|t| t.after), Some(expected));
    let offsite = offsite();
    let longer = edited(&offsite, &one, "End: 2025-10-09", "End: 2025-10-10");
    let expected = TimesChange {
        before: days("2025-10-08", "2025-10-10"),
        after: days("2025-10-08", "2025-10-11"),
    };
    assert_eq!(after(&offsite, &longer), Some(expected));
    let one_day = edited(&offsite, &one, "End: 2025-10-09", "End: 2025-10-08");
    let expected = days("2025-10-08", "2025-10-09");
    assert_eq!(after(&offsite, &one_day).map(|t| t.after), Some(expected));
    let day_times = "Start: 2025-10-08\nEnd: 2025-10-09";
    let to_time = edited(
        &offsite,
        &one,
        day_times,
        "Start: 2025-10-08 10:00\nEnd: 2025-10-08 11:00",
    );
    let expected = timed_times("2025-10-08T10:00", "2025-10-08T11:00");
    assert_eq!(after(&offsite, &to_time).map(|t| t.after), Some(expected));
}

#[test]
fn times_of_two_forms_or_an_end_before_the_start_are_refused() {
    let one = ctx(FileMode::EditOne);
    let refusals = [
        (
            budget(),
            "Start: 2025-10-08 08:30",
            "Start: 2025-10-08",
            MIXED_TIMES,
        ),
        (budget(), BUDGET_TIMES, "Start: 2025-10-08", MIXED_TIMES),
        (
            budget(),
            "End: 2025-10-08 09:00",
            "End: 2025-10-08 08:30",
            END_BEFORE_START,
        ),
        (
            offsite(),
            "End: 2025-10-09",
            "End: 2025-10-07",
            END_BEFORE_START,
        ),
    ];
    for (shown, from, to, words) in refusals {
        let saved = edited(&shown, &one, from, to);
        assert_eq!(
            changes(&shown, &saved, &one),
            Err(value_error(words)),
            "{to}"
        );
    }
}

#[test]
fn a_time_the_clocks_skip_is_refused_and_one_they_repeat_takes_the_earlier_instant() {
    let one = ctx(FileMode::EditOne);
    let night = event("Night", timed("2026-03-07T22:00", "2026-03-08T04:00"));
    let start = "Start: 2026-03-07 22:00";
    let skipped = edited(&night, &one, start, "Start: 2026-03-08 02:30");
    let words =
        "02:30 on 2026-03-08 does not exist in America/Los_Angeles: the clocks go forward then.";
    assert_eq!(
        skipped_time(date(2026, 3, 8), time(2, 30, 0, 0), ZONE),
        words
    );
    assert_eq!(changes(&night, &skipped, &one), Err(value_error(words)));
    let after_gap = edited(&night, &one, start, "Start: 2026-03-08 03:00");
    let expected = timed_times("2026-03-08T03:00", "2026-03-08T04:00");
    let times = changed(&night, &after_gap, &one).times.map(|t| t.after);
    assert_eq!(times, Some(expected));
    let late = event("Late", timed("2026-10-31T22:00", "2026-11-01T03:00"));
    let doubled = edited(
        &late,
        &one,
        "Start: 2026-10-31 22:00",
        "Start: 2026-11-01 01:30",
    );
    let earlier: Timestamp = "2026-11-01T08:30:00Z".parse().expect("instant");
    let expected = EventTimes::Timed {
        starts_at: earlier.as_second(),
        ends_at: at("2026-11-01T03:00"),
    };
    assert_eq!(
        changed(&late, &doubled, &one).times.map(|t| t.after),
        Some(expected)
    );
}

#[test]
fn each_repeat_form_is_read() {
    let create = ctx(FileMode::Create);
    let read = |value: &str| {
        let text = format!("Start: 2025-10-08\nEnd: 2025-10-08\nRepeat: {value}\n");
        parsed(&text, &create, false).repeat
    };
    let every = |every| {
        Some(Repeat {
            every,
            end: RepeatEnd::Never,
        })
    };
    assert_eq!(read("no"), None);
    assert_eq!(read("daily"), every(RepeatEvery::Daily));
    assert_eq!(read("weekdays"), every(RepeatEvery::Weekdays));
    assert_eq!(read("weekly"), every(RepeatEvery::Weekly));
    assert_eq!(read("every 2 weeks"), every(RepeatEvery::EveryTwoWeeks));
    assert_eq!(read("Every  2\tWEEKS"), every(RepeatEvery::EveryTwoWeeks));
    assert_eq!(read("monthly"), every(RepeatEvery::Monthly));
    assert_eq!(read("yearly"), every(RepeatEvery::Yearly));
    let until = Repeat {
        every: RepeatEvery::Weekly,
        end: RepeatEnd::Until {
            date: "2025-12-31".into(),
        },
    };
    assert_eq!(read("weekly until 2025-12-31"), Some(until));
    let times = |count| Repeat {
        every: RepeatEvery::Monthly,
        end: RepeatEnd::Times { count },
    };
    assert_eq!(read("monthly 10 times"), Some(times(10)));
    assert_eq!(read("monthly 70000 times"), Some(times(u16::MAX)));
}

#[test]
fn each_repeat_refusal_reaches_its_words_through_a_new_event() {
    let create = ctx(FileMode::Create);
    let refusal = |day: &str, repeat: &str| {
        let text = format!("Title: x\nStart: {day}\nEnd: {day}\nRepeat: {repeat}\n");
        draft(&text, &create).err()
    };
    let cases = [
        ("2025-10-11", "weekdays", WEEKEND_START),
        ("2025-10-29", "monthly", MONTH_END_START),
        ("2028-02-29", "yearly", LEAP_DAY_START),
        ("2025-10-08", "daily until 2025-10-07", UNTIL_BEFORE_START),
        ("2025-10-08", "daily 0 times", REPEAT_COUNT),
        ("2025-10-08", "daily 1000 times", REPEAT_COUNT),
        ("2025-10-08", "daily 70000 times", REPEAT_COUNT),
    ];
    for (day, repeat, words) in cases {
        assert_eq!(refusal(day, repeat), Some(value_error(words)), "{repeat}");
    }
    assert_eq!(refusal("2025-10-08", "daily until 2025-10-08"), None);
    assert_eq!(refusal("2025-10-10", "weekdays 999 times"), None);
}

#[test]
fn each_cap_takes_a_changed_value_at_the_limit_and_refuses_one_more() {
    let one = ctx(FileMode::EditOne);
    let saved =
        |from: &str, to: String| changes(&budget(), &edited(&budget(), &one, from, &to), &one);
    let at_cap = "x".repeat(MAX_FIELD_CHARS);
    let over = "x".repeat(MAX_FIELD_CHARS + 1);
    let title = |value: &str| saved("Title: Budget sync", format!("Title: {value}"));
    assert!(matches!(title(&at_cap), Ok(Outcome::Changed(_))));
    assert_eq!(title(&over), Err(value_error(LONG_TITLE)));
    assert_eq!(title(""), Err(value_error(NO_TITLE)));
    let place = |value: &str| saved("Where: Room 4", format!("Where: {value}"));
    assert!(matches!(place(&at_cap), Ok(Outcome::Changed(_))));
    assert_eq!(place(&over), Err(value_error(LONG_PLACE)));
    let description = |bytes: usize| saved("Agenda in the doc.", "é".repeat(bytes / 2));
    assert!(matches!(
        description(MAX_DESCRIPTION_BYTES),
        Ok(Outcome::Changed(_))
    ));
    assert_eq!(
        description(MAX_DESCRIPTION_BYTES + 2),
        Err(value_error(LONG_DESCRIPTION))
    );
}

#[test]
fn with_201_guests_a_removal_is_taken_and_an_addition_refused() {
    let one = ctx(FileMode::EditOne);
    let removal = edited(&stored(), &one, "guest1@example.com, ", "");
    let expected = EventChanges {
        removed: vec![shown("guest1@example.com")],
        ..EventChanges::default()
    };
    assert_eq!(changed(&stored(), &removal, &one), expected);
    let addition = edited(&stored(), &one, "Guests: ", "Guests: new@example.com, ");
    let refusal = changes(&stored(), &addition, &one);
    assert_eq!(refusal, Err(value_error(TOO_MANY_GUESTS)));
}

#[test]
fn the_guest_cap_counts_the_guests_the_file_lists() {
    let one = ctx(FileMode::EditOne);
    let mut shown_event = budget();
    shown_event.attendees = guests(199);
    shown_event.attendees.push(guest(OWN, None, Role::Required));
    shown_event
        .attendees
        .push(guest("room@example.com", None, Role::Resource));
    let add = |shown: &EventDetail, entries: &str| {
        let saved = edited(shown, &one, "Optional:", &format!("Optional: {entries}"));
        changes(shown, &saved, &one)
    };
    let two = "new1@example.com, new2@example.com";
    assert!(matches!(
        add(&shown_event, "new1@example.com"),
        Ok(Outcome::Changed(_))
    ));
    assert_eq!(add(&shown_event, two), Err(value_error(TOO_MANY_GUESTS)));
    shown_event.attendees_left_out = 3;
    assert!(matches!(
        add(&shown_event, "new1@example.com"),
        Ok(Outcome::Changed(_))
    ));
}

#[test]
fn the_account_is_dropped_and_an_address_in_both_lists_is_refused() {
    let one = ctx(FileMode::EditOne);
    let lists = "Guests: sam@example.com, Dana Reyes <dana@example.com>\nOptional:";
    let saved = |shown: &EventDetail, guests: &str, optional: &str| {
        let to = format!(
            "Guests: sam@example.com, Dana Reyes <dana@example.com>{guests}\nOptional: {optional}"
        );
        changes(shown, &edited(shown, &one, lists, &to), &one)
    };
    let mine = saved(&budget(), ", Me <ME@example.com>", "me@example.com");
    assert_eq!(mine, Ok(Outcome::Unchanged));
    let both = saved(&budget(), ", lee@example.com", "Lee <LEE@example.com>");
    assert_eq!(both, Err(value_error(&both_roles("lee@example.com"))));
    let moved_twice = saved(&budget(), "", "sam@example.com");
    assert_eq!(
        moved_twice,
        Err(value_error(&both_roles("sam@example.com")))
    );
    let mut exchange = budget();
    exchange.attendees.push(guest(X500, None, Role::Required));
    let in_optional = edited(&exchange, &one, "Optional:", &format!("Optional: {X500}"));
    let unnamed = changes(&exchange, &in_optional, &one);
    let words = "An address is in Guests and Optional; keep it in one.";
    assert_eq!(unnamed, Err(value_error(words)));
    let mut stored_twice = budget();
    stored_twice
        .attendees
        .push(guest("sam@example.com", None, Role::Optional));
    let kept = edited(
        &stored_twice,
        &one,
        "Title: Budget sync",
        "Title: Budget review",
    );
    assert!(matches!(
        changes(&stored_twice, &kept, &one),
        Ok(Outcome::Changed(_))
    ));
}

#[test]
fn an_added_guest_mail_refuses_is_refused_without_its_text() {
    let one = ctx(FileMode::EditOne);
    let entry = "Pat <pat at example>";
    let saved = edited(&budget(), &one, "Optional:", &format!("Optional: {entry}"));
    let why = parse_recipient(entry).expect_err("mail refuses it");
    let refusal = changes(&budget(), &saved, &one).expect_err("refused");
    assert_eq!(refusal, value_error(&refused_guest(Role::Optional, &why)));
    assert!(!refusal.message.contains("pat"), "{}", refusal.message);
}

#[test]
fn an_occurrence_keeps_its_form_and_a_lone_event_may_switch() {
    let one = ctx(FileMode::EditOne);
    let mut occurrence = budget();
    occurrence.event.recurring = true;
    let times = "Start: 2025-10-08 08:30\nEnd: 2025-10-08 09:00";
    let to_days = |shown| edited(shown, &one, times, "Start: 2025-10-08\nEnd: 2025-10-08");
    let switched = changes(&occurrence, &to_days(&occurrence), &one);
    assert_eq!(switched, Err(value_error(OCCURRENCE_SWITCH)));
    assert!(matches!(
        changes(&budget(), &to_days(&budget()), &one),
        Ok(Outcome::Changed(_))
    ));
    let mut day = event("Offsite", all_day("2025-10-08", "2025-10-09"));
    day.event.recurring = true;
    let day_times = "Start: 2025-10-08\nEnd: 2025-10-08";
    let to_time = edited(
        &day,
        &one,
        day_times,
        "Start: 2025-10-08 10:00\nEnd: 2025-10-08 11:00",
    );
    assert_eq!(
        changes(&day, &to_time, &one),
        Err(value_error(OCCURRENCE_SWITCH))
    );
    let moved = edited(
        &occurrence,
        &one,
        "Start: 2025-10-08 08:30",
        "Start: 2025-10-08 08:00",
    );
    assert!(matches!(
        changes(&occurrence, &moved, &one),
        Ok(Outcome::Changed(_))
    ));
}

#[test]
fn a_description_rail_cut_cannot_change_but_the_title_can() {
    let one = ctx(FileMode::EditOne);
    let mut cut = budget();
    cut.body_cut = true;
    let described = edited(&cut, &one, "Agenda in the doc.", "Agenda moved.");
    let google = "This event's description is longer than Rail shows, so Rail cannot change it; \
                  change it in Google Calendar.";
    assert_eq!(
        cut_refusal(CutField::Description, AccountKind::Gmail),
        google
    );
    assert_eq!(changes(&cut, &described, &one), Err(value_error(google)));
    let outlook = FileContext {
        provider: AccountKind::M365,
        ..one.clone()
    };
    let words = cut_refusal(CutField::Description, AccountKind::M365);
    assert!(words.ends_with("change it in Outlook."), "{words}");
    assert_eq!(
        changes(&cut, &described, &outlook),
        Err(value_error(&words))
    );
    let retitled = edited(&cut, &one, "Title: Budget sync", "Title: Budget review");
    let expected = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        ..EventChanges::default()
    };
    assert_eq!(changed(&cut, &retitled, &one), expected);
}

#[test]
fn a_zone_rail_cannot_read_leaves_the_times_out_and_refuses_a_change() {
    let lost = FileContext {
        zone: "Mars/Olympus".into(),
        ..ctx(FileMode::EditOne)
    };
    let file = render(&budget(), &lost);
    assert!(!file.contains("Start:") && !file.contains("End:"), "{file}");
    assert_eq!(changes(&budget(), &file, &lost), Ok(Outcome::Unchanged));
    let retitled = file.replacen("Title: Budget sync", "Title: Budget review", 1);
    let words = event_zone("Mars/Olympus").expect_err("an unknown zone");
    assert_eq!(
        changes(&budget(), &retitled, &lost),
        Err(value_error(&words))
    );
}
