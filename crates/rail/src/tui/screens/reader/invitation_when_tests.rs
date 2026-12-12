//! The When row in the calendar's words, on the fixed clock: timed and all-day times, and a
//! wall clock Rail cannot place, which keeps its zone's name as the invitation gave it.

use rail_core::ops::InvitationStart;
use rail_core::store::invitation_view::InvitationView;

use super::tests::{KEY_HINT, MEETING_SECS, STARTS, WIDE, request, rows, text};

/// The When row's words for `when`, recurring or not; `None` when there is no When row.
fn when_row(when: Option<InvitationStart>, recurring: bool) -> Option<String> {
    let view = InvitationView {
        when,
        recurring,
        ..request()
    };
    let rows = rows(view, Some(KEY_HINT), WIDE);
    rows.iter()
        .find_map(|r| r.strip_prefix("When: "))
        .map(str::to_string)
}

fn all_day(start: &str, end: &str) -> InvitationStart {
    InvitationStart::AllDay {
        start_date: start.to_string(),
        end_date: end.to_string(),
    }
}

/// A wall clock as the store keeps it when the zone is unknown.
fn wall(at: &str) -> InvitationStart {
    InvitationStart::Text { text: text(at) }
}

#[test]
fn timed_and_all_day_times_read_as_the_calendar_writes_them() {
    let one_day = when_row(Some(all_day("2025-10-11", "2025-10-12")), false);
    assert_eq!(one_day.as_deref(), Some("Sat 11 Oct 2025, all day"));
    let three_days = when_row(Some(all_day("2025-10-11", "2025-10-14")), false);
    let words = "Sat 11 Oct 2025 to Mon 13 Oct 2025, all day";
    assert_eq!(three_days.as_deref(), Some(words));
    let timed = InvitationStart::Timed {
        starts_at: STARTS,
        ends_at: STARTS + MEETING_SECS,
    };
    let repeating = when_row(Some(timed), true);
    let words = "Fri 10 Oct 2025, 13:40 to 14:10, repeats";
    assert_eq!(repeating.as_deref(), Some(words));
}

#[test]
fn a_wall_clock_keeps_its_zone_and_other_text_or_none_is_left_as_it_is() {
    let cases = [
        (
            "2025-10-08 08:30 Pacific Standard Time",
            false,
            "Wed 8 Oct 2025, 08:30 (Pacific Standard Time)",
        ),
        ("2025-10-08 08:30", true, "Wed 8 Oct 2025, 08:30, repeats"),
        (
            "8 October, half past eight",
            false,
            "8 October, half past eight",
        ),
    ];
    for (at, recurring, words) in cases {
        assert_eq!(
            when_row(Some(wall(at)), recurring).as_deref(),
            Some(words),
            "{at}"
        );
    }
    assert_eq!(when_row(None, false), None);
}

#[test]
fn a_zone_name_that_brings_its_own_parentheses_gets_no_second_pair() {
    let at = "2025-10-08 09:00 (UTC-05:00) Eastern Time (US & Canada)";
    let words = "Wed 8 Oct 2025, 09:00 (UTC-05:00) Eastern Time (US & Canada)";
    assert_eq!(when_row(Some(wall(at)), false).as_deref(), Some(words));
}
