//! A change's guests, judged against the guests the event shows: its whole attendee list as a
//! read draws it (a waiting change's guests included), not cut to a reply's size, leaving out
//! rooms and the account's own address. A guest change that changes nothing there is dropped,
//! as the send drops it, so a sync between opening and saving the event file never refuses a
//! save. Addresses compare without regard to ASCII case. No refusal quotes an address: the
//! removed and moved ones are the provider's text.

use std::collections::HashSet;

use super::calendar_edit_checks::invalid;
use crate::calendar::event::EventChanges;
use crate::calendar::event_rules::check_guest_count;
use crate::calendar::model::{Attendee, Role};
use crate::ops::{NAMED_TWICE, OpError};

/// A change that is left with nothing to change.
const NOTHING_TO_CHANGE: &str = "Nothing to change.";

/// The guests a change can name: every attendee but rooms and the account's own address `own`.
fn shown_guests<'a>(attendees: &'a [Attendee], own: &str) -> Vec<&'a Attendee> {
    (attendees.iter())
        .filter(|a| a.role != Role::Resource && !a.address.eq_ignore_ascii_case(own))
        .collect()
}

/// `changes` with the guest changes that change nothing on `attendees` dropped: the account's
/// own address added, an address added that is there with that role, an address removed or
/// moved that is not there, and a move to the role an address has. An address added that is
/// there with the other role stays: the provider sets its role.
///
/// # Errors
/// `InvalidInput` for an address named more than once among the added, removed and moved
/// guests, then for a change left with nothing to change.
pub(super) fn guest_changes(
    changes: EventChanges,
    attendees: &[Attendee],
    own: &str,
) -> Result<EventChanges, OpError> {
    if named_twice(&changes) {
        return Err(invalid(NAMED_TWICE));
    }
    let shown = shown_guests(attendees, own);
    let role_of = |address: &str| {
        let found = shown
            .iter()
            .find(|a| a.address.eq_ignore_ascii_case(address));
        found.map(|a| a.role)
    };
    let added = (changes.added.into_iter())
        .filter(|g| !g.address.eq_ignore_ascii_case(own) && role_of(&g.address) != Some(g.role))
        .collect();
    let removed = (changes.removed.into_iter())
        .filter(|address| role_of(address.get()).is_some())
        .collect();
    let role_changed = (changes.role_changed.into_iter())
        .filter(|moved| role_of(moved.address.get()).is_some_and(|role| role != moved.role))
        .collect();
    let kept = EventChanges {
        added,
        removed,
        role_changed,
        ..changes
    };
    if kept.is_empty() {
        return Err(invalid(NOTHING_TO_CHANGE));
    }
    Ok(kept)
}

/// Whether one address is named twice among the added, removed and moved guests.
fn named_twice(changes: &EventChanges) -> bool {
    let added = changes.added.iter().map(|g| g.address.as_str());
    let removed = changes.removed.iter().map(|address| address.get().as_str());
    let moved = changes
        .role_changed
        .iter()
        .map(|m| m.address.get().as_str());
    let mut seen = HashSet::new();
    (added.chain(removed).chain(moved)).any(|address| !seen.insert(address.to_ascii_lowercase()))
}

/// The guest cap, for a change that adds a guest the event does not show yet: the shown guests
/// less the removed ones, with the added ones, as `guest_count` counts them. A change that adds
/// no new guest is never refused for the count.
///
/// # Errors
/// `InvalidInput`, with the cap's words.
pub(super) fn guest_cap(
    changes: &EventChanges,
    attendees: &[Attendee],
    own: &str,
) -> Result<(), OpError> {
    let shown = shown_guests(attendees, own);
    let listed = |address: &str| {
        shown
            .iter()
            .any(|a| a.address.eq_ignore_ascii_case(address))
    };
    let new: Vec<_> = (changes.added.iter())
        .filter(|g| !listed(&g.address))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    let gone = |a: &&Attendee| {
        (changes.removed.iter()).any(|address| a.address.eq_ignore_ascii_case(address.get()))
    };
    let kept = (shown.iter())
        .filter(|a| !gone(a))
        .map(|a| (a.address.as_str(), a.role));
    let entries = kept.chain(new.iter().map(|g| (g.address.as_str(), g.role)));
    check_guest_count(entries, own).map_err(invalid)
}
