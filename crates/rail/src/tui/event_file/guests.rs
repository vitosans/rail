//! An event file's guest lists: the entries Rail writes, how a saved file's lists differ from
//! them, an added entry read as a guest, and a failed change's guests written over the event.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use rail_core::calendar::event_rules::refused_guest;
use rail_core::calendar::model::{Response, Role};
use rail_core::ops::{AttendeeInfo, EventChanges, Guest, Untrusted, check_guest, parse_recipient};

use crate::tui::screens::compose::file::{one_line, split_addresses};

/// What puts a guest's name in quotes.
const QUOTED_IN_NAME: [char; 4] = [',', '"', '<', '>'];
/// A quoted entry holding a comma. Written after another entry, it reads back as one entry
/// only when that one leaves no quote open.
const CLOSED_PROBE: &str = "\"a,b\"";

/// A guest the file lists, with its entry and the key that entry reads back as.
struct Listed<'a> {
    key: String,
    entry: String,
    guest: &'a AttendeeInfo,
}

/// The attendees an event file lists: every one but rooms, the account's own address `own`
/// (ASCII case ignored), a guest whose entry does not read back as one entry, and a guest whose
/// key an earlier guest of another address already has. Each one left out stays on the event.
fn listed<'a>(attendees: &'a [AttendeeInfo], own: &str) -> Vec<Listed<'a>> {
    let mut owners: HashMap<String, &str> = HashMap::new();
    let mut listed = Vec::new();
    for guest in (attendees.iter()).filter(|guest| guest.role != Role::Resource) {
        let address = guest.address.get();
        let entry = entry(guest);
        let Some(key) = entry_key(&entry) else {
            continue;
        };
        if address.eq_ignore_ascii_case(own) || key.eq_ignore_ascii_case(own) {
            continue;
        }
        let owner = *owners.entry(key.clone()).or_insert(address);
        if owner.eq_ignore_ascii_case(address) {
            listed.push(Listed { key, entry, guest });
        }
    }
    listed
}

/// The `Guests` and `Optional` values the file writes for `attendees`.
pub(super) fn guest_values(attendees: &[AttendeeInfo], own: &str) -> (String, String) {
    let listed = listed(attendees, own);
    let list = |role: Role| {
        (listed.iter().filter(|listed| listed.guest.role == role))
            .map(|listed| listed.entry.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    (list(Role::Required), list(Role::Optional))
}

/// A guest as the file writes it: the address, or `Name <address>`, each on one line.
fn entry(guest: &AttendeeInfo) -> String {
    let address = one_line(guest.address.get());
    let name = guest.name.as_ref().map(|name| one_line(name.get()));
    match name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("{} <{address}>", quoted(name)),
        _ => address,
    }
}

/// `name` in double quotes, with `"` and `\` escaped, when it holds a comma, a quote or an
/// angle bracket.
pub(super) fn quoted(name: &str) -> Cow<'_, str> {
    if !name.contains(QUOTED_IN_NAME) {
        return Cow::Borrowed(name);
    }
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    Cow::Owned(format!("\"{escaped}\""))
}

/// The key `entry` reads back as from a saved list, read through the list's own split. `None`
/// when it does not read back as exactly one entry: it holds a comma outside quotes, leaves a
/// quote open, or is only whitespace.
fn entry_key(entry: &str) -> Option<String> {
    match split_addresses(&format!("{entry}, {CLOSED_PROBE}")).as_slice() {
        [read, probe] if probe == CLOSED_PROBE => Some(key(read)),
        _ => None,
    }
}

/// The key a saved list entry compares by: its address in lower case.
fn key(read: &str) -> String {
    entry_address(read).to_ascii_lowercase()
}

/// The address of a list entry: the text between its last `<` and a final `>`, else the whole
/// entry.
fn entry_address(entry: &str) -> &str {
    match (entry.rfind('<'), entry.strip_suffix('>')) {
        (Some(open), Some(inner)) => inner[open + 1..].trim(),
        _ => entry,
    }
}

/// How the saved guest lists differ from the opened file's, before any rule. Guests compare by
/// lower-case address and list, so a new display name is no change.
#[derive(Default)]
pub(super) struct GuestEdits {
    /// Entries whose address the opened file did not have, each once per list.
    pub added: Vec<(Role, String)>,
    /// The stored addresses of guests the saved file no longer lists.
    pub removed: Vec<String>,
    /// Stored addresses moved to the other list.
    pub moved: Vec<(String, Role)>,
    /// Stored addresses now in both lists that the opened file had in one.
    pub in_both: Vec<String>,
    /// The guests the saved lists keep, each stored address once per list.
    pub kept: Vec<(String, Role)>,
}

impl GuestEdits {
    pub(super) fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.moved.is_empty()
            && self.in_both.is_empty()
    }
}

/// One guest of the opened file: its stored address and the lists it is in.
struct Opened<'a> {
    stored: &'a str,
    roles: Vec<Role>,
}

/// How `saved` (each list's entries) differs from the file opened on `attendees`, each opened
/// guest keyed as its written entry reads back. The account's own address `own` is dropped
/// wherever it is written.
pub(super) fn guest_edits(
    attendees: &[AttendeeInfo],
    saved: [(Role, &[String]); 2],
    own: &str,
) -> GuestEdits {
    let mut order: Vec<String> = Vec::new();
    let mut opened: HashMap<String, Opened<'_>> = HashMap::new();
    for Listed { key, guest, .. } in listed(attendees, own) {
        let known = opened.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Opened {
                stored: guest.address.get(),
                roles: Vec::new(),
            }
        });
        if !known.roles.contains(&guest.role) {
            known.roles.push(guest.role);
        }
    }
    let (mut edits, kept) = saved_roles(&opened, saved, own);
    for key in &order {
        let guest = &opened[key];
        let roles = kept.get(key).map_or(&[][..], Vec::as_slice);
        edits.judge(guest, roles);
    }
    edits
}

/// The saved entries the opened file did not have, as additions, and the lists each opened
/// guest is now in.
fn saved_roles(
    opened: &HashMap<String, Opened<'_>>,
    saved: [(Role, &[String]); 2],
    own: &str,
) -> (GuestEdits, HashMap<String, Vec<Role>>) {
    let mut edits = GuestEdits::default();
    let mut kept: HashMap<String, Vec<Role>> = HashMap::new();
    let mut added = HashSet::new();
    for (role, entries) in saved {
        for entry in entries {
            let key = key(entry);
            if key.eq_ignore_ascii_case(own) {
                continue;
            }
            if opened.contains_key(&key) {
                let roles = kept.entry(key).or_default();
                if !roles.contains(&role) {
                    roles.push(role);
                }
            } else if added.insert((role.as_str(), key)) {
                edits.added.push((role, entry.clone()));
            }
        }
    }
    (edits, kept)
}

impl GuestEdits {
    /// Records how opened `guest` fares in the saved lists it is now in, `roles`.
    fn judge(&mut self, guest: &Opened<'_>, roles: &[Role]) {
        let stored = guest.stored.to_string();
        match roles {
            [] => self.removed.push(stored.clone()),
            [role] if !guest.roles.contains(role) => self.moved.push((stored.clone(), *role)),
            [_] => {}
            _ if guest.roles.len() == 1 => self.in_both.push(stored.clone()),
            _ => {}
        }
        (self.kept).extend(roles.iter().map(|role| (stored.clone(), *role)));
    }
}

/// The guest an entry the file adds names, in the list for `role`: read as mail reads an
/// address, then held to the rule for one guest. The refusal never quotes the entry.
///
/// # Errors
/// Mail's refusal, or the guest rule's, in their words.
pub(super) fn added_guest(entry: &str, role: Role) -> Result<Guest, String> {
    let read = parse_recipient(entry).map_err(|why| refused_guest(role, &why))?;
    check_guest(&Guest {
        address: read.address,
        name: read.name,
        role,
    })
}

/// The guests the file of `attendees` lists (see `listed`, for the account `own`) with the
/// guest changes of `changes`: removed guests dropped, moved ones in their new list, and added
/// ones in theirs, at the end unless the address is already listed. A guest the file leaves out
/// stays out, even when `changes` removes the guest listed in its place.
pub(super) fn with_guests(
    attendees: &[AttendeeInfo],
    changes: &EventChanges,
    own: &str,
) -> Vec<AttendeeInfo> {
    let listed: Vec<_> = (listed(attendees, own).into_iter())
        .map(|listed| listed.guest)
        .collect();
    let same =
        |guest: &AttendeeInfo, address: &str| guest.address.get().eq_ignore_ascii_case(address);
    let new_role = |guest: &AttendeeInfo| {
        let moved = (changes.role_changed.iter()).find(|moved| same(guest, moved.address.get()));
        let added = (changes.added.iter()).find(|added| same(guest, &added.address));
        moved
            .map(|moved| moved.role)
            .or(added.map(|added| added.role))
    };
    let kept = (listed.iter())
        .filter(|guest| !changes.removed.iter().any(|gone| same(guest, gone.get())))
        .map(|guest| AttendeeInfo {
            role: new_role(guest).unwrap_or(guest.role),
            ..(*guest).clone()
        });
    let added = (changes.added.iter())
        .filter(|added| !listed.iter().any(|guest| same(guest, &added.address)))
        .map(|added| AttendeeInfo {
            address: Untrusted::new(added.address.clone()),
            name: added.name.clone().map(Untrusted::new),
            role: added.role,
            response: Response::NeedsAction,
        });
    kept.chain(added).collect()
}
