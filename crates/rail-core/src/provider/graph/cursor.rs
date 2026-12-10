//! The combined cursor. Graph's delta is per folder and Rail keeps one `SyncCursor` per
//! account, so the cursor is a small JSON document of each folder's newest link and where its
//! walk stands:
//! `{"v":2,"after":<ms>,"folders":{"<id>":{"link":"<next or delta link>","state":"caught_up"}}}`.
//! A folder with no link has not started; `after` is the receive-time cutoff its initial delta
//! asks for. A round begins when every folder is caught up: all become due, and the calls of
//! the pass walk them within their page budget. A cursor over `MAX_CURSOR_BYTES`, one that
//! does not parse, or one of another version is expired: the engine resyncs in full.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::folders::{MAX_FOLDERS, WELL_KNOWN};
use super::{MAX_GRAPH_ID_BYTES, graph_id};
use crate::provider::{
    Confirmation, Envelope, FolderKind, ProviderError, RemoteFolder, RemoteId, SyncCursor,
};

/// The longest next or delta link Rail stores for one folder; a longer one starts that folder
/// over.
pub const MAX_LINK_BYTES: usize = 4096;
/// What one folder's entry can add beyond its id and link: quotes, keys, the state, commas.
const ENTRY_OVERHEAD_BYTES: usize = 64;
/// The largest cursor Rail writes or reads: every folder Rail syncs at its largest entry, plus
/// headroom for the version and the cutoff.
pub const MAX_CURSOR_BYTES: usize =
    MAX_FOLDERS * (MAX_GRAPH_ID_BYTES + MAX_LINK_BYTES + ENTRY_OVERHEAD_BYTES) + 4096;
const VERSION: u32 = 2;
/// Microsoft Graph returns at most this many entries from a filtered folder delta.
const FILTERED_FOLDER_LIMIT: usize = 5_000;
/// The confirmation rounds of one load that may see a change. One more ends the load
/// without a sweep.
const MAX_UNSETTLED: u8 = 10;

/// Only a complete initial inventory can establish that previously cached mail is absent.
/// A listing remembers counts for filtered folders mid-page, including across a restart.
/// A quiet round from the fresh links confirms it. A round that sees a change makes the
/// inventory unsettled: the next pass asks for another round, at most `MAX_UNSETTLED` times.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Inventory {
    #[default]
    Incremental,
    Listing(BTreeMap<RemoteId, usize>),
    /// The first confirmation round, quiet so far.
    Confirming,
    /// A later confirmation round, quiet so far: how many rounds before it saw a change.
    Reconfirming(u8),
    /// This confirmation round saw a change: how many rounds have, this one included.
    Unsettled(u8),
    Incomplete,
}

impl Inventory {
    fn is_incremental(&self) -> bool {
        matches!(self, Self::Incremental)
    }

    /// A confirmation round is under way, quiet or not.
    fn confirming(&self) -> bool {
        matches!(
            self,
            Self::Confirming | Self::Reconfirming(_) | Self::Unsettled(_)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// The last page gave a delta link: nothing waits until the next round.
    CaughtUp,
    /// Mid-walk (the link is a next link), or not started (no link).
    Running,
    /// Caught up, and this round has not asked it yet.
    Due,
}

/// What `advance` did with a folder's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// A next link: the folder walks on.
    Walking,
    /// A delta link (or a page with neither link): the folder is caught up for this round.
    CaughtUp,
    /// Its link was over `MAX_LINK_BYTES`: it starts over from its first page.
    StartedOver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Folder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub state: State,
}

impl Folder {
    fn unstarted() -> Self {
        Self {
            link: None,
            state: State::Running,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GraphCursor {
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    pub folders: BTreeMap<RemoteId, Folder>,
    #[serde(default, skip_serializing_if = "Inventory::is_incremental")]
    inventory: Inventory,
}

fn kind_rank(kind: FolderKind) -> usize {
    WELL_KNOWN
        .iter()
        .position(|(_, k)| *k == kind)
        .unwrap_or(WELL_KNOWN.len())
}

impl GraphCursor {
    /// Every folder of `folders`, none started; initial deltas ask for mail since `after`.
    pub(crate) fn start(folders: &[RemoteFolder], after: Option<i64>) -> Self {
        let folders = folders
            .iter()
            .map(|f| (f.remote_id.clone(), Folder::unstarted()))
            .collect();
        Self {
            v: VERSION,
            after,
            folders,
            inventory: Inventory::Listing(BTreeMap::new()),
        }
    }

    pub(crate) fn decode(cursor: &SyncCursor) -> Result<Self, ProviderError> {
        if cursor.0.len() > MAX_CURSOR_BYTES {
            tracing::info!(
                bytes = cursor.0.len(),
                "the Microsoft 365 cursor is over its cap; resyncing"
            );
            return Err(ProviderError::CursorExpired);
        }
        let mut parsed: Self =
            serde_json::from_str(&cursor.0).map_err(|_| ProviderError::CursorExpired)?;
        // A v1 all-history cursor may have advanced past an ambiguous removal. A fresh
        // all-folder inventory repairs those copies. Keep existing windowed delta links.
        let compatible = parsed.v == VERSION || parsed.v == 1 && parsed.after.is_some();
        if !compatible || !parsed.folders.keys().all(|id| graph_id(id)) {
            return Err(ProviderError::CursorExpired);
        }
        if parsed.v == 1 && parsed.more() {
            // A windowed v1 walk stored neither its gaps nor its per-folder entry counts.
            parsed.inventory = Inventory::Incomplete;
        }
        parsed.v = VERSION;
        Ok(parsed)
    }

    pub(crate) fn encode(&self) -> Result<SyncCursor, ProviderError> {
        let text = serde_json::to_string(self).map_err(|_| {
            ProviderError::permanent("Rail could not write the Microsoft 365 cursor")
        })?;
        if text.len() > MAX_CURSOR_BYTES {
            return Err(ProviderError::permanent(&format!(
                "the Microsoft 365 sync cursor for {} folders is too large to store",
                self.folders.len()
            )));
        }
        Ok(SyncCursor(text))
    }

    pub(super) fn is_incremental(&self) -> bool {
        self.inventory.is_incremental()
    }

    /// A confirmation round is under way, quiet or not.
    pub(super) fn confirming(&self) -> bool {
        self.inventory.confirming()
    }

    pub(super) fn includes(&self, envelope: &Envelope) -> bool {
        envelope
            .folders
            .first()
            .is_some_and(|id| self.folders.contains_key(id))
    }

    /// The engine reads the final inventory verdict before asking for the next delta.
    pub(super) fn resume(&mut self) {
        if !self.folders.is_empty() && !self.more() {
            self.inventory = Inventory::Incremental;
        }
    }

    pub(super) fn withhold_sweep(&mut self) {
        if !self.is_incremental() {
            self.inventory = Inventory::Incomplete;
        }
    }

    /// A filtered listing at Graph's cap cannot prove that an unlisted item is gone.
    pub(super) fn count_page(&mut self, id: &str, entries: usize, has_next: bool) {
        let changed_before = match self.inventory {
            Inventory::Confirming => Some(0),
            Inventory::Reconfirming(changed) => Some(changed),
            _ => None,
        };
        if entries > 0
            && let Some(changed) = changed_before
        {
            self.inventory = Inventory::Unsettled(changed.saturating_add(1));
        }
        if self.after.is_none() {
            return;
        }
        if let Inventory::Listing(counts) = &mut self.inventory {
            let entries = entries.saturating_add(counts.remove(id).unwrap_or_default());
            if entries >= FILTERED_FOLDER_LIMIT {
                self.inventory = Inventory::Incomplete;
            } else if has_next {
                counts.insert(id.to_owned(), entries);
            }
        }
    }

    /// Folder snapshots have different timestamps. A quiet round from their new delta
    /// links covers moves that could have happened between two initial folder reads. A round
    /// that saw a change is followed by another in the next pass, from the links it ended on.
    pub(super) fn confirmation(mut self) -> Result<Option<Confirmation>, ProviderError> {
        if self.more() || !self.folders_walked() {
            return Ok(None);
        }
        let (inventory, now) = match self.inventory {
            Inventory::Listing(_) => (Inventory::Confirming, true),
            Inventory::Unsettled(changed) if changed < MAX_UNSETTLED => {
                (Inventory::Reconfirming(changed), false)
            }
            Inventory::Incremental
            | Inventory::Confirming
            | Inventory::Reconfirming(_)
            | Inventory::Unsettled(_)
            | Inventory::Incomplete => return Ok(None),
        };
        self.inventory = inventory;
        self.begin_round();
        let cursor = self.encode()?;
        Ok(Some(if now {
            Confirmation::Now(cursor)
        } else {
            Confirmation::NextPass(cursor)
        }))
    }

    /// Follow the folder list: a new folder joins unstarted; a folder that is gone means a
    /// resync, whose sweep removes its mail.
    pub(crate) fn follow(&mut self, folders: &[RemoteFolder]) -> Result<(), ProviderError> {
        let gone = self
            .folders
            .keys()
            .any(|id| !folders.iter().any(|f| &f.remote_id == id));
        if gone {
            tracing::info!("a Microsoft 365 folder is gone; resyncing");
            return Err(ProviderError::CursorExpired);
        }
        if self.inventory.confirming() && folders.len() != self.folders.len() {
            self.withhold_sweep();
        }
        for folder in folders {
            self.folders
                .entry(folder.remote_id.clone())
                .or_insert_with(Folder::unstarted);
        }
        Ok(())
    }

    /// A new round when none is under way: every caught-up folder becomes due.
    pub(crate) fn begin_round(&mut self) {
        if self.folders.values().all(|f| f.state == State::CaughtUp) {
            for folder in self.folders.values_mut() {
                folder.state = State::Due;
            }
        }
    }

    /// True while a folder is unstarted, mid-walk or due.
    pub(crate) fn more(&self) -> bool {
        self.folders.values().any(|f| f.state != State::CaughtUp)
    }

    /// Where folder `id` goes on after a page: a next link keeps it walking, a delta link ends
    /// its round. A page with neither ends its walk for this pass: a due folder keeps the delta
    /// link it had; one mid-walk or not started loses its link, so it starts over next round and
    /// `walked_all` knows its remainder was not read. Answers which of these it was (`Step`).
    pub(crate) fn advance(
        &mut self,
        id: &str,
        next: Option<String>,
        delta: Option<String>,
    ) -> Result<Step, ProviderError> {
        if self.inventory.confirming() && next.is_none() && delta.is_none() {
            self.withhold_sweep();
        }
        let folder = self
            .folders
            .get_mut(id)
            .ok_or_else(|| ProviderError::permanent("a Microsoft 365 folder left the cursor"))?;
        let too_long =
            |link: &Option<String>| link.as_ref().is_some_and(|l| l.len() > MAX_LINK_BYTES);
        if (next.is_some() && too_long(&next)) || (next.is_none() && too_long(&delta)) {
            tracing::warn!(
                bytes = next.as_ref().or(delta.as_ref()).map_or(0, String::len),
                "a Microsoft 365 delta link is over its cap; the folder starts over"
            );
            *folder = Folder::unstarted();
            if self.inventory.confirming() {
                self.withhold_sweep();
            }
            return Ok(Step::StartedOver);
        }
        let (link, state, step) = match (next, delta) {
            (Some(next), _) => (Some(next), State::Running, Step::Walking),
            (None, Some(delta)) => (Some(delta), State::CaughtUp, Step::CaughtUp),
            (None, None) => {
                tracing::warn!(
                    folder = %id,
                    "Microsoft 365's delta page had neither a next nor a delta link; the folder counts as caught up for this pass"
                );
                let link = folder
                    .link
                    .take()
                    .filter(|_| folder.state != State::Running);
                (link, State::CaughtUp, Step::CaughtUp)
            }
        };
        *folder = Folder { link, state };
        Ok(step)
    }

    /// Leave folder `id` out of this round: it counts as caught up, so the other folders'
    /// rounds go on and the call can end. Only a folder mid-walk or not started (`Running`)
    /// loses its link, so it starts over next round and `walked_all` knows it was not walked.
    /// A due or caught-up folder keeps its delta link, so setting it aside again in a later call
    /// of the same pass or round keeps what the first call kept.
    pub(crate) fn set_aside(&mut self, id: &str) {
        if let Some(folder) = self.folders.get_mut(id) {
            if folder.state == State::Running {
                folder.link = None;
            }
            folder.state = State::CaughtUp;
        }
    }

    /// False when a folder is caught up with no link: set aside or given up on before it caught
    /// up, or answered a page with neither link mid-walk or before it had one, so not walked in
    /// this round. False too while the inventory is incomplete or unsettled. A load that ends
    /// on such a cursor must not sweep.
    pub(crate) fn walked_all(&self) -> bool {
        self.folders_walked()
            && !matches!(
                self.inventory,
                Inventory::Incomplete | Inventory::Unsettled(_)
            )
    }

    /// Every folder of the round has a link: none was set aside, given up on or cut short.
    fn folders_walked(&self) -> bool {
        !self.folders.is_empty()
            && !self
                .folders
                .values()
                .any(|f| f.state == State::CaughtUp && f.link.is_none())
    }

    /// Set folder `id` aside for this pass: caught up, with no link, so a round that asks it
    /// again would start it from its first page.
    pub(crate) fn park(&mut self, id: &str) {
        if let Some(folder) = self.folders.get_mut(id) {
            *folder = Folder {
                link: None,
                state: State::CaughtUp,
            };
        }
    }

    /// The cursor's folders in walk order: the inbox, the other well-known folders, then the
    /// rest by name (`folders` gives kinds and names).
    pub(crate) fn order(&self, folders: &[RemoteFolder]) -> Vec<RemoteId> {
        let mut ids: Vec<RemoteId> = self.folders.keys().cloned().collect();
        ids.sort_by_cached_key(|id| match folders.iter().find(|f| &f.remote_id == id) {
            Some(f) => (kind_rank(f.kind), f.name.clone()),
            None => (usize::MAX, id.clone()),
        });
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str, name: &str, kind: FolderKind) -> RemoteFolder {
        RemoteFolder {
            remote_id: id.into(),
            name: name.into(),
            kind,
            parent: None,
        }
    }

    #[test]
    fn a_cursor_round_trips_and_its_order_puts_the_inbox_first() {
        let folders = [
            folder("f-b", "Banking", FolderKind::User),
            folder("f-sent", "Sent Items", FolderKind::Sent),
            folder("f-a", "Accounts", FolderKind::User),
            folder("f-inbox", "Inbox", FolderKind::Inbox),
        ];
        let cursor = GraphCursor::start(&folders, Some(42));
        let decoded = GraphCursor::decode(&cursor.encode().unwrap()).unwrap();
        assert_eq!(decoded, cursor);
        assert_eq!(cursor.order(&folders), ["f-inbox", "f-sent", "f-a", "f-b"]);
        assert!(cursor.more(), "nothing started");
    }

    #[test]
    fn a_round_begins_only_when_every_folder_is_caught_up() {
        let folders = [
            folder("f-1", "One", FolderKind::User),
            folder("f-2", "Two", FolderKind::User),
        ];
        let mut cursor = GraphCursor::start(&folders, None);
        cursor.advance("f-1", None, Some("d1".into())).unwrap();
        cursor.begin_round();
        assert_eq!(
            cursor.folders["f-1"].state,
            State::CaughtUp,
            "f-2 still runs"
        );
        cursor.advance("f-2", None, Some("d2".into())).unwrap();
        assert!(!cursor.more());
        cursor.begin_round();
        assert!(cursor.folders.values().all(|f| f.state == State::Due));
    }

    #[test]
    fn a_page_with_neither_link_mid_walk_drops_the_next_link() {
        let mut cursor = GraphCursor::start(&[folder("f-1", "One", FolderKind::User)], None);
        cursor.advance("f-1", Some("n1".into()), None).unwrap();
        cursor.advance("f-1", None, None).unwrap();
        assert_eq!(
            cursor.folders["f-1"],
            Folder {
                link: None,
                state: State::CaughtUp,
            },
            "mid-walk: it starts over next round"
        );
        assert!(!cursor.more());
        assert!(!cursor.walked_all(), "its remainder was not read");
    }

    #[test]
    fn a_page_with_neither_link_keeps_a_due_folders_delta_link() {
        let mut cursor = GraphCursor::start(&[folder("f-1", "One", FolderKind::User)], None);
        cursor.advance("f-1", None, Some("d1".into())).unwrap();
        cursor.begin_round();
        cursor.advance("f-1", None, None).unwrap();
        assert_eq!(
            cursor.folders["f-1"],
            Folder {
                link: Some("d1".into()),
                state: State::CaughtUp,
            },
            "the next round goes on from the delta link it had"
        );
    }

    #[test]
    fn a_due_folder_set_aside_twice_keeps_its_delta_link() {
        let mut cursor = GraphCursor::start(&[folder("f-1", "One", FolderKind::User)], None);
        cursor.advance("f-1", None, Some("d1".into())).unwrap();
        cursor.begin_round();
        cursor.set_aside("f-1");
        cursor.set_aside("f-1");
        assert_eq!(
            cursor.folders["f-1"],
            Folder {
                link: Some("d1".into()),
                state: State::CaughtUp,
            },
            "a second call of the pass keeps the link the first one kept"
        );
        assert!(cursor.walked_all());
    }

    #[test]
    fn a_running_folder_set_aside_loses_its_link() {
        let mut cursor = GraphCursor::start(&[folder("f-1", "One", FolderKind::User)], None);
        cursor.advance("f-1", Some("n1".into()), None).unwrap();
        cursor.set_aside("f-1");
        assert_eq!(
            cursor.folders["f-1"],
            Folder {
                link: None,
                state: State::CaughtUp,
            }
        );
        assert!(!cursor.walked_all());
    }

    #[test]
    fn a_new_folder_joins_and_a_gone_one_expires_the_cursor() {
        let mut cursor = GraphCursor::start(&[folder("f-1", "One", FolderKind::User)], None);
        let now = [
            folder("f-1", "One", FolderKind::User),
            folder("f-2", "Two", FolderKind::User),
        ];
        cursor.follow(&now).unwrap();
        assert_eq!(cursor.folders["f-2"], Folder::unstarted());
        let fewer = [folder("f-2", "Two", FolderKind::User)];
        assert_eq!(cursor.follow(&fewer), Err(ProviderError::CursorExpired));
    }

    #[test]
    fn a_bad_folder_id_expires_the_cursor() {
        let bad = SyncCursor(r#"{"v":2,"folders":{"../x":{"state":"running"}}}"#.into());
        assert_eq!(GraphCursor::decode(&bad), Err(ProviderError::CursorExpired));
    }

    #[test]
    fn legacy_windows_keep_their_bookmarks_without_certifying_an_unfinished_inventory() {
        let mut value = serde_json::json!({"v":1,"after":42,"folders":{"f":{"state":"running"}}});
        let read = |value: &serde_json::Value| GraphCursor::decode(&SyncCursor(value.to_string()));
        assert!(!read(&value).unwrap().walked_all());
        value["folders"]["f"] = serde_json::json!({"state":"caught_up","link":"d1"});
        assert_eq!(
            read(&value).unwrap().folders["f"].link.as_deref(),
            Some("d1")
        );
        value.as_object_mut().unwrap().remove("after");
        assert_eq!(read(&value), Err(ProviderError::CursorExpired));
    }

    #[test]
    fn only_a_filtered_folder_at_the_limit_withholds_the_sweep() {
        let folders = [
            folder("a", "A", FolderKind::User),
            folder("b", "B", FolderKind::User),
        ];
        let mut cursor = GraphCursor::start(&folders, Some(123));
        cursor.count_page("a", FILTERED_FOLDER_LIMIT - 1, false);
        cursor.count_page("b", FILTERED_FOLDER_LIMIT - 1, true);
        assert!(cursor.walked_all(), "the limit is per folder");
        let mut resumed = GraphCursor::decode(&cursor.encode().unwrap()).unwrap();
        resumed.count_page("b", 1, false);
        assert!(!resumed.walked_all());
        assert!(
            !GraphCursor::decode(&resumed.encode().unwrap())
                .unwrap()
                .walked_all()
        );

        let mut all = GraphCursor::start(&folders, None);
        all.count_page("a", FILTERED_FOLDER_LIMIT, false);
        assert!(
            all.walked_all(),
            "an unfiltered delta has no filtered result cap"
        );
    }

    #[test]
    fn a_cursor_of_every_folder_at_the_link_cap_encodes_and_decodes() {
        let mut cursor = GraphCursor {
            v: VERSION,
            after: Some(i64::MAX),
            folders: BTreeMap::new(),
            inventory: Inventory::Incremental,
        };
        for n in 0..MAX_FOLDERS {
            cursor.folders.insert(
                format!("{n:0>width$}", width = MAX_GRAPH_ID_BYTES),
                Folder {
                    link: Some("l".repeat(MAX_LINK_BYTES)),
                    state: State::CaughtUp,
                },
            );
        }
        let encoded = cursor.encode().unwrap();
        assert!(encoded.0.len() <= MAX_CURSOR_BYTES);
        assert_eq!(GraphCursor::decode(&encoded).unwrap(), cursor);
    }

    #[test]
    fn an_over_long_link_resets_its_folder_instead_of_being_stored() {
        let mut cursor = GraphCursor::start(&[folder("f-1", "One", FolderKind::User)], None);
        let long = "l".repeat(MAX_LINK_BYTES + 1);
        assert_eq!(
            cursor.advance("f-1", Some(long.clone()), None).unwrap(),
            Step::StartedOver
        );
        assert_eq!(cursor.folders["f-1"], Folder::unstarted());
        assert_eq!(
            cursor.advance("f-1", None, Some(long)).unwrap(),
            Step::StartedOver
        );
        assert_eq!(cursor.folders["f-1"], Folder::unstarted());
        assert_eq!(
            cursor
                .advance("f-1", None, Some("l".repeat(MAX_LINK_BYTES)))
                .unwrap(),
            Step::CaughtUp
        );
        assert_eq!(cursor.folders["f-1"].state, State::CaughtUp);
        cursor.park("f-1");
        assert_eq!(cursor.folders["f-1"].link, None);
        assert!(!cursor.walked_all(), "parked: not walked");
        cursor.advance("f-1", Some("n1".into()), None).unwrap();
        cursor.set_aside("f-1");
        assert_eq!(
            cursor.folders["f-1"],
            Folder {
                link: None,
                state: State::CaughtUp,
            },
            "set aside mid-walk, it starts over next round"
        );
        assert!(!cursor.walked_all());
        cursor.advance("f-1", None, Some("d1".into())).unwrap();
        assert!(cursor.walked_all());
        cursor.begin_round();
        cursor.set_aside("f-1");
        assert_eq!(
            cursor.folders["f-1"].link,
            Some("d1".into()),
            "due: its delta link kept"
        );
    }

    #[test]
    fn a_cursor_beyond_the_cap_fails_to_encode_naming_the_folder_count() {
        let mut cursor = GraphCursor::start(&[], None);
        for n in 0..=MAX_FOLDERS {
            cursor.folders.insert(
                format!("{n:0>width$}", width = MAX_GRAPH_ID_BYTES),
                Folder {
                    link: Some("l".repeat(MAX_LINK_BYTES * 2)),
                    state: State::CaughtUp,
                },
            );
        }
        let err = cursor.encode().unwrap_err();
        assert!(format!("{err}").contains(&format!("{} folders", MAX_FOLDERS + 1)));
    }

    /// A cursor whose listing of `folders` ended on delta links, at its first confirmation.
    fn confirming(folders: &[RemoteFolder]) -> GraphCursor {
        let mut cursor = GraphCursor::start(folders, None);
        for f in folders {
            let link = format!("{}-0", f.remote_id);
            cursor.advance(&f.remote_id, None, Some(link)).unwrap();
        }
        let Some(Confirmation::Now(first)) = cursor.confirmation().unwrap() else {
            panic!("a completed listing is confirmed in the same pass");
        };
        GraphCursor::decode(&first).unwrap()
    }

    #[test]
    fn a_changing_confirmation_is_asked_again_in_the_next_pass_until_its_limit() {
        let mut cursor = confirming(&[folder("f-1", "One", FolderKind::User)]);
        for round in 1..=MAX_UNSETTLED {
            cursor.count_page("f-1", 1, false);
            cursor
                .advance("f-1", None, Some(format!("f-1-{round}")))
                .unwrap();
            assert!(!cursor.walked_all(), "round {round} saw a change");
            let again = cursor.clone().confirmation().unwrap();
            if round == MAX_UNSETTLED {
                assert_eq!(again, None, "the load ends without a sweep");
                break;
            }
            let Some(Confirmation::NextPass(again)) = again else {
                panic!("round {round}: another round waits for the next pass");
            };
            cursor = GraphCursor::decode(&again).unwrap();
            assert!(cursor.more(), "every folder is due again");
            assert_eq!(cursor.folders["f-1"].link, Some(format!("f-1-{round}")));
        }
        cursor.resume();
        assert!(cursor.is_incremental());
    }

    #[test]
    fn a_quiet_round_after_a_changing_one_confirms_the_inventory() {
        let mut cursor = confirming(&[folder("f-1", "One", FolderKind::User)]);
        cursor.count_page("f-1", 1, false);
        cursor.advance("f-1", None, Some("f-1-1".into())).unwrap();
        let Some(Confirmation::NextPass(again)) = cursor.confirmation().unwrap() else {
            panic!("the changing round is asked again");
        };
        let mut cursor = GraphCursor::decode(&again).unwrap();
        cursor.count_page("f-1", 0, false);
        cursor.advance("f-1", None, Some("f-1-2".into())).unwrap();
        assert!(cursor.walked_all(), "the quiet round confirms");
        assert_eq!(cursor.confirmation().unwrap(), None, "no further round");
    }

    #[test]
    fn a_gap_in_a_changing_confirmation_still_ends_the_load_without_a_sweep() {
        let folders = [
            folder("a", "A", FolderKind::User),
            folder("b", "B", FolderKind::User),
        ];
        let changed = || {
            let mut cursor = confirming(&folders);
            cursor.count_page("a", 1, false);
            cursor.advance("a", None, Some("a-1".into())).unwrap();
            cursor
        };
        let mut grown = changed();
        let mut more = folders.to_vec();
        more.push(folder("c", "C", FolderKind::User));
        grown.follow(&more).unwrap();
        grown.advance("b", None, Some("b-1".into())).unwrap();
        grown.advance("c", None, Some("c-1".into())).unwrap();
        assert_eq!(grown.confirmation().unwrap(), None, "a folder joined");

        let mut cut = changed();
        cut.advance("b", None, None).unwrap();
        assert_eq!(cut.confirmation().unwrap(), None, "neither link");

        let mut restarted = changed();
        let long = "l".repeat(MAX_LINK_BYTES + 1);
        restarted.advance("b", None, Some(long)).unwrap();
        restarted.advance("b", None, Some("b-1".into())).unwrap();
        assert!(!restarted.walked_all());
        assert_eq!(
            restarted.confirmation().unwrap(),
            None,
            "a link over the cap"
        );
    }

    #[test]
    fn a_confirmation_stored_by_the_previous_version_goes_on_after_a_change() {
        let stored =
            r#"{"v":2,"folders":{"f":{"link":"d0","state":"due"}},"inventory":"confirming"}"#;
        let mut cursor = GraphCursor::decode(&SyncCursor(stored.into())).unwrap();
        cursor.count_page("f", 1, false);
        cursor.advance("f", None, Some("d1".into())).unwrap();
        assert!(!cursor.walked_all());
        let again = cursor.confirmation().unwrap();
        assert!(
            matches!(again, Some(Confirmation::NextPass(_))),
            "{again:?}"
        );
    }
}
