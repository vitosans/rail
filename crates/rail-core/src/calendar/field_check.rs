//! Whether a change to one occurrence may still be sent, judged against a copy of the event
//! read just before: a changed field the copy still shows as the user saw it is sent, one the
//! copy already shows as changed is dropped, and one changed elsewhere since is a conflict.
//! Guests are set changes and never conflict. Pure: it reads no store and no provider type.

use super::event::{EventChanges, EventTimes, Guest, RoleChange, TextChange};
use super::event_rules::plain_description;
use super::model::{Attendee, RemoteEvent};
use super::provider_rules::change_with_join_text;
use crate::ops::Untrusted;

/// What a change to one occurrence sends, judged against a fresh copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldCheck {
    /// Send these changes: the ones the fresh copy does not show yet. Boxed: they are many
    /// times the size of the other answers.
    Send(Box<EventChanges>),
    /// The fresh copy already shows every change, so nothing is sent.
    AlreadyThere,
    /// These fields changed elsewhere after the change was made, in the order Rail names them.
    Conflict(Vec<ChangedField>),
}

/// A field the check compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangedField {
    Title,
    Place,
    Time,
    Description,
}

/// How one changed field stands in the fresh copy.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stand {
    /// As the user saw it: the change goes.
    Unchanged,
    /// As the change makes it: nothing to send.
    There,
    /// Something else: someone changed it since.
    Elsewhere,
}

/// How a field stands, from whether the fresh copy holds the change's new value and whether
/// it holds the one the user saw. A change whose two values are the same is already there.
fn stand(holds_after: bool, holds_before: bool) -> Stand {
    if holds_after {
        Stand::There
    } else if holds_before {
        Stand::Unchanged
    } else {
        Stand::Elsewhere
    }
}

/// `changes`, made from the version `base_etag`, judged against `fresh`, the event as read
/// now with its version `fresh_etag`. Equal versions (both given) send every change. Otherwise
/// title, place, times and description are each judged, an empty place or description the
/// same as none; a guest added with the role the fresh copy gives them, removed when not
/// there, or moved to the role they have or when not there is dropped; a meeting goes as
/// asked, since the provider judges whether the event has one. A new description is compared
/// as the provider reads it back (`read_back`); when the change adds a meeting and the copy
/// has one (`has_meeting`), also as the start of a body with the provider's join text after it.
#[must_use]
pub fn field_check(
    changes: &EventChanges,
    base_etag: Option<&str>,
    fresh: &RemoteEvent,
    fresh_etag: Option<&str>,
    read_back: &dyn Fn(&str) -> String,
    has_meeting: bool,
) -> FieldCheck {
    if base_etag.is_some() && base_etag == fresh_etag {
        return FieldCheck::Send(Box::new(changes.clone()));
    }
    let join_text = has_meeting && changes.meeting.is_some();
    let stands = field_stands(changes, fresh, read_back, join_text);
    let conflicts: Vec<ChangedField> = (stands.iter())
        .filter(|(_, stand)| *stand == Some(Stand::Elsewhere))
        .map(|(field, _)| *field)
        .collect();
    if !conflicts.is_empty() {
        return FieldCheck::Conflict(conflicts);
    }
    let goes = |field: ChangedField| stands.contains(&(field, Some(Stand::Unchanged)));
    let left = EventChanges {
        title: changes.title.clone().filter(|_| goes(ChangedField::Title)),
        place: changes.place.clone().filter(|_| goes(ChangedField::Place)),
        times: changes.times.clone().filter(|_| goes(ChangedField::Time)),
        description: (changes.description.clone()).filter(|_| goes(ChangedField::Description)),
        added: guests_to_add(&changes.added, &fresh.attendees),
        removed: guests_to_remove(&changes.removed, &fresh.attendees),
        role_changed: roles_to_change(&changes.role_changed, &fresh.attendees),
        meeting: changes.meeting,
    };
    if left.is_empty() {
        FieldCheck::AlreadyThere
    } else {
        FieldCheck::Send(Box::new(left))
    }
}

/// How each of the four fields stands in `fresh`, in the order Rail names them; `None` for a
/// field the change leaves alone. The description as `description_stand` judges it.
fn field_stands(
    changes: &EventChanges,
    fresh: &RemoteEvent,
    read_back: &dyn Fn(&str) -> String,
    join_text: bool,
) -> [(ChangedField, Option<Stand>); 4] {
    let place = fresh.location.as_deref().unwrap_or_default();
    let times = EventTimes::from(&fresh.time);
    let text = |change: &TextChange, value: &str| {
        stand(value == change.after, value == change.before.get())
    };
    let described = |change| description_stand(fresh, change, read_back, join_text);
    [
        (
            ChangedField::Title,
            (changes.title.as_ref()).map(|c| text(c, &fresh.summary)),
        ),
        (
            ChangedField::Place,
            (changes.place.as_ref()).map(|c| text(c, place)),
        ),
        (
            ChangedField::Time,
            (changes.times.as_ref()).map(|c| stand(times == c.after, times == c.before)),
        ),
        (
            ChangedField::Description,
            (changes.description.as_ref()).map(described),
        ),
    ]
}

/// How the description `change` stands against `fresh`'s body: both sides compared as Rail
/// saves a description (`plain_description`), so a body sent back with CRLF line ends or a
/// final newline is the same text, and no body counts as an empty one. The new value is
/// compared as `read_back` gives it, and with `join_text` also as `change_with_join_text` judges
/// it against the copy's meeting link. The value the user saw is compared as stored.
fn description_stand(
    fresh: &RemoteEvent,
    change: &TextChange,
    read_back: &dyn Fn(&str) -> String,
    join_text: bool,
) -> Stand {
    let body = fresh.body.as_deref().unwrap_or_default();
    let after = read_back(&change.after);
    let join_url = fresh.join_url.as_deref();
    let joined = join_text && change_with_join_text(body, change.before.get(), &after, join_url);
    let plain = plain_description(body);
    let holds_after = joined || plain == plain_description(&after);
    stand(holds_after, plain == plain_description(change.before.get()))
}

/// The fresh guest at `address`, its ASCII case ignored.
fn listed<'a>(guests: &'a [Attendee], address: &str) -> Option<&'a Attendee> {
    guests
        .iter()
        .find(|guest| guest.address.eq_ignore_ascii_case(address))
}

/// The added guests not already on the fresh list with the role they are added with.
fn guests_to_add(added: &[Guest], fresh: &[Attendee]) -> Vec<Guest> {
    let there = |guest: &Guest| listed(fresh, &guest.address).is_some_and(|g| g.role == guest.role);
    added
        .iter()
        .filter(|guest| !there(guest))
        .cloned()
        .collect()
}

/// The removed guests still on the fresh list.
fn guests_to_remove(removed: &[Untrusted<String>], fresh: &[Attendee]) -> Vec<Untrusted<String>> {
    (removed.iter())
        .filter(|address| listed(fresh, address.get()).is_some())
        .cloned()
        .collect()
}

/// The role changes of guests on the fresh list with another role.
fn roles_to_change(changed: &[RoleChange], fresh: &[Attendee]) -> Vec<RoleChange> {
    let pending = |change: &RoleChange| {
        listed(fresh, change.address.get()).is_some_and(|guest| guest.role != change.role)
    };
    changed
        .iter()
        .filter(|change| pending(change))
        .cloned()
        .collect()
}

/// The words a conflict on `fields` (not empty, in the check's order) fails its change with,
/// naming the calendar `service`: "Location and time changed in Google Calendar after you
/// edited the event; edit it again".
#[must_use]
pub fn conflict_words(fields: &[ChangedField], service: &str) -> String {
    let words: Vec<&str> = fields.iter().map(|field| field_word(*field)).collect();
    let listed = match words.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    };
    let mut chars = listed.chars();
    let capitalised: String = (chars.next().map(|first| first.to_ascii_uppercase()))
        .into_iter()
        .chain(chars)
        .collect();
    format!("{capitalised} changed in {service} after you edited the event; edit it again")
}

fn field_word(field: ChangedField) -> &'static str {
    match field {
        ChangedField::Title => "title",
        ChangedField::Place => "location",
        ChangedField::Time => "time",
        ChangedField::Description => "description",
    }
}
