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

    /// `new`, with the account's `sent_folder` setting.
    fn with_sent_folder(folders: Vec<RemoteFolder>, sent_folder: Option<&str>) -> Self {
        let configured_sent = sent_folder.map(|configured| {
            let listed = folders.iter().find(|f| names(f, configured));
            listed.map_or_else(|| configured.to_string(), |f| f.remote_id.clone())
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
            let mapped = map_imap_mailbox(name, attributes, delimiter, sent_folder_override);
            folders.push(mapped);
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

/// Whether `configured` (the account's `sent_folder`) names `folder`: by the name shown or by
/// the server's own spelling of it, ASCII case ignored.
fn names(folder: &RemoteFolder, configured: &str) -> bool {
    folder.name.eq_ignore_ascii_case(configured)
        || folder.remote_id.eq_ignore_ascii_case(configured)
}

/// Map one listed IMAP mailbox to Rail's `RemoteFolder`: `remote_id` is the name as the server
/// sent it (modified UTF-7), which is what Rail sends back; `name` is that text decoded, for
/// people (`utf7::shown_name`).
pub fn map_imap_mailbox(
    mailbox_name: &str,
    attributes: &[NameAttribute<'_>],
    delimiter: Option<&str>,
    sent_folder_override: Option<&str>,
) -> RemoteFolder {
    let name = utf7::shown_name(mailbox_name);
    // `sent_folder` may be written as the name reads or as the server spells it.
    let sent = sent_folder_override.map(|configured| {
        let reads_so = configured.eq_ignore_ascii_case(&name);
        if reads_so { mailbox_name } else { configured }
    });
    let kind = resolve_folder_kind(mailbox_name, attributes, sent);
    let parent = resolve_parent(mailbox_name, delimiter);

    RemoteFolder {
        remote_id: RemoteId::from(mailbox_name),
        name,
        kind,
        parent,
    }
}

/// Resolve `FolderKind` based on overrides, RFC 6154 attributes, and name heuristics.
pub fn resolve_folder_kind(
    name: &str,
    attributes: &[NameAttribute<'_>],
    sent_folder_override: Option<&str>,
) -> FolderKind {
    // 1. User sent folder override
    if let Some(sent_override) = sent_folder_override
        && name.eq_ignore_ascii_case(sent_override)
    {
        return FolderKind::Sent;
    }

    // 2. RFC 6154 Special-Use attributes
    if let Some(kind) = map_special_use_attributes(attributes) {
        return kind;
    }

    // 3. Well-known INBOX
    if name.eq_ignore_ascii_case("INBOX") {
        return FolderKind::Inbox;
    }

    // 4. Fallback name heuristics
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
