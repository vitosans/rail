//! A failed change opened again: each half of its times judged on its own, and the meeting and
//! the place it asked for written back.

use rail_core::calendar::event_rules::END_BEFORE_START;
use rail_core::calendar::model::Role;
use rail_core::ops::{EventChanges, EventDetail, MeetingKind, TimesChange};

use super::FileMode;
use super::changes::{changes, reopen};
use super::tests::{all_day, budget, changed, ctx, guest, parsed, timed, value_error};
use super::values_tests::{days, edited, offsite, timed_times};

/// The change that failed: the file of `shown_event` with `from` written as `to`.
fn failed(shown_event: &EventDetail, from: &str, to: &str) -> EventChanges {
    let one = ctx(FileMode::EditOne);
    changed(shown_event, &edited(shown_event, &one, from, to), &one)
}

#[test]
fn a_failed_change_that_moved_only_the_end_shows_the_start_the_event_has_now() {
    let one = ctx(FileMode::EditOne);
    let end_moved = failed(&budget(), "End: 2025-10-08 09:00", "End: 2025-10-08 09:30");
    let mut fresh = budget();
    fresh.event.when = timed("2025-10-08T08:00", "2025-10-08T09:00");
    let reopened = reopen(&fresh, &end_moved, &one);
    let times = "\nStart: 2025-10-08 08:00\nEnd: 2025-10-08 09:30\n";
    assert!(reopened.contains(times), "{reopened}");
    let expected = TimesChange {
        before: timed_times("2025-10-08T08:00", "2025-10-08T09:00"),
        after: timed_times("2025-10-08T08:00", "2025-10-08T09:30"),
    };
    assert_eq!(changed(&fresh, &reopened, &one).times, Some(expected));
}

#[test]
fn a_failed_change_that_moved_only_the_last_day_shows_the_first_day_the_event_has_now() {
    let one = ctx(FileMode::EditOne);
    let end_moved = failed(&offsite(), "End: 2025-10-09", "End: 2025-10-11");
    let mut fresh = offsite();
    fresh.event.when = all_day("2025-10-07", "2025-10-10");
    let reopened = reopen(&fresh, &end_moved, &one);
    assert!(
        reopened.contains("\nStart: 2025-10-07\nEnd: 2025-10-11\n"),
        "{reopened}"
    );
    let expected = TimesChange {
        before: days("2025-10-07", "2025-10-10"),
        after: days("2025-10-07", "2025-10-12"),
    };
    assert_eq!(changed(&fresh, &reopened, &one).times, Some(expected));
}

#[test]
fn a_failed_change_that_moved_only_the_start_shows_the_end_the_event_has_now() {
    let one = ctx(FileMode::EditOne);
    let start_moved = failed(
        &budget(),
        "Start: 2025-10-08 08:30",
        "Start: 2025-10-08 08:00",
    );
    let mut fresh = budget();
    fresh.event.when = timed("2025-10-08T08:30:30", "2025-10-08T09:30");
    let reopened = reopen(&fresh, &start_moved, &one);
    let times = "\nStart: 2025-10-08 08:00\nEnd: 2025-10-08 09:30\n";
    assert!(reopened.contains(times), "{reopened}");
}

#[test]
fn a_failed_new_first_day_is_shown_over_a_first_day_moved_since() {
    let one = ctx(FileMode::EditOne);
    let start_moved = failed(&offsite(), "Start: 2025-10-08", "Start: 2025-10-06");
    let mut fresh = offsite();
    fresh.event.when = all_day("2025-10-07", "2025-10-10");
    let reopened = reopen(&fresh, &start_moved, &one);
    let days = "\nStart: 2025-10-06\nEnd: 2025-10-09\n";
    assert!(reopened.contains(days), "{reopened}");
}

#[test]
fn a_failed_change_that_moved_only_the_first_day_shows_the_last_day_the_event_has_now() {
    let one = ctx(FileMode::EditOne);
    let start_moved = failed(&offsite(), "Start: 2025-10-08", "Start: 2025-10-06");
    let mut fresh = offsite();
    fresh.event.when = all_day("2025-10-08", "2025-10-12");
    let reopened = reopen(&fresh, &start_moved, &one);
    let days = "\nStart: 2025-10-06\nEnd: 2025-10-11\n";
    assert!(reopened.contains(days), "{reopened}");
}

#[test]
fn a_failed_switch_to_whole_days_is_written_back_whole() {
    let one = ctx(FileMode::EditOne);
    let times = "Start: 2025-10-08 08:30\nEnd: 2025-10-08 09:00";
    let to_days = failed(&budget(), times, "Start: 2025-10-08\nEnd: 2025-10-09");
    let mut fresh = budget();
    fresh.event.when = timed("2025-10-08T09:00", "2025-10-08T10:00");
    let reopened = reopen(&fresh, &to_days, &one);
    let days = "\nStart: 2025-10-08\nEnd: 2025-10-09\n";
    assert!(reopened.contains(days), "{reopened}");
}

#[test]
fn a_failed_end_before_the_start_the_event_has_now_is_shown_and_refused() {
    let one = ctx(FileMode::EditOne);
    let end_moved = failed(&budget(), "End: 2025-10-08 09:00", "End: 2025-10-08 09:30");
    let mut fresh = budget();
    fresh.event.when = timed("2025-10-08T10:00", "2025-10-08T11:00");
    let reopened = reopen(&fresh, &end_moved, &one);
    let times = "\nStart: 2025-10-08 10:00\nEnd: 2025-10-08 09:30\n";
    assert!(reopened.contains(times), "{reopened}");
    let refusal = changes(&fresh, &reopened, &one);
    assert_eq!(refusal, Err(value_error(END_BEFORE_START)));
    assert_eq!(END_BEFORE_START, "End must come after Start.");
}

#[test]
fn each_meeting_word_is_read_and_a_failed_teams_meeting_is_written_back() {
    let one = ctx(FileMode::EditOne);
    let teams = parsed("Meeting: teams\n", &one, false);
    assert_eq!(teams.meeting, Some(MeetingKind::Teams));
    let meet = parsed("Meeting: meet\n", &one, false);
    assert_eq!(meet.meeting, Some(MeetingKind::Meet));
    let asked = failed(&budget(), "Meeting: no", "Meeting: teams");
    assert_eq!(asked.meeting, Some(MeetingKind::Teams));
    let reopened = reopen(&budget(), &asked, &one);
    assert!(reopened.contains("\nMeeting: teams\n"), "{reopened}");
}

#[test]
fn a_guest_left_out_of_the_file_stays_out_when_a_failed_change_removed_the_one_listed() {
    let one = ctx(FileMode::EditOne);
    let mut fresh = budget();
    (fresh.attendees).push(guest("sam@example.com ", None, Role::Optional));
    let removed = failed(&fresh, "Guests: sam@example.com, ", "Guests: ");
    let reopened = reopen(&fresh, &removed, &one);
    assert!(reopened.contains("\nOptional:\n"), "{reopened}");
    assert_eq!(changed(&fresh, &reopened, &one), removed);
}

#[test]
fn a_failed_new_place_is_written_back() {
    let one = ctx(FileMode::EditOne);
    let moved = failed(&budget(), "Where: Room 4", "Where: Room 9");
    let reopened = reopen(&budget(), &moved, &one);
    assert!(reopened.contains("\nWhere: Room 9\n"), "{reopened}");
}
