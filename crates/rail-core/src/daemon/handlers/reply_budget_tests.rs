//! `fill_to_budget` and `fill_capped`: a reply keeps a prefix of its items while their encoded
//! lengths, one comma each, stay within the budget, and says when it left any out.

use super::reply_budget::{REPLY_BUDGET_BYTES, fill_capped, fill_to_budget};
use crate::daemon::MAX_FRAME_BYTES;
use crate::ops::MAX_EVENTS;

/// `"000"`, `"001"`, …: five bytes each once encoded, six with a comma.
fn numbered(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{index:03}")).collect()
}

const NUMBERED_COST: usize = 6;
/// What the reply's envelope and fixed fields keep for themselves.
const HEADROOM: usize = 16 * 1024;

#[test]
fn an_empty_list_fits_any_budget() {
    assert_eq!(fill_to_budget(Vec::<String>::new(), 0), (Vec::new(), false));
}

#[test]
fn items_that_fit_exactly_are_all_kept() {
    let items = numbered(4);
    let budget = 4 * NUMBERED_COST;
    assert_eq!(fill_to_budget(items.clone(), budget), (items, false));
}

#[test]
fn one_byte_over_leaves_the_last_item_out_and_says_so() {
    let items = numbered(4);
    let budget = 4 * NUMBERED_COST - 1;
    assert_eq!(
        fill_to_budget(items.clone(), budget),
        (items[..3].to_vec(), true)
    );
}

#[test]
fn the_first_item_that_does_not_fit_ends_the_reply_so_it_keeps_the_earliest() {
    let items = vec!["000".to_string(), "a much longer item".into(), "001".into()];
    let budget = 3 * NUMBERED_COST;
    assert_eq!(
        fill_to_budget(items, budget),
        (vec!["000".to_string()], true)
    );
}

#[test]
fn more_than_max_events_is_cut_to_max_events_and_marked() {
    let ones = |count: usize| vec![1_u8; count];
    let (kept, truncated) = fill_capped(ones(MAX_EVENTS + 1), MAX_EVENTS, REPLY_BUDGET_BYTES);
    assert_eq!((kept.len(), truncated), (MAX_EVENTS, true));
    let (kept, truncated) = fill_capped(ones(MAX_EVENTS), MAX_EVENTS, REPLY_BUDGET_BYTES);
    assert_eq!((kept.len(), truncated), (MAX_EVENTS, false));
}

#[test]
fn the_budget_stops_a_capped_reply_first_when_its_items_are_large() {
    let items = numbered(10);
    let (kept, truncated) = fill_capped(items.clone(), 8, 5 * NUMBERED_COST);
    assert_eq!((kept, truncated), (items[..5].to_vec(), true));
}

#[test]
fn the_reply_budget_leaves_headroom_under_the_frame_limit() {
    assert_eq!(REPLY_BUDGET_BYTES, MAX_FRAME_BYTES - HEADROOM);
}
