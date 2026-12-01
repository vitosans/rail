//! Replies that carry a list fill it to a byte budget. The daemon refuses to send a reply over
//! `MAX_FRAME_BYTES` (it answers "the answer was too large to send" instead), so a list that
//! could grow past it keeps the prefix that fits and says it left the rest out. The calendar's
//! replies all use it: `calendar.events` now, and the later lists of writes, invitations and
//! notes.

use serde::Serialize;

use crate::daemon::MAX_FRAME_BYTES;

/// Room a reply keeps for its envelope and its fixed fields.
pub(crate) const REPLY_HEADROOM: usize = 16 * 1024;
/// What one reply's list may take, encoded.
pub(crate) const REPLY_BUDGET_BYTES: usize = MAX_FRAME_BYTES - REPLY_HEADROOM;

/// The items, in order, while the sum of their `serde_json` lengths, plus one comma each, stays
/// within `budget`; the first item that does not fit ends the list, so what is kept is always
/// the earliest. The `bool` says something was left out.
pub(crate) fn fill_to_budget<T: Serialize>(items: Vec<T>, budget: usize) -> (Vec<T>, bool) {
    let total = items.len();
    let mut kept = Vec::with_capacity(total);
    let mut used = 0_usize;
    for item in items {
        let cost = match serde_json::to_vec(&item) {
            Ok(encoded) => encoded.len().saturating_add(1),
            Err(error) => {
                // These types always encode; one that fails counts as one that does not fit.
                tracing::warn!(%error, "a reply item failed to encode; it and the rest are left out");
                break;
            }
        };
        if used.saturating_add(cost) > budget {
            break;
        }
        used += cost;
        kept.push(item);
    }
    let left_out = kept.len() < total;
    (kept, left_out)
}

/// `fill_to_budget` over at most the first `max_items` items: whichever of the two stops the
/// list first, the `bool` says something was left out.
pub(crate) fn fill_capped<T: Serialize>(
    mut items: Vec<T>,
    max_items: usize,
    budget: usize,
) -> (Vec<T>, bool) {
    let over_cap = items.len() > max_items;
    items.truncate(max_items);
    let (kept, left_out) = fill_to_budget(items, budget);
    (kept, over_cap || left_out)
}
