//! What a saved event file changes beyond one header: a half of the times kept, headers left
//! out, values given beside the event's own, days past the range, and the order of refusals.

use rail_core::calendar::event_rules::{LINK_KEPT, refused_guest};
use rail_core::calendar::model::Role;
use rail_core::config::AccountKind;
use rail_core::ops::{
    CutField, EventChanges, EventDetail, TimesChange, cut_refusal, parse_recipient,
};

use super::changes::{changes, draft};
use super::tests::{budget, changed, ctx, event, guest, line_error, timed, value_error};
use super::values_tests::{edited, offsite, text, timed_times};
use super::{FileMode, Outcome};

/// The words refusing days Rail cannot hold.
const OUT_OF_RANGE: &str = "The days are outside the range of dates Rail handles.";

#[test]
fn moving_only_the_start_keeps_the_seconds_of_the_end() {
    let one = ctx(FileMode::EditOne);
    let shown_event = event(
        "Budget sync",
        timed("2025-10-08T08:30", "2025-10-08T09:00:30"),
    );
    let saved = edited(
        &shown_event,
        &one,
        "Start: 2025-10-08 08:30",
        "Start: 2025-10-08 08:00",
    );
    let expected = TimesChange {
        before: timed_times("2025-10-08T08:30", "2025-10-08T09:00:30"),
        after: timed_times("2025-10-08T08:00", "2025-10-08T09:00:30"),
    };
    assert_eq!(changed(&shown_event, &saved, &one).times, Some(expected));
}

/// `budget()` with an optional guest.
fn with_optional() -> EventDetail {
    let mut shown_event = budget();
    let lee = guest("lee@example.com", Some("Lee"), Role::Optional);
    shown_event.attendees.push(lee);
    shown_event
}

#[test]
fn a_guest_list_or_a_time_left_out_of_an_edit_keeps_the_events_value() {
    let (shown_event, one) = (with_optional(), ctx(FileMode::EditOne));
    let lines = [
        "Guests: sam@example.com, Dana Reyes <dana@example.com>\n",
        "Optional: Lee <lee@example.com>\n",
        "Start: 2025-10-08 08:30\n",
        "End: 2025-10-08 09:00\n",
    ];
    for line in lines {
        let left_out = edited(&shown_event, &one, line, "");
        let outcome = changes(&shown_event, &left_out, &one);
        assert_eq!(outcome, Ok(Outcome::Unchanged), "{line}");
    }
    let retitled = edited(
        &shown_event,
        &one,
        "Title: Budget sync",
        "Title: Budget review",
    );
    let without_guests = retitled.replacen(lines[0], "", 1);
    let title = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        ..EventChanges::default()
    };
    assert_eq!(changed(&shown_event, &without_guests, &one), title);
}

#[test]
fn a_changed_place_or_description_is_given_beside_the_value_the_event_holds() {
    let one = ctx(FileMode::EditOne);
    let mut shown_event = budget();
    shown_event.event.location = Some("Room\n4".into());
    shown_event.body = Some("Agenda\r\nNotes\r\n".into());
    let placed = edited(&shown_event, &one, "Where: Room 4", "Where: Room 9");
    let place = changed(&shown_event, &placed, &one).place;
    assert_eq!(place, Some(text("Room\n4", "Room 9")));
    let described = edited(&shown_event, &one, "Agenda\nNotes\n", "Agenda moved.");
    let description = changed(&shown_event, &described, &one).description;
    let before = "Agenda\r\nNotes\r\n";
    assert_eq!(description, Some(text(before, "Agenda moved.")));
}

#[test]
fn a_last_day_with_no_day_after_it_is_refused_as_out_of_range() {
    let create = ctx(FileMode::Create);
    let made = draft(
        "Title: Offsite\nStart: 9999-12-31\nEnd: 9999-12-31\n",
        &create,
    );
    assert_eq!(made.err(), Some(value_error(OUT_OF_RANGE)));
    let one = ctx(FileMode::EditOne);
    let saved = edited(&offsite(), &one, "End: 2025-10-09", "End: 9999-12-31");
    let refusal = changes(&offsite(), &saved, &one);
    assert_eq!(refusal, Err(value_error(OUT_OF_RANGE)));
}

#[test]
fn a_meeting_line_added_to_an_event_with_a_link_is_refused_with_its_line() {
    let one = ctx(FileMode::EditOne);
    let mut linked = budget();
    linked.event.join_url = Some("https://meet.example.com/abc".into());
    let saved = edited(&linked, &one, "Optional:\n", "Optional:\nMeeting: meet\n");
    let refusal = changes(&linked, &saved, &one);
    assert_eq!(refusal, Err(line_error(7, LINK_KEPT)));
}

#[test]
fn a_changed_description_rail_cut_is_refused_before_a_blank_title() {
    let one = ctx(FileMode::EditOne);
    let mut cut = budget();
    cut.body_cut = true;
    let described = edited(&cut, &one, "Agenda in the doc.", "Agenda moved.");
    let saved = described.replacen("Title: Budget sync", "Title:", 1);
    let words = cut_refusal(CutField::Description, AccountKind::Gmail);
    assert_eq!(changes(&cut, &saved, &one), Err(value_error(&words)));
}

#[test]
fn a_new_event_with_a_bad_guest_and_no_title_is_refused_for_the_guest() {
    let create = ctx(FileMode::Create);
    let entry = "Pat <pat at example>";
    let text = format!("Start: 2025-10-08\nEnd: 2025-10-08\nGuests: {entry}\n");
    let why = parse_recipient(entry).expect_err("mail refuses it");
    let words = refused_guest(Role::Required, &why);
    assert_eq!(draft(&text, &create).err(), Some(value_error(&words)));
}
