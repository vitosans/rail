use async_imap::types::NameAttribute;

use super::folders::{DiscoveredFolders, resolve_folder_kind, resolve_parent};
use crate::provider::{FolderKind, RemoteFolder, RemoteId};

#[test]
fn test_special_use_attributes() {
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Sent], None),
        FolderKind::Sent
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Drafts], None),
        FolderKind::Drafts
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Trash], None),
        FolderKind::Trash
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Archive], None),
        FolderKind::Archive
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Junk], None),
        FolderKind::Spam
    );
}

#[test]
fn test_user_sent_override() {
    // Override takes precedence over RFC 6154 attribute
    assert_eq!(
        resolve_folder_kind("MySent", &[NameAttribute::Archive], Some("MySent")),
        FolderKind::Sent
    );
    // Case-insensitive override match
    assert_eq!(
        resolve_folder_kind("sent mail", &[], Some("Sent Mail")),
        FolderKind::Sent
    );
}

#[test]
fn test_fallback_name_heuristics() {
    assert_eq!(resolve_folder_kind("INBOX", &[], None), FolderKind::Inbox);
    assert_eq!(resolve_folder_kind("inbox", &[], None), FolderKind::Inbox);
    assert_eq!(
        resolve_folder_kind("Sent Items", &[], None),
        FolderKind::Sent
    );
    assert_eq!(
        resolve_folder_kind("sent mail", &[], None),
        FolderKind::Sent
    );
    assert_eq!(resolve_folder_kind("Drafts", &[], None), FolderKind::Drafts);
    assert_eq!(
        resolve_folder_kind("Deleted Items", &[], None),
        FolderKind::Trash
    );
    assert_eq!(resolve_folder_kind("Trash", &[], None), FolderKind::Trash);
    assert_eq!(resolve_folder_kind("Bin", &[], None), FolderKind::Trash);
    assert_eq!(
        resolve_folder_kind("Archives", &[], None),
        FolderKind::Archive
    );
    assert_eq!(
        resolve_folder_kind("Junk Email", &[], None),
        FolderKind::Spam
    );
    assert_eq!(resolve_folder_kind("Spam", &[], None), FolderKind::Spam);
    assert_eq!(resolve_folder_kind("Personal", &[], None), FolderKind::User);
    assert_eq!(
        resolve_folder_kind("Projects/2026", &[], None),
        FolderKind::User
    );
}

#[test]
fn test_resolve_parent_hierarchy() {
    assert_eq!(
        resolve_parent("Work/Projects", Some("/")),
        Some(RemoteId::from("Work"))
    );
    assert_eq!(
        resolve_parent("Work/Projects/Rail", Some("/")),
        Some(RemoteId::from("Work/Projects"))
    );
    assert_eq!(
        resolve_parent("Archive.2024", Some(".")),
        Some(RemoteId::from("Archive"))
    );
    assert_eq!(resolve_parent("INBOX", Some("/")), None);
    assert_eq!(resolve_parent("Flat", None), None);
    assert_eq!(resolve_parent("Flat", Some("")), None);
}

#[test]
fn test_discovered_folders_helpers() {
    let folders = vec![
        RemoteFolder {
            remote_id: RemoteId::from("INBOX"),
            name: "INBOX".into(),
            kind: FolderKind::Inbox,
            parent: None,
        },
        RemoteFolder {
            remote_id: RemoteId::from("Sent Mail"),
            name: "Sent Mail".into(),
            kind: FolderKind::Sent,
            parent: None,
        },
        RemoteFolder {
            remote_id: RemoteId::from("Drafts"),
            name: "Drafts".into(),
            kind: FolderKind::Drafts,
            parent: None,
        },
    ];

    let disc = DiscoveredFolders::new(folders);
    assert_eq!(disc.sent_mailbox_name(), "Sent Mail");
    assert_eq!(disc.drafts_mailbox_name(), "Drafts");
    assert_eq!(disc.trash_mailbox_name(), None); // No trash folder scenario
    assert_eq!(disc.archive_mailbox_name(), None);
    assert!(disc.find_by_name("inbox").is_some());
    assert!(disc.find_by_id("Drafts").is_some());
}

/// The Sent mailbox discovery settles on, given `sent_folder` and a server that lists a
/// special-use `\Sent` mailbox first and a plain "Sent Items" after it.
async fn sent_mailbox_with(sent_folder: Option<&str>) -> String {
    use super::test_server::{serve, session, within};
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |_| {
        "* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"Sent Items\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
         {tag} OK done\r\n"
            .to_string()
    }));
    let discovered = within(super::folders::discover_folders(&mut session, sent_folder))
        .await
        .unwrap();
    drop(session);
    server.await.unwrap();
    discovered.sent_mailbox_name().to_string()
}

/// Brief 2, F10: with `sent_folder` set, the configured mailbox is where the Sent copy goes
/// and where a send is looked up, even when the server marks another mailbox `\Sent` and
/// lists it first.
#[tokio::test]
async fn the_configured_sent_folder_wins_over_a_special_use_one() {
    assert_eq!(sent_mailbox_with(None).await, "Sent");
    assert_eq!(sent_mailbox_with(Some("sent items")).await, "Sent Items");
    assert_eq!(
        sent_mailbox_with(Some("Outbox Copies")).await,
        "Outbox Copies",
        "a configured mailbox the listing does not show is still the one named"
    );
}

/// #289: a refused `LIST` is an error. Before, it read as an account with no mailboxes.
#[tokio::test]
async fn a_refused_listing_is_an_error_not_an_account_without_mailboxes() {
    use super::test_server::{REFUSALS, is_refusal, ok, refused};
    for refusal in REFUSALS {
        let (discovered, _) = refused(
            "LIST",
            refusal,
            |_| ok(),
            async |session| super::folders::discover_folders(session, None).await,
        )
        .await;
        assert!(is_refusal(&discovered), "{discovered:?}");
    }
}
