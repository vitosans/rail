//! Stable identities for the mail screen's scopes, independent of their display labels.

use rail_core::provider::FolderKind;
use rail_core::splits::SplitId;

#[derive(Debug, Clone, Eq)]
pub enum ScopeChoice {
    Unified,
    /// Eligible inbox conversations without a removal-safe split membership.
    Unsorted,
    /// A rename changes only the label; the stable ID names the view.
    Split {
        id: SplitId,
        name: String,
    },
    Starred,
    Snoozed,
    Sent,
    Trash,
    Drafts,
    /// Configured account position; resolved to the current store ID on each read.
    Account(usize),
    /// The folder ID is its identity; name and kind label the header.
    Folder {
        account: usize,
        folder_id: i64,
        name: String,
        kind: FolderKind,
    },
    /// A saved search in configuration order, with its current display name.
    Saved {
        index: usize,
        name: String,
    },
}

impl PartialEq for ScopeChoice {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unified, Self::Unified)
            | (Self::Unsorted, Self::Unsorted)
            | (Self::Starred, Self::Starred)
            | (Self::Snoozed, Self::Snoozed)
            | (Self::Sent, Self::Sent)
            | (Self::Trash, Self::Trash)
            | (Self::Drafts, Self::Drafts) => true,
            (Self::Account(a), Self::Account(b))
            | (Self::Saved { index: a, .. }, Self::Saved { index: b, .. }) => a == b,
            (Self::Split { id: a, .. }, Self::Split { id: b, .. }) => a == b,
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
    pub fn unified_name(&self) -> Option<&'static str> {
        match self {
            Self::Unified => Some("All inboxes"),
            Self::Unsorted => Some("Unsorted"),
            Self::Starred => Some("Starred"),
            Self::Snoozed => Some("Snoozed"),
            Self::Drafts => Some("Drafts"),
            Self::Sent => Some("Sent"),
            Self::Trash => Some("Trash"),
            Self::Account(_) | Self::Folder { .. } | Self::Saved { .. } | Self::Split { .. } => {
                None
            }
        }
    }

    /// Every configured account's mail together.
    pub fn is_unified(&self) -> bool {
        self.unified_name().is_some() || matches!(self, Self::Split { .. })
    }

    /// Splits count conversations, while ordinary inboxes retain unread counts.
    pub fn counts_unread(&self) -> bool {
        match self {
            Self::Sent
            | Self::Trash
            | Self::Drafts
            | Self::Snoozed
            | Self::Unsorted
            | Self::Split { .. } => false,
            Self::Folder { kind, .. } => !matches!(
                kind,
                FolderKind::Sent | FolderKind::Trash | FolderKind::Drafts
            ),
            Self::Unified | Self::Starred | Self::Account(_) | Self::Saved { .. } => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_sidebar_scope_tracks_identity_across_rename_and_name_reuse() {
        let id: SplitId = "10000000-0000-4000-8000-000000000001".parse().unwrap();
        let other: SplitId = "10000000-0000-4000-8000-000000000002".parse().unwrap();
        let original = ScopeChoice::Split {
            id,
            name: "Billing".into(),
        };
        let renamed = ScopeChoice::Split {
            id,
            name: "Invoices".into(),
        };
        let reused_name = ScopeChoice::Split {
            id: other,
            name: "Billing".into(),
        };
        assert_eq!(original, renamed);
        assert_ne!(original, reused_name);
        assert_ne!(original, ScopeChoice::Unsorted);
        assert!(!original.counts_unread());
        assert!(!ScopeChoice::Unsorted.counts_unread());
        assert!(ScopeChoice::Unified.counts_unread());
    }
}
