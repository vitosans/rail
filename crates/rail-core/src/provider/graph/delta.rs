//! `changes` and `profile`: the combined cursor's folders walked in order, each folder's delta
//! followed for at most `GRAPH_PAGES_PER_CALL` pages a call across folders. A move between
//! folders is a removal in one and an add in the other, in this call or another: an add wins
//! over a removal of the same id, and a removal left unpaired is checked (`envelopes_of`)
//! before it is reported deleted, so a message Graph still has, in a folder Rail syncs, is
//! upserted where it is now. On an incremental cursor "not found" deletes only once the round
//! has asked every folder: until then the cursor holds the removal (`GraphCursor::hold`), so
//! an add a later call reads pairs with it. A removal kept because the lookup could not say
//! where the message is waits in the cursor too, and is looked up again when a round ends.
//! A call that must expire a cursor holding removals reports them deleted first (`delta`).
//! Bodies never come through the delta. A folder whose link stays over
//! the cap is given up on after three start-overs in a row (`stuck`); a folder of a skipped
//! subtree is set aside for the call (`GraphCursor::set_aside`).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value;

use super::cursor::{GraphCursor, State, Waiting};
use super::dates::iso;
use super::errors::{is_message_refused, on_delta};
use super::message::{Item, item};
use super::search::MESSAGE_FIELDS;
use super::stuck::name_of;
use super::wire::Page;
use super::{COST_REQUEST, GraphProvider, graph_id};
use crate::provider::{
    ChangeSet, Envelope, EnvelopePage, Profile, ProviderError, Relabel, RemoteId, SyncCursor,
};

/// Delta pages one call reads at most, across folders.
pub const GRAPH_PAGES_PER_CALL: usize = 10;
/// The page-size preference every delta request carries.
pub const PAGE_SIZE: &str = "odata.maxpagesize=100";

/// What the pages of one call add up to.
#[derive(Default)]
struct Net {
    added: BTreeMap<RemoteId, Envelope>,
    /// Removed ids no add has paired, with the folder that removed them.
    removed: BTreeMap<RemoteId, RemoteId>,
    relabels: Vec<Relabel>,
    skipped: Vec<RemoteId>,
    incomplete: bool,
}

impl Net {
    fn page(&mut self, folder: &str, items: Vec<Value>) {
        for value in items {
            match item(value, folder) {
                Item::Removed(id) => self.remove(id, folder),
                Item::Full(envelope) => {
                    let id = envelope.remote_id.clone();
                    self.removed.remove(&id);
                    self.relabels.retain(|r| r.remote_id != id);
                    self.added.insert(id, *envelope);
                }
                Item::Partial(relabel) => {
                    self.incomplete |= !self.added.contains_key(&relabel.remote_id);
                    self.relabel(relabel);
                }
                Item::Unreadable(id) => {
                    self.incomplete = true;
                    self.skipped.extend(id);
                }
            }
        }
    }

    /// A flags-only update: applied to the envelope an earlier page added (it is newer), else
    /// kept as a relabel.
    fn relabel(&mut self, relabel: Relabel) {
        if relabel.read.is_none() && relabel.starred.is_none() {
            return;
        }
        let Some(envelope) = self.added.get_mut(&relabel.remote_id) else {
            self.relabels.push(relabel);
            return;
        };
        if let Some(read) = relabel.read {
            envelope.is_read = read;
        }
        if let Some(starred) = relabel.starred {
            envelope.is_starred = starred;
        }
    }

    /// A removal from `folder`. Of a message an earlier page added in another folder, it is
    /// the old folder's side of a move and changes nothing.
    fn remove(&mut self, id: RemoteId, folder: &str) {
        if let Some(added) = self.added.get(&id) {
            if added.folders.first().map(String::as_str) != Some(folder) {
                return;
            }
            self.added.remove(&id);
        }
        self.removed.insert(id, folder.to_string());
    }
}

/// Sort the removals a call looked up (answered with `envelopes` and `skipped`): the envelopes
/// found in a folder Rail syncs, the ids that stay as they are for now, and the ones that wait
/// for a later call. A removal in neither `kept` nor found is deleted.
fn settle(
    cursor: &GraphCursor,
    removed: &[RemoteId],
    envelopes: Vec<Envelope>,
    skipped: &[RemoteId],
    mut waiting: Waiting,
    folders_complete: bool,
) -> (Vec<Envelope>, HashSet<RemoteId>, Waiting) {
    let mut kept: HashSet<RemoteId> = skipped.iter().cloned().collect();
    let lookable = skipped.iter().filter(|id| graph_id(id));
    waiting.unresolved.extend(lookable.cloned());
    let mut answered = kept.clone();
    let mut found = Vec::new();
    for envelope in envelopes {
        answered.insert(envelope.remote_id.clone());
        if cursor.includes(&envelope) {
            kept.insert(envelope.remote_id.clone());
            found.push(envelope);
        } else if !folders_complete {
            waiting.unresolved.insert(envelope.remote_id.clone());
            kept.insert(envelope.remote_id);
        }
    }
    if cursor.waits_for_adds() {
        let not_found = removed.iter().filter(|id| !answered.contains(*id));
        waiting.not_found.extend(not_found.cloned());
    }
    kept.extend(waiting.not_found.iter().cloned());
    (found, kept, waiting)
}

impl GraphProvider {
    /// A cursor with every folder Rail syncs, none started; Graph cannot count the mailbox.
    pub(crate) async fn read_profile(&self) -> Result<Profile, ProviderError> {
        let folders = self.known_folders().await?;
        let cursor = GraphCursor::start(&folders, self.cutoff_ms()).encode()?;
        Ok(Profile {
            cursor,
            messages_total: None,
        })
    }

    /// The changes since `raw`. A call that must expire a cursor holding removals reports
    /// them deleted first, each having been looked up and not found once, with a cursor that
    /// expires in the next call: the inventory that follows may end without a sweep, and
    /// nothing else would remove them.
    pub(crate) async fn delta(&self, raw: &SyncCursor) -> Result<ChangeSet, ProviderError> {
        let cursor = GraphCursor::decode(raw)?;
        let held: Vec<RemoteId> = cursor.held().iter().cloned().collect();
        match self.walk(cursor).await {
            Err(ProviderError::CursorExpired) if !held.is_empty() => {
                tracing::info!(
                    count = held.len(),
                    "removing held Microsoft 365 messages before the resync"
                );
                Ok(ChangeSet {
                    deleted: held,
                    cursor: GraphCursor::expired(),
                    more: true,
                    ..ChangeSet::default()
                })
            }
            other => other,
        }
    }

    async fn walk(&self, mut cursor: GraphCursor) -> Result<ChangeSet, ProviderError> {
        let inventory = self.known_folder_inventory().await?;
        let folders = inventory.folders;
        self.stuck().keep_only(&folders);
        cursor.resume();
        if !inventory.complete {
            cursor.withhold_sweep();
        }
        cursor.follow(&folders)?;
        cursor.begin_round();
        let mut net = Net::default();
        let mut pages = 0;
        'folders: for id in cursor.order(&folders) {
            if inventory.skipped.contains(&id) {
                cursor.set_aside(&id);
                continue;
            }
            if self.stuck().given_up(&id) {
                cursor.park(&id);
                continue;
            }
            while let Some(folder) = cursor
                .folders
                .get(&id)
                .filter(|f| f.state != State::CaughtUp)
            {
                if pages == GRAPH_PAGES_PER_CALL {
                    break 'folders;
                }
                pages += 1;
                let link = folder.link.clone();
                let page = self
                    .delta_page(&id, link, cursor.after)
                    .await
                    .map_err(on_delta)?;
                cursor.count_page(&id, page.value.len(), page.next_link.is_some());
                net.page(&id, page.value);
                let step = cursor.advance(&id, page.next_link, page.delta_link)?;
                if self.stuck().count(&id, step, &name_of(&folders, &id)) {
                    cursor.park(&id);
                }
            }
        }
        self.finish(net, cursor, inventory.complete).await
    }

    /// One page of `folder`'s delta: its link, or (not started) the initial request.
    async fn delta_page(
        &self,
        folder: &str,
        link: Option<String>,
        after: Option<i64>,
    ) -> Result<Page<Value>, ProviderError> {
        if let Some(link) = link {
            return self
                .api
                .get_json_with(&link, &[], COST_REQUEST, &[PAGE_SIZE])
                .await;
        }
        let mut query = vec![("$select", MESSAGE_FIELDS.to_string())];
        if let Some(after) = after {
            query.push(("$filter", format!("receivedDateTime ge {}", iso(after))));
        }
        let path = format!("me/mailFolders/{folder}/messages/delta");
        self.api
            .get_json_with(&path, &query, COST_REQUEST, &[PAGE_SIZE])
            .await
    }

    /// An item-level access denial after a folder removal can also mean a move. Ask the
    /// engine to list the folders again once. If that listing itself is inconclusive, keep
    /// the cached rows and let the normal incremental rounds continue: the second answer
    /// names the ids an inventory was refused that way, which no later round asks about
    /// again (asking would expire the cursor a second time for the same removal).
    async fn removals_checked(
        &self,
        ids: &[RemoteId],
        cursor: &GraphCursor,
    ) -> Result<(EnvelopePage, Vec<RemoteId>), ProviderError> {
        let (mut page, refused) = self.envelopes_answered(ids).await?;
        let mut denied = refused
            .iter()
            .filter(|(_, error)| is_message_refused(error));
        if cursor.is_incremental() && !refused.is_empty() && denied.clone().count() == refused.len()
        {
            tracing::info!(
                "Microsoft 365 refused a removed message lookup; rechecking the folders"
            );
            return Err(ProviderError::CursorExpired);
        }
        let closed = match cursor.is_incremental() {
            true => Vec::new(),
            false => denied.by_ref().map(|(id, _)| id.clone()).collect(),
        };
        if !refused.is_empty() {
            tracing::warn!(
                count = refused.len(),
                class = "permanent",
                "Microsoft 365 refused checking removed messages; keeping them"
            );
            page.skipped.extend(refused.into_iter().map(|(id, _)| id));
        }
        Ok((page, closed))
    }

    /// Check the unpaired removals, and assemble the set.
    async fn finish(
        &self,
        net: Net,
        mut cursor: GraphCursor,
        folders_complete: bool,
    ) -> Result<ChangeSet, ProviderError> {
        let (removed, waiting) = cursor.due_removals(net.removed.into_keys(), &net.added);
        let (checked, closed) = if removed.is_empty() {
            Default::default()
        } else {
            self.removals_checked(&removed, &cursor).await?
        };
        if net.incomplete || !checked.skipped.is_empty() {
            cursor.withhold_sweep();
        }
        let folders_complete = self
            .confirm_coverage(&mut cursor, &checked, folders_complete)
            .await?;
        let EnvelopePage {
            envelopes, skipped, ..
        } = checked;
        let (found, mut kept, mut waiting) = settle(
            &cursor,
            &removed,
            envelopes,
            &skipped,
            waiting,
            folders_complete,
        );
        waiting.unresolved.retain(|id| !closed.contains(id));
        let released = cursor.hold(waiting);
        kept.retain(|id| !released.contains(id));
        let unkept = removed.into_iter().filter(|id| !kept.contains(id));
        let deleted: BTreeSet<RemoteId> = unkept.chain(released).collect();
        let added: Vec<Envelope> = net.added.into_values().chain(found).collect();
        let fresh: HashSet<RemoteId> = added.iter().map(|e| e.remote_id.clone()).collect();
        let relabels = net.relabels.into_iter();
        Ok(ChangeSet {
            added,
            deleted: deleted.into_iter().collect(),
            relabeled: relabels.filter(|r| !fresh.contains(&r.remote_id)).collect(),
            skipped: net.skipped.into_iter().chain(skipped).collect(),
            more: cursor.more(),
            cursor: cursor.encode()?,
        })
    }

    /// Check the hierarchy again when a destination is unknown or a sweep is about to run.
    /// A user may have created a folder and moved the message there during the listing. A
    /// listing that ends is not yet a sweep: the engine sweeps only after the confirming round,
    /// whose end checks the hierarchy.
    async fn confirm_coverage(
        &self,
        cursor: &mut GraphCursor,
        checked: &EnvelopePage,
        complete: bool,
    ) -> Result<bool, ProviderError> {
        let unknown = checked.envelopes.iter().any(|item| !cursor.includes(item));
        let sweep = cursor.may_sweep_next() && !cursor.more() && cursor.walked_all();
        if !complete || !(unknown || sweep) {
            return Ok(complete);
        }
        let fresh = self.list_folders().await?;
        let matches = fresh.complete
            && fresh.folders.len() == cursor.folders.len()
            && fresh
                .folders
                .iter()
                .all(|f| cursor.folders.contains_key(&f.remote_id));
        if !matches {
            if cursor.is_incremental() {
                return Err(ProviderError::CursorExpired);
            }
            cursor.withhold_sweep();
        }
        Ok(matches)
    }
}
