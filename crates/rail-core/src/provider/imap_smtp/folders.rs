//! Mailbox discovery, RFC 6154 special-use mapping, and user overrides.

use async_imap::types::NameAttribute;

use super::checked;
use super::client::ImapStream;
use super::utf7;
use crate::provider::{FolderKind, ProviderError, RemoteFolder, RemoteId};

/// Mailboxes discovered from an IMAP server, mapped to Rail semantics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredFolders {
    pub folders: Vec<RemoteFolder>,
    /// The mailbox `sent_folder` names, spelled as the server lists it (as configured when
    /// the listing does not show it). It is the Sent mailbox whatever else is marked `\Sent`.
    configured_sent: Option<String>,
}

impl DiscoveredFolders {
    pub fn new(folders: Vec<RemoteFolder>) -> Self {
        Self {
            folders,
            configured_sent: None,
        }
    }

    /// `new`, with the account's `sent_folder` setting: the one listed mailbox it names
    /// becomes the Sent mailbox, and the only one. Any other the server marks `\\Sent`, or
    /// whose name reads like one, is then an ordinary folder, so the sidebar has one Sent row.
    /// A setting that names no listed mailbox changes no kind.
    fn with_sent_folder(mut folders: Vec<RemoteFolder>, sent_folder: Option<&str>) -> Self {
        let configured_sent = sent_folder.map(|configured| {
            let Some(row) = configured_row(&folders, configured) else {
                return configured.to_string();
            };
            for other in folders.iter_mut().filter(|f| f.kind == FolderKind::Sent) {
                other.kind = FolderKind::User;
            }
            folders[row].kind = FolderKind::Sent;
            folders[row].remote_id.clone()
        });
        Self {
            folders,
            configured_sent,
        }
    }

    pub fn find_by_kind(&self, kind: FolderKind) -> Option<&RemoteFolder> {
        self.folders.iter().find(|f| f.kind == kind)
    }

    pub fn find_by_id(&self, id: &str) -> Option<&RemoteFolder> {
        self.folders.iter().find(|f| f.remote_id.as_str() == id)
    }

    pub fn find_by_name(&self, name: &str) -> Option<&RemoteFolder> {
        self.folders
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// Where the Sent copy is filed and a send is looked up: the configured mailbox if
    /// there is one, else the first mailbox of kind Sent, else "Sent".
    pub fn sent_mailbox_name(&self) -> &str {
        if let Some(configured) = &self.configured_sent {
            return configured;
        }
        self.find_by_kind(FolderKind::Sent)
            .map(|f| f.remote_id.as_str())
            .unwrap_or("Sent")
    }

    pub fn drafts_mailbox_name(&self) -> &str {
        self.find_by_kind(FolderKind::Drafts)
            .map(|f| f.remote_id.as_str())
            .unwrap_or("Drafts")
    }

    pub fn trash_mailbox_name(&self) -> Option<&str> {
        self.find_by_kind(FolderKind::Trash)
            .map(|f| f.remote_id.as_str())
    }

    pub fn archive_mailbox_name(&self) -> Option<&str> {
        self.find_by_kind(FolderKind::Archive)
            .map(|f| f.remote_id.as_str())
    }
}

/// Discover all mailboxes from an active IMAP session.
pub async fn discover_folders(
    session: &mut async_imap::Session<ImapStream>,
    sent_folder_override: Option<&str>,
) -> Result<DiscoveredFolders, ProviderError> {
    let mut folders = Vec::new();
    checked::list_all(session, |name, attributes, delimiter| {
        if is_selectable(attributes) {
            folders.push(map_imap_mailbox(name, attributes, delimiter));
        }
    })
    .await?;

    Ok(DiscoveredFolders::with_sent_folder(
        folders,
        sent_folder_override,
    ))
}

/// Check if a mailbox is selectable (does not have \Noselect).
pub fn is_selectable(attributes: &[NameAttribute<'_>]) -> bool {
    !(attributes.iter()).any(|attr| matches!(attr, NameAttribute::NoSelect))
}

/// The one listed mailbox `configured` (the account's `sent_folder`) names. The server's own
/// spelling comes first, so a setting written before names were decoded keeps its mailbox;
/// then the name shown; then either with ASCII case ignored, as `sent_folder` always was.
/// Case is ignored in the decoded text only: inside a shift it tells two mailboxes apart.
fn configured_row(folders: &[RemoteFolder], configured: &str) -> Option<usize> {
    let reads = utf7::shown_name(configured);
    let loosely = |f: &RemoteFolder| {
        f.name.eq_ignore_ascii_case(configured) || f.name.eq_ignore_ascii_case(&reads)
    };
    (folders.iter())
        .position(|f| f.remote_id.as_str() == configured)
        .or_else(|| folders.iter().position(|f| f.name == configured))
        .or_else(|| folders.iter().position(loosely))
}

/// Map one listed IMAP mailbox to Rail's `RemoteFolder`: `remote_id` is the name as the server
/// sent it (modified UTF-7), which is what Rail sends back; `name` is that text decoded, for
/// people (`utf7::shown_name`). The account's `sent_folder` is applied afterwards, over the
/// whole listing (`DiscoveredFolders::with_sent_folder`).
pub fn map_imap_mailbox(
    mailbox_name: &str,
    attributes: &[NameAttribute<'_>],
    delimiter: Option<&str>,
) -> RemoteFolder {
    let name = utf7::shown_name(mailbox_name);
    let kind = resolve_folder_kind(mailbox_name, attributes);
    let parent = resolve_parent(mailbox_name, delimiter);

    RemoteFolder {
        remote_id: RemoteId::from(mailbox_name),
        name,
        kind,
        parent,
    }
}

/// Resolve `FolderKind` from RFC 6154 attributes and name heuristics. The account's
/// `sent_folder` is not looked at here: it names one mailbox of the whole listing.
pub fn resolve_folder_kind(name: &str, attributes: &[NameAttribute<'_>]) -> FolderKind {
    // 1. RFC 6154 Special-Use attributes
    if let Some(kind) = map_special_use_attributes(attributes) {
        return kind;
    }

    // 2. Well-known INBOX
    if name.eq_ignore_ascii_case("INBOX") {
        return FolderKind::Inbox;
    }

    // 3. Fallback name heuristics
    map_fallback_name(name)
}

fn map_special_use_attributes(attributes: &[NameAttribute<'_>]) -> Option<FolderKind> {
    for attr in attributes {
        match attr {
            NameAttribute::Sent => return Some(FolderKind::Sent),
            NameAttribute::Drafts => return Some(FolderKind::Drafts),
            NameAttribute::Trash => return Some(FolderKind::Trash),
            NameAttribute::Archive => return Some(FolderKind::Archive),
            NameAttribute::Junk => return Some(FolderKind::Spam),
            NameAttribute::All => return Some(FolderKind::Archive),
            _ => {}
        }
    }
    None
}

pub fn map_fallback_name(name: &str) -> FolderKind {
    let lower = name.to_lowercase();
    match lower.as_str() {
        "sent" | "sent mail" | "sent messages" | "sent items" => FolderKind::Sent,
        "drafts" | "draft" => FolderKind::Drafts,
        "trash" | "deleted" | "deleted messages" | "deleted items" | "bin" => FolderKind::Trash,
        "archive" | "archives" | "all mail" => FolderKind::Archive,
        "junk" | "junk mail" | "junk email" | "spam" => FolderKind::Spam,
        _ => FolderKind::User,
    }
}

pub fn resolve_parent(name: &str, delimiter: Option<&str>) -> Option<RemoteId> {
    let delim = delimiter?;
    if delim.is_empty() {
        return None;
    }
    let parts: Vec<&str> = name.rsplitn(2, delim).collect();
    if parts.len() == 2 && !parts[1].is_empty() {
        Some(RemoteId::from(parts[1]))
    } else {
        None
    }
}
