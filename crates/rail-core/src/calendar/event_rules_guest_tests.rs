//! The guest rules of a new event: rooms, what mail would refuse, the account's own address,
//! repeats, an address in both lists, and the guest cap and count.

use super::event::{EventDraft, Guest};
use super::event_rules::{
    MAX_GUESTS, check_guest, check_guest_count, checked_draft, guest_count, guest_list,
};
use super::event_rules_tests::{
    DANA, LOS_ANGELES, OWN, ROOM, TOO_MANY, crowd, draft, guest, refused,
};
use super::model::Role;
use crate::ops::drafts::MAX_NAME_CHARS;

fn entries(guests: &[Guest]) -> impl Iterator<Item = (&str, Role)> {
    guests
        .iter()
        .map(|guest| (guest.address.as_str(), guest.role))
}

#[test]
fn a_room_is_not_added_as_a_guest() {
    let room = guest("room4@example.com", Some("Room 4"), Role::Resource);

    assert_eq!(check_guest(&room), refused(ROOM));
}

#[test]
fn a_guest_mail_would_refuse_is_refused_in_words_that_quote_nothing() {
    let x500 = "/o=exchangelabs/ou=x/cn=recipients/cn=a1b2";
    let cases = [
        (
            guest(DANA, Some("Dana\u{7} Reyes"), Role::Required),
            "Guests: an address holds a control or format character",
        ),
        (
            guest(DANA, Some("Dana \"D\" Reyes"), Role::Optional),
            "Optional: a name holds a quote, a backslash or an angle bracket",
        ),
        (
            guest(x500, None, Role::Required),
            "Guests: an address has no @",
        ),
        (
            guest("Dana <dana@example.com>", None, Role::Optional),
            "Optional: an address is malformed",
        ),
        (
            guest(" dana@example.com", None, Role::Required),
            "Guests: an address is malformed",
        ),
    ];

    for (added, words) in cases {
        let expected = format!("Rail cannot add a guest in {words}");
        assert_eq!(check_guest(&added), refused(&expected));
    }
    let named = guest(DANA, Some("Reyes, Dana"), Role::Optional);
    assert_eq!(check_guest(&named), Ok(named.clone()));
    let bare = guest(DANA, None, Role::Required);
    assert_eq!(check_guest(&bare), Ok(bare.clone()));
}

#[test]
fn a_guest_comes_back_with_the_name_mail_reads() {
    let blank = guest(DANA, Some("   "), Role::Optional);
    let padded = guest(DANA, Some("  Dana  "), Role::Required);
    let sam = guest("sam@example.com", Some(" Sam Roe  "), Role::Optional);
    let sent = EventDraft {
        guests: vec![blank.clone(), sam],
        ..draft()
    };

    let checked = checked_draft(&sent, LOS_ANGELES, OWN).map(|draft| draft.guests);

    assert_eq!(check_guest(&blank), Ok(guest(DANA, None, Role::Optional)));
    let dana = guest(DANA, Some("Dana"), Role::Required);
    assert_eq!(check_guest(&padded), Ok(dana));
    let read_sam = guest("sam@example.com", Some("Sam Roe"), Role::Optional);
    assert_eq!(
        checked,
        Ok(vec![guest(DANA, None, Role::Optional), read_sam])
    );
}

#[test]
fn a_guest_name_takes_mails_200_characters_and_refuses_201() {
    let named = |chars: usize| guest(DANA, Some(&"n".repeat(chars)), Role::Required);

    assert_eq!(MAX_NAME_CHARS, 200);
    assert_eq!(
        check_guest(&named(MAX_NAME_CHARS)),
        Ok(named(MAX_NAME_CHARS))
    );
    assert_eq!(
        check_guest(&named(MAX_NAME_CHARS + 1)),
        refused("Rail cannot add a guest in Guests: a name is longer than 200 characters")
    );
}

/// The account's own address, here in both lists, is dropped from both, not refused.
#[test]
fn the_accounts_own_address_and_a_repeat_in_one_list_are_dropped_whatever_their_case() {
    let guests = [
        guest("a@x.com", None, Role::Required),
        guest("Me@Example.COM", Some("Me"), Role::Optional),
        guest("A@x.com", Some("A"), Role::Required),
        guest("ME@example.com", None, Role::Required),
    ];

    let kept = guest_list(&guests, OWN);

    assert_eq!(kept, Ok(vec![guest("a@x.com", None, Role::Required)]));
}

#[test]
fn an_address_in_both_guests_and_optional_is_refused() {
    let guests = [
        guest("sam@example.com", None, Role::Optional),
        guest(DANA, None, Role::Required),
        guest("DANA@example.com", Some("Dana"), Role::Optional),
    ];

    assert_eq!(
        guest_list(&guests, OWN),
        refused("dana@example.com is in Guests and Optional; keep it in one.")
    );
}

#[test]
fn a_new_event_takes_200_guests_and_refuses_201() {
    let with = |guests| EventDraft { guests, ..draft() };
    let own_and_a_repeat = vec![
        guest("ME@example.com", None, Role::Required),
        guest("GUEST0@example.com", None, Role::Required),
    ];
    let own_too = [crowd(MAX_GUESTS), own_and_a_repeat].concat();

    let count = |draft: EventDraft| checked_draft(&draft, LOS_ANGELES, OWN).map(|d| d.guests.len());

    assert_eq!(count(with(crowd(MAX_GUESTS))), Ok(200));
    assert_eq!(count(with(own_too)), Ok(200));
    assert_eq!(count(with(crowd(MAX_GUESTS + 1))), refused(TOO_MANY));
}

#[test]
fn the_guest_count_leaves_out_rooms_and_the_accounts_own_address() {
    let room = guest("room4@example.com", Some("Room 4"), Role::Resource);
    let own = guest("ME@EXAMPLE.COM", None, Role::Optional);
    let list = [crowd(199), vec![room, own]].concat();
    let two_more = [list.clone(), crowd(201).split_off(199)].concat();
    let repeated = [
        guest("a@x.com", None, Role::Required),
        guest("A@x.com", None, Role::Required),
    ];

    assert_eq!(guest_count(entries(&repeated), OWN), 2, "as given");
    assert_eq!(guest_count(entries(&list), OWN), 199);
    assert_eq!(check_guest_count(entries(&list), OWN), Ok(()));
    assert_eq!(guest_count(entries(&two_more), OWN), 201);
    assert_eq!(
        check_guest_count(entries(&two_more), OWN),
        refused(TOO_MANY)
    );
}
