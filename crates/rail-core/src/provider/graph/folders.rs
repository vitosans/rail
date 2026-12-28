//! The mailbox's folders: the root's children and, recursively, theirs (`childFolders`, for a
//! folder with `childFolderCount > 0`), hidden ones included, every page followed. Search
//! folders and the non-mail folders at the root are left out, with their children. The six
//! well-known folders are looked up by name and matched on id; every other folder is `User`.
//! Names are `Parent/Child`, as Gmail's nested labels are; a `/` in a folder's own name is
//! written `∕` (U+2215). A cap that cuts the listing is logged.

use std::collections::{HashMap, HashSet};

use super::wire::{FolderWire, IdOnly, Page};
use super::{COST_REQUEST, GraphProvider, graph_id};
use crate::provider::{FolderKind, ProviderError, RemoteFolder, RemoteId};

/// The root folders Rail never syncs: not mail. Graph has no folder class, so these are
/// English names, and a mailbox in another language may still show them.
pub const SKIPPED_ROOTS: [&str; 4] = [
    "Conversation History",
    "RSS Feeds",
    "RSS Subscriptions",
    "Sync Issues",
];
/// The well-known names Rail looks up, in the delta's order, with the kinds they take.
pub const WELL_KNOWN: [(&str, FolderKind); 6] = [
    ("inbox", FolderKind::Inbox),
    ("sentitems", FolderKind::Sent),
    ("drafts", FolderKind::Drafts),
    ("archive", FolderKind::Archive),
    ("deleteditems", FolderKind::Trash),
    ("junkemail", FolderKind::Spam),
];
/// The most folders one listing keeps.
pub const MAX_FOLDERS: usize = 2_000;
/// The deepest nesting followed.
pub const MAX_FOLDER_DEPTH: usize = 16;
const SEARCH_FOLDER: &str = "#microsoft.graph.mailSearchFolder";
pub(super) const MAX_FOLDER_PAGES: usize = 50;
const MAX_FOLDER_NAME_CHARS: usize = 255;
const FOLDER_PAGE: &str = "100";
/// What a `/` in a folder's own name is written as, so `Parent/Child` keeps one meaning.
pub const PATH_SLASH: char = '\u{2215}';

/// One enumeration. Rows, skipped descendants and coverage are cached together.
#[derive(Clone, Default)]
pub(super) struct FolderInventory {
    pub(super) folders: Vec<RemoteFolder>,
    pub(super) skipped: HashSet<RemoteId>,
    pub(super) complete: bool,
}

impl FolderInventory {
    fn apply_size_limit(&mut self, pending: &[Pending]) {
        if !pending.is_empty() || self.folders.len() > MAX_FOLDERS {
            self.complete = false;
            tracing::warn!(
                folder = ?pending.last().map(|parent| &parent.id),
                cap = MAX_FOLDERS,
                "the Microsoft 365 folder listing reached its cap; the rest is left out"
            );
            self.folders.truncate(MAX_FOLDERS);
        }
    }
}

/// A folder whose children are still to be listed.
struct Pending {
    id: RemoteId,
    name: String,
    depth: usize,
    children: usize,
}

/// A display name on one line, cut, its own `/` written `PATH_SLASH`.
fn clean(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' => PATH_SLASH,
            c if c.is_control() => ' ',
            c => c,
        })
        .take(MAX_FOLDER_NAME_CHARS)
        .collect()
}

fn skipped_root(wire: &FolderWire) -> bool {
    wire.display_name.as_deref().is_some_and(|name| {
        SKIPPED_ROOTS
            .iter()
            .any(|s| s.eq_ignore_ascii_case(name.trim()))
    })
}

/// Add `wire` under `parent` unless it is a search folder or its id is not one Rail sends,
/// and queue its children.
fn keep(
    wire: FolderWire,
    parent: Option<&Pending>,
    kinds: &HashMap<RemoteId, FolderKind>,
    inventory: &mut FolderInventory,
    pending: &mut Vec<Pending>,
) {
    if wire.odata_type.as_deref() == Some(SEARCH_FOLDER) {
        return;
    }
    if !graph_id(&wire.id) {
        inventory.complete = false;
        return;
    }
    let own = clean(wire.display_name.as_deref().unwrap_or("(no name)"));
    let name = match parent {
        Some(parent) => format!("{}/{own}", parent.name),
        None => own,
    };
    let depth = parent.map_or(0, |p| p.depth + 1);
    match wire
        .child_folder_count
        .and_then(|n| usize::try_from(n).ok())
    {
        Some(0) => {}
        Some(children) if depth < MAX_FOLDER_DEPTH => pending.push(Pending {
            id: wire.id.clone(),
            name: name.clone(),
            depth,
            children,
        }),
        Some(_) => {
            inventory.complete = false;
            tracing::warn!(
                folder = %wire.id,
                cap = MAX_FOLDER_DEPTH,
                "a Microsoft 365 folder's subfolders are nested deeper than Rail lists; left out"
            );
        }
        None => inventory.complete = false,
    }
    inventory.folders.push(RemoteFolder {
        kind: kinds.get(&wire.id).copied().unwrap_or(FolderKind::User),
        parent: parent.map(|p| p.id.clone()),
        remote_id: wire.id,
        name,
    });
}

/// The folders of `previous` below `root`, at any depth.
fn under(previous: &[RemoteFolder], root: &str) -> Vec<RemoteFolder> {
    let parents: HashMap<&str, Option<&str>> = previous
        .iter()
        .map(|f| (f.remote_id.as_str(), f.parent.as_deref()))
        .collect();
    let below = |start: &RemoteFolder| {
        let mut at = start.parent.as_deref();
        for _ in 0..=MAX_FOLDER_DEPTH {
            match at {
                Some(id) if id == root => return true,
                Some(id) => at = parents.get(id).copied().flatten(),
                None => return false,
            }
        }
        false
    };
    previous.iter().filter(|f| below(f)).cloned().collect()
}

/// A folder's children answered not found. Preserve the known descendants, if any.
fn skip_subtree(parent: &str, previous: &[RemoteFolder], inventory: &mut FolderInventory) {
    tracing::info!(
        folder = %parent,
        "a Microsoft 365 folder's subfolders answered not found; skipped this pass"
    );
    inventory.complete = false;
    for old in under(previous, parent) {
        inventory.skipped.insert(old.remote_id.clone());
        inventory.folders.push(old);
    }
}

impl GraphProvider {
    /// Every folder Rail syncs, sorted by name. A cap that cuts the listing is logged once, with
    /// the folder it stopped at. A folder whose children answer not found (deleted mid-listing,
    /// or not yet propagated) keeps its place and loses its subtree for this pass: the
    /// subfolders the last listing knew stay in the result and are remembered in `skipped`, so
    /// the cursor neither counts them gone nor walks them. A real deletion shows on a later pass.
    /// A cold provider has no last listing, so it fails the pass instead; a warm one skips the
    /// subtree.
    pub(super) async fn list_folders(&self) -> Result<FolderInventory, ProviderError> {
        let mut inventory = FolderInventory {
            complete: true,
            ..FolderInventory::default()
        };
        let kinds = self.well_known(&mut inventory.complete).await?;
        let mut missing_known: HashSet<_> = kinds.keys().cloned().collect();
        let previous = self.folder_cache().as_ref().map(|old| old.folders.clone());
        let mut pending = Vec::new();
        let roots = self
            .folder_pages("me/mailFolders", &mut inventory.complete)
            .await?;
        for wire in roots {
            missing_known.remove(&wire.id);
            if !skipped_root(&wire) {
                keep(wire, None, &kinds, &mut inventory, &mut pending);
            }
        }
        while inventory.folders.len() < MAX_FOLDERS {
            let Some(parent) = pending.pop() else {
                break;
            };
            let path = format!("me/mailFolders/{}/childFolders", parent.id);
            let children = self.folder_pages(&path, &mut inventory.complete).await;
            match (children, previous.as_deref()) {
                (Ok(children), _) => {
                    inventory.complete &= children.len() >= parent.children;
                    for wire in children {
                        missing_known.remove(&wire.id);
                        keep(wire, Some(&parent), &kinds, &mut inventory, &mut pending);
                    }
                }
                (Err(ProviderError::NotFound), Some(previous)) => {
                    skip_subtree(&parent.id, previous, &mut inventory);
                }
                (Err(error), _) => return Err(error),
            }
        }
        inventory.complete &= missing_known.is_empty();
        inventory.apply_size_limit(&pending);
        inventory.folders.sort_by(|a, b| a.name.cmp(&b.name));
        *self.folder_cache() = Some(inventory.clone());
        Ok(inventory)
    }

    /// Every page of the folder listing at `path`, at most `MAX_FOLDER_PAGES`.
    async fn folder_pages(
        &self,
        path: &str,
        complete: &mut bool,
    ) -> Result<Vec<FolderWire>, ProviderError> {
        let query = [
            ("includeHiddenFolders", "true".to_string()),
            ("$top", FOLDER_PAGE.to_string()),
        ];
        let mut page: Page<FolderWire> = self.api.get_json(path, &query, COST_REQUEST).await?;
        let mut all = std::mem::take(&mut page.value);
        for _ in 1..MAX_FOLDER_PAGES {
            let Some(next) = page.next_link.take() else {
                break;
            };
            page = self.api.get_json(&next, &[], COST_REQUEST).await?;
            all.append(&mut page.value);
        }
        if page.next_link.is_some() {
            *complete = false;
            tracing::warn!(
                path,
                cap = MAX_FOLDER_PAGES,
                "a Microsoft 365 folder listing has more pages than Rail reads; the rest is left out"
            );
        }
        Ok(all)
    }

    /// The ids of the well-known folders the mailbox has; a 404 means it has none of that name
    /// (`archive` is often missing). Queries run concurrently (bounded by `ApiClient`'s permits).
    async fn well_known(
        &self,
        complete: &mut bool,
    ) -> Result<HashMap<RemoteId, FolderKind>, ProviderError> {
        let mut kinds = HashMap::new();
        let outcomes = futures_util::future::join_all(
            WELL_KNOWN.map(|(name, kind)| self.fetch_well_known(name, kind)),
        )
        .await;
        for (kind, outcome) in outcomes {
            match outcome {
                Ok(found) if graph_id(&found.id) => {
                    kinds.insert(found.id, kind);
                }
                Ok(_) => *complete = false,
                Err(ProviderError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(kinds)
    }

    async fn fetch_well_known(
        &self,
        name: &'static str,
        kind: FolderKind,
    ) -> (FolderKind, Result<IdOnly, ProviderError>) {
        let query = [("$select", "id".to_string())];
        let path = format!("me/mailFolders/{name}");
        (
            kind,
            self.api
                .get_json::<IdOnly>(&path, &query, COST_REQUEST)
                .await,
        )
    }
}
