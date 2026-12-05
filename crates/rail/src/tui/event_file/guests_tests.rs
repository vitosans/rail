//! The guests an event file lists and reads back: addresses read back as Rail wrote them, guests
//! left out of the file, letter case, quoted names, and the guest cap.

use rail_core::calendar::event_rules::TOO_MANY_GUESTS;
use rail_core::calendar::model::Role;
use rail_core::ops::{EventChanges, EventDetail, RoleChange};

use super::changes::changes;
use super::tests::{OWN, budget, changed, ctx, guest, stored, value_error};
use super::values_tests::{edited, guests, shown, text};
use super::{FileMode, Outcome, render};

/// The Guests line of `budget()`'s file.
const BUDGET_GUESTS: &str = "Guests: sam@example.com, Dana Reyes <dana@example.com>";

/// `budget()` with one more guest.
fn with_guest(address: &str, name: Option<&str>, role: Role) -> EventDetail {
    let mut shown_event = budget();
    shown_event.attendees.push(guest(address, name, role));
    shown_event
}

/// The Guests and Optional lines of the file of `shown_event`.
fn guest_lines(shown_event: &EventDetail) -> Vec<String> {
    let file = render(shown_event, &ctx(FileMode::EditOne));
    (file.lines())
        .filter(|line| line.starts_with("Guests:") || line.starts_with("Optional:"))
        .map(str::to_string)
        .collect()
}

/// An untouched save of the file of `shown_event` changes nothing, and a new title alongside
/// changes the title alone.
fn assert_only_the_edit_changes(shown_event: &EventDetail) {
    let one = ctx(FileMode::EditOne);
    let file = render(shown_event, &one);
    let untouched = changes(shown_event, &file, &one);
    assert_eq!(untouched, Ok(Outcome::Unchanged), "{file:?}");
    let retitled = edited(
        shown_event,
        &one,
        "Title: Budget sync",
        "Title: Budget review",
    );
    let title = EventChanges {
        title: Some(text("Budget sync", "Budget review")),
        ..EventChanges::default()
    };
    assert_eq!(changed(shown_event, &retitled, &one), title, "{file:?}");
}

#[test]
fn an_address_ending_in_blanks_or_a_control_character_reads_back_as_rail_wrote_it() {
    for address in [
        "lee@example.com ",
        "lee@example.com\u{a0}",
        "lee@example.com\u{7}",
    ] {
        assert_only_the_edit_changes(&with_guest(address, None, Role::Optional));
    }
}

#[test]
fn a_named_guest_whose_address_holds_an_angle_bracket_reads_back_as_rail_wrote_it() {
    let shown_event = with_guest("a<lee@example.com", Some("Lee"), Role::Optional);
    assert_only_the_edit_changes(&shown_event);
}

#[test]
fn a_guest_whose_address_cannot_be_one_entry_is_left_out_of_the_file() {
    let kim = guest("kim@example.com", Some("Reyes, Kim"), Role::Required);
    let listed = format!("{BUDGET_GUESTS}, \"Reyes, Kim\" <kim@example.com>");
    for address in ["lee,kim@example.com", "lee\"@example.com", "   "] {
        let mut shown_event = with_guest(address, None, Role::Required);
        shown_event.attendees.push(kim.clone());
        let lines = guest_lines(&shown_event);
        assert_eq!(lines, [listed.as_str(), "Optional:"], "{address:?}");
        assert_only_the_edit_changes(&shown_event);
    }
}

#[test]
fn of_two_stored_addresses_that_read_back_alike_the_second_is_left_out_of_the_file() {
    let shown_event = with_guest("sam@example.com ", None, Role::Optional);
    assert_eq!(guest_lines(&shown_event), [BUDGET_GUESTS, "Optional:"]);
    assert_only_the_edit_changes(&shown_event);
}

#[test]
fn an_address_holding_a_line_break_is_written_on_one_line() {
    let shown_event = with_guest("lee@exa\nmple.com", None, Role::Optional);
    let lines = guest_lines(&shown_event);
    assert_eq!(lines, [BUDGET_GUESTS, "Optional: lee@exa mple.com"]);
    assert_only_the_edit_changes(&shown_event);
}

#[test]
fn a_guest_stored_in_both_lists_is_written_in_both() {
    let shown_event = with_guest("sam@example.com", None, Role::Optional);
    let lines = guest_lines(&shown_event);
    assert_eq!(lines, [BUDGET_GUESTS, "Optional: sam@example.com"]);
    assert_only_the_edit_changes(&shown_event);
}

#[test]
fn the_guest_cap_leaves_out_the_guests_the_file_leaves_out() {
    let one = ctx(FileMode::EditOne);
    let mut shown_event = budget();
    shown_event.attendees = guests(199);
    shown_event.attendees.extend([
        guest("kim,lee@example.com", None, Role::Required),
        guest("pat,ray@example.com", None, Role::Optional),
        guest(OWN, None, Role::Required),
        guest("room@example.com", None, Role::Resource),
    ]);
    assert_eq!(guest_lines(&shown_event)[1], "Optional:");
    let add = |entries: &str| {
        let saved = edited(
            &shown_event,
            &one,
            "Optional:",
            &format!("Optional: {entries}"),
        );
        changes(&shown_event, &saved, &one)
    };
    assert!(matches!(add("new1@example.com"), Ok(Outcome::Changed(_))));
    let two = add("new1@example.com, new2@example.com");
    assert_eq!(two, Err(value_error(TOO_MANY_GUESTS)));
}

#[test]
fn the_guest_cap_leaves_out_the_guests_a_save_removes() {
    let one = ctx(FileMode::EditOne);
    let mut shown_event = budget();
    shown_event.attendees = guests(200);
    shown_event.attendees.push(guest(OWN, None, Role::Required));
    (shown_event.attendees).push(guest("room@example.com", None, Role::Resource));
    let swap = |added: &str| {
        let without = edited(&shown_event, &one, "Guests: g1@example.com, ", "Guests: ");
        let saved = without.replacen("Optional:", &format!("Optional: {added}"), 1);
        changes(&shown_event, &saved, &one)
    };
    assert!(matches!(swap("new1@example.com"), Ok(Outcome::Changed(_))));
    let two = swap("new1@example.com, new2@example.com");
    assert_eq!(two, Err(value_error(TOO_MANY_GUESTS)));
}

#[test]
fn a_stored_address_matches_the_file_without_regard_to_letter_case() {
    let one = ctx(FileMode::EditOne);
    let mut shown_event = budget();
    shown_event.attendees[2] = guest("Dana@Example.com", Some("Dana Reyes"), Role::Required);
    let file = render(&shown_event, &one);
    assert_eq!(changes(&shown_event, &file, &one), Ok(Outcome::Unchanged));
    let lower = edited(
        &shown_event,
        &one,
        "<Dana@Example.com>",
        "<dana@example.com>",
    );
    assert_eq!(changes(&shown_event, &lower, &one), Ok(Outcome::Unchanged));
    let moved = edited(
        &shown_event,
        &one,
        ", Dana Reyes <Dana@Example.com>\nOptional:",
        "\nOptional: dana@example.com",
    );
    let expected = EventChanges {
        role_changed: vec![RoleChange {
            address: shown("Dana@Example.com"),
            role: Role::Optional,
        }],
        ..EventChanges::default()
    };
    assert_eq!(changed(&shown_event, &moved, &one), expected);
}

#[test]
fn a_name_of_only_an_angle_bracket_is_quoted() {
    let mut shown_event = budget();
    shown_event.attendees = vec![
        guest("a@example.com", Some(">"), Role::Required),
        guest("b@example.com", Some("<"), Role::Optional),
    ];
    let lines = guest_lines(&shown_event);
    let quoted = [
        "Guests: \">\" <a@example.com>",
        "Optional: \"<\" <b@example.com>",
    ];
    assert_eq!(lines, quoted);
}

#[test]
fn a_named_guest_whose_name_holds_an_angle_bracket_reads_back_and_moves() {
    let one = ctx(FileMode::EditOne);
    let shown_event = with_guest("ann@example.com", Some("Ann <b"), Role::Required);
    let file = render(&shown_event, &one);
    assert_eq!(changes(&shown_event, &file, &one), Ok(Outcome::Unchanged));
    let moved = edited(
        &shown_event,
        &one,
        ", \"Ann <b\" <ann@example.com>\nOptional:",
        "\nOptional: ann@example.com",
    );
    let expected = EventChanges {
        role_changed: vec![RoleChange {
            address: shown("ann@example.com"),
            role: Role::Optional,
        }],
        ..EventChanges::default()
    };
    assert_eq!(changed(&shown_event, &moved, &one), expected);
}

#[test]
fn an_event_past_the_guest_cap_takes_a_change_that_adds_no_guest() {
    let one = ctx(FileMode::EditOne);
    let retitled = edited(&stored(), &one, "Title:", "Title: Budget review");
    let expected = EventChanges {
        title: Some(text("", "Budget review")),
        ..EventChanges::default()
    };
    assert_eq!(changed(&stored(), &retitled, &one), expected);
}
