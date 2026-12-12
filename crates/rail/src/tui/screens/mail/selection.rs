//! The list's selection: thread ids with what the list last showed of each (account, starred,
//! unread). Ids, not rows, so it survives re-reads and scope changes; `Esc` or an applied
//! action clears it.

use std::collections::BTreeMap;

use rail_core::store::view::ThreadRow;

use super::bulk::MAX_SELECTION;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub account_id: i64,
    pub starred: bool,
    pub unread: bool,
    /// Exact conversation identity captured with the selected row.
    pub split_ref: Option<rail_core::splits::ThreadRef>,
}

impl Picked {
    pub fn of(row: &ThreadRow) -> Self {
        Self {
            account_id: row.account_id,
            starred: row.starred,
            unread: row.unread_count > 0,
            split_ref: row.split_ref.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Selection {
    picked: BTreeMap<i64, Picked>,
    /// Changes when the user edits or submits marks. Daemon replies and row refreshes
    /// never advance it, so sibling replies can restore the same failed submission.
    revision: u64,
}

impl Selection {
    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn edited(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn toggle(&mut self, row: &ThreadRow) {
        self.edited();
        let id = row.key.thread_id;
        if self.picked.remove(&id).is_none() {
            self.picked.insert(id, Picked::of(row));
        }
    }

    /// Add `targets` in the given order until the selection holds `MAX_SELECTION`; later ones
    /// are dropped. True when anything was left out. The cap is on the whole selection, which
    /// survives a scope change, so repeated select-alls can never take it over `MAX_SELECTION`.
    pub fn add(&mut self, targets: &[(i64, Picked)]) -> bool {
        self.edited();
        for (id, picked) in targets {
            if self.picked.len() >= MAX_SELECTION && !self.picked.contains_key(id) {
                return true;
            }
            match self.picked.get_mut(id) {
                Some(old) if old.split_ref == picked.split_ref => *old = picked.clone(),
                Some(_) => {}
                None => {
                    self.picked.insert(*id, picked.clone());
                }
            }
        }
        false
    }

    /// Put back targets an action took when it failed.
    pub(super) fn restore(
        &mut self,
        revision: u64,
        targets: impl IntoIterator<Item = (i64, Picked)>,
    ) {
        if self.revision == revision {
            for (id, picked) in targets {
                self.picked.entry(id).or_insert(picked);
            }
        }
    }

    /// Leave `thread` out of the selection.
    pub fn remove(&mut self, thread: i64) {
        self.edited();
        self.picked.remove(&thread);
    }

    /// An action can outlive its picker. Only consume the identity it actually targeted.
    pub(super) fn take(
        &mut self,
        id: i64,
        account: i64,
        thread: Option<&rail_core::splits::ThreadRef>,
    ) -> Option<(i64, Picked)> {
        let entry = self.picked.get(&id)?;
        if entry.account_id == account && entry.split_ref.as_ref() == thread {
            self.edited();
            self.picked.remove_entry(&id)
        } else {
            None
        }
    }

    pub(super) fn take_conversations<'a>(
        &mut self,
        threads: impl IntoIterator<Item = &'a rail_core::splits::ThreadRef>,
    ) -> Vec<(i64, Picked)> {
        threads
            .into_iter()
            .filter_map(|thread| self.take(thread.thread_id, thread.account_id, Some(thread)))
            .collect()
    }

    pub fn clear(&mut self) {
        self.edited();
        self.picked.clear();
    }

    pub fn len(&self) -> usize {
        self.picked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    pub fn contains(&self, thread: i64) -> bool {
        self.picked.contains_key(&thread)
    }

    /// Selected rows a read returned update their flags.
    pub fn refresh(&mut self, rows: &[ThreadRow]) {
        for row in rows {
            if let Some(picked) = self.picked.get_mut(&row.key.thread_id)
                && picked.split_ref == row.split_ref
            {
                *picked = Picked::of(row);
            }
        }
    }

    pub fn targets(&self) -> Vec<(i64, Picked)> {
        self.picked.iter().map(|(id, p)| (*id, p.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_core::store::view::{ThreadKey, ThreadRow};

    fn row(id: i64, account: i64, unread: u32, starred: bool) -> ThreadRow {
        ThreadRow {
            split_ref: None,
            key: ThreadKey {
                last_date: id,
                thread_id: id,
            },
            account_id: account,
            subject: String::new(),
            participants: Vec::new(),
            message_count: 1,
            unread_count: unread,
            starred,
            has_attachments: false,
        }
    }

    #[test]
    fn a_selection_is_ids_that_survive_rereads_and_follow_their_flags() {
        let mut s = Selection::default();
        s.toggle(&row(1, 1, 1, false));
        s.toggle(&row(2, 2, 0, true));
        assert_eq!(s.len(), 2);
        s.toggle(&row(1, 1, 1, false));
        assert!(!s.contains(1) && s.contains(2));
        s.refresh(&[row(2, 2, 3, false), row(9, 1, 0, false)]);
        assert_eq!(
            s.targets(),
            [(
                2,
                Picked {
                    account_id: 2,
                    starred: false,
                    unread: true,
                    split_ref: None,
                }
            )]
        );
        s.clear();
        assert!(s.is_empty());
    }

    fn picked(account: i64) -> Picked {
        Picked {
            account_id: account,
            starred: false,
            unread: true,
            split_ref: None,
        }
    }

    fn split_row(incarnation: u8, account: i64) -> ThreadRow {
        let mut value = row(7, account, 1, false);
        value.split_ref = Some(
            serde_json::from_value(serde_json::json!({
                "account_id": account,
                "account_address": "synthetic@example.test",
                "thread_id": 7,
                "remote_thread_id": "synthetic-thread-7",
                "incarnation": format!("00000000-0000-4000-8000-{incarnation:012}")
            }))
            .unwrap(),
        );
        value
    }

    #[test]
    fn split_selection_refresh_never_retargets_a_reused_numeric_id() {
        for account in [1, 2] {
            let original = split_row(1, 1);
            let mut replacement = split_row(2, account);
            replacement.starred = true;
            replacement.unread_count = 0;
            let mut selected = Selection::default();
            selected.toggle(&original);
            selected.refresh(&[replacement]);
            assert_eq!(selected.targets(), vec![(7, Picked::of(&original))]);
            let mut same_identity = original.clone();
            same_identity.starred = true;
            selected.refresh(&[same_identity.clone()]);
            assert_eq!(selected.targets(), vec![(7, Picked::of(&same_identity))]);
        }
    }

    #[test]
    fn split_selection_bulk_refresh_preserves_the_original_incarnation() {
        let original = split_row(1, 1);
        let mut replacement = split_row(2, 1);
        replacement.starred = true;
        replacement.unread_count = 0;
        let mut selected = Selection::default();
        selected.toggle(&original);
        assert!(!selected.add(&[(7, Picked::of(&replacement))]));
        assert_eq!(selected.targets(), vec![(7, Picked::of(&original))]);
        assert!(
            selected
                .take_conversations(replacement.split_ref.as_ref())
                .is_empty()
        );
        assert_eq!(selected.targets(), vec![(7, Picked::of(&original))]);
        selected.clear();
        selected.toggle(&replacement);
        assert_eq!(selected.targets(), vec![(7, Picked::of(&replacement))]);
    }

    /// `n` targets of account 1, ids `from..from + n`.
    fn targets(from: i64, n: usize) -> Vec<(i64, Picked)> {
        (0..i64::try_from(n).unwrap())
            .map(|i| (from + i, picked(1)))
            .collect()
    }

    #[test]
    fn add_fills_up_to_the_cap_in_order_and_says_what_it_dropped() {
        let mut s = Selection::default();
        assert!(!s.add(&targets(1, 3)), "nothing dropped under the cap");
        assert_eq!(s.len(), 3);

        // An id already selected is overwritten, not counted again.
        assert!(!s.add(&[(2, picked(7))]));
        assert_eq!(s.len(), 3);
        assert_eq!(
            s.targets().iter().find(|(id, _)| *id == 2).unwrap().1,
            picked(7),
            "the newer flags win"
        );

        // The cap is on the whole selection, so repeated adds can never exceed it.
        let mut s = Selection::default();
        assert!(!s.add(&targets(1, MAX_SELECTION - 1)));
        assert!(
            s.add(&targets(i64::try_from(MAX_SELECTION).unwrap(), 5)),
            "the add that crosses the cap reports the drop"
        );
        assert_eq!(s.len(), MAX_SELECTION);
        assert!(
            s.contains(i64::try_from(MAX_SELECTION).unwrap()),
            "the first of the slice is kept"
        );
        assert!(
            !s.contains(i64::try_from(MAX_SELECTION).unwrap() + 1),
            "the ones after it are dropped, in the slice's order"
        );
        assert!(
            s.add(&targets(900_000, 1)),
            "a full selection takes nothing"
        );
        assert_eq!(s.len(), MAX_SELECTION);

        // `restore` puts a failed call's own targets back and is not capped.
        s.restore(s.revision(), targets(900_000, 3));
        assert_eq!(s.len(), MAX_SELECTION + 3);
    }
}
