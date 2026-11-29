use rail_core::provider::FolderKind;

/// Which threads the list shows, by account position in `config.toml`. Two folder choices
/// are the same folder when their account and `folder_id` match: `name` only labels the
/// header (a label renamed in Gmail keeps its id).
#[derive(Debug, Clone, Eq)]
pub enum ScopeChoice {
    Unified,
    /// The starred threads of every account.
    Starred,
    /// The threads a snooze holds, in every account.
    Snoozed,
    /// Every account's Sent.
    Sent,
    /// Every account's Trash.
    Trash,
    /// Every account's drafts, in the Drafts pane.
    Drafts,
    Account(usize),
    /// A folder of one account; `name` is its (outside) name, for the header, and `kind` its
    /// kind, for the header's unread count. Neither names the folder.
    Folder {
        account: usize,
        folder_id: i64,
        name: String,
        kind: FolderKind,
    },
    /// A saved search: every folder of every account narrowed by its filter. `index` is its
    /// position in `config.toml`, which is its identity; `name` labels the header.
    Saved {
        index: usize,
        name: String,
    },
}

impl PartialEq for ScopeChoice {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unified, Self::Unified)
            | (Self::Starred, Self::Starred)
            | (Self::Snoozed, Self::Snoozed)
            | (Self::Sent, Self::Sent)
            | (Self::Trash, Self::Trash)
            | (Self::Drafts, Self::Drafts) => true,
            // One arm: an account and a saved search are both identified by their position in
            // the config, and both compare it the same way.
            (Self::Account(a), Self::Account(b))
            | (Self::Saved { index: a, .. }, Self::Saved { index: b, .. }) => a == b,
            (
                Self::Folder {
                    account: a,
                    folder_id: x,
                    ..
                },
                Self::Folder {
                    account: b,
                    folder_id: y,
                    ..
                },
            ) => a == b && x == y,
            _ => false,
        }
    }
}

impl ScopeChoice {
    /// A merged mailbox's name: `All inboxes`, `Starred`, `Snoozed`, `Drafts`, `Sent`, `Trash`.
    pub fn unified_name(&self) -> Option<&'static str> {
        match self {
            Self::Unified => Some("All inboxes"),
            Self::Starred => Some("Starred"),
            Self::Snoozed => Some("Snoozed"),
            Self::Drafts => Some("Drafts"),
            Self::Sent => Some("Sent"),
            Self::Trash => Some("Trash"),
            Self::Account(_) | Self::Folder { .. } | Self::Saved { .. } => None,
        }
    }

    /// Every account's mail together.
    pub fn is_unified(&self) -> bool {
        self.unified_name().is_some()
    }

    /// The header counts unread threads here: not in Sent, Trash, Drafts or Snoozed, merged or
    /// an account's own.
    pub fn counts_unread(&self) -> bool {
        match self {
            Self::Sent | Self::Trash | Self::Drafts | Self::Snoozed => false,
            Self::Folder { kind, .. } => !matches!(
                kind,
                FolderKind::Sent | FolderKind::Trash | FolderKind::Drafts
            ),
            Self::Unified | Self::Starred | Self::Account(_) | Self::Saved { .. } => true,
        }
    }
}
