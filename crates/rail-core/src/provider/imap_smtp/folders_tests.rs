use async_imap::types::NameAttribute;

use super::folders::{DiscoveredFolders, resolve_folder_kind, resolve_parent};
use crate::provider::{FolderKind, RemoteFolder, RemoteId};

#[test]
fn test_special_use_attributes() {
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Sent]),
        FolderKind::Sent
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Drafts]),
        FolderKind::Drafts
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Trash]),
        FolderKind::Trash
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Archive]),
        FolderKind::Archive
    );
    assert_eq!(
        resolve_folder_kind("ArbitraryName", &[NameAttribute::Junk]),
        FolderKind::Spam
    );
}

#[test]
fn test_fallback_name_heuristics() {
    assert_eq!(resolve_folder_kind("INBOX", &[]), FolderKind::Inbox);
    assert_eq!(resolve_folder_kind("inbox", &[]), FolderKind::Inbox);
    assert_eq!(resolve_folder_kind("Sent Items", &[]), FolderKind::Sent);
    assert_eq!(resolve_folder_kind("sent mail", &[]), FolderKind::Sent);
    assert_eq!(resolve_folder_kind("Drafts", &[]), FolderKind::Drafts);
    assert_eq!(resolve_folder_kind("Deleted Items", &[]), FolderKind::Trash);
    assert_eq!(resolve_folder_kind("Trash", &[]), FolderKind::Trash);
    assert_eq!(resolve_folder_kind("Bin", &[]), FolderKind::Trash);
    assert_eq!(resolve_folder_kind("Archives", &[]), FolderKind::Archive);
    assert_eq!(resolve_folder_kind("Junk Email", &[]), FolderKind::Spam);
    assert_eq!(resolve_folder_kind("Spam", &[]), FolderKind::Spam);
    assert_eq!(resolve_folder_kind("Personal", &[]), FolderKind::User);
    assert_eq!(resolve_folder_kind("Projects/2026", &[]), FolderKind::User);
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

/// What discovery settles on, given `sent_folder` and a server that lists a special-use
/// `\Sent` mailbox first, a plain "Sent Items" after it, and two mailboxes of which one
/// reads as the other is spelled (`R&--D` is shown as `R&-D`, which is marked `\Archive`).
async fn discovered_with(sent_folder: Option<&str>) -> DiscoveredFolders {
    use super::test_server::{serve, session, within};
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |_| {
        "* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"Sent Items\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"R&--D\"\r\n\
         * LIST (\\HasNoChildren \\Archive) \"/\" \"R&-D\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
         {tag} OK done\r\n"
            .to_string()
    }));
    let discovered = within(super::folders::discover_folders(&mut session, sent_folder))
        .await
        .unwrap();
    drop(session);
    server.await.unwrap();
    discovered
}

async fn sent_mailbox_with(sent_folder: Option<&str>) -> String {
    let discovered = discovered_with(sent_folder).await;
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

/// Issue #291: the listed mailbox `sent_folder` names is the only Sent mailbox, so the sidebar
/// has one Sent row. The server's own `\\Sent` mailbox is then an ordinary folder. A setting
/// that names no listed mailbox takes nothing from the server's.
#[tokio::test]
async fn the_configured_sent_folder_is_the_only_sent_mailbox() {
    let sent = |discovered: &DiscoveredFolders| -> Vec<String> {
        (discovered.folders.iter())
            .filter(|f| f.kind == FolderKind::Sent)
            .map(|f| f.remote_id.to_string())
            .collect()
    };

    let configured = discovered_with(Some("R&-D")).await;
    assert_eq!(sent(&configured), ["R&-D"]);
    assert_eq!(
        configured.find_by_id("Sent").unwrap().kind,
        FolderKind::User
    );
    assert_eq!(
        sent(&discovered_with(Some("sent items")).await),
        ["Sent Items"]
    );

    let unlisted = discovered_with(Some("Outbox Copies")).await;
    assert_eq!(sent(&unlisted), sent(&discovered_with(None).await));
    assert!(sent(&unlisted).contains(&"Sent".to_string()));
}

/// `sent_folder` names one mailbox: the one the server spells that way, before one that only
/// reads that way, wherever each stands in the listing. Only that one is the Sent mailbox,
/// whatever the server marks it as.
#[tokio::test]
async fn the_configured_sent_folder_is_the_servers_spelling_before_the_name_shown() {
    let kinds = |discovered: &DiscoveredFolders| {
        ["R&--D", "R&-D"].map(|id| discovered.find_by_id(id).unwrap().kind)
    };

    let spelled = discovered_with(Some("R&-D")).await;
    assert_eq!(spelled.sent_mailbox_name(), "R&-D");
    assert_eq!(kinds(&spelled), [FolderKind::User, FolderKind::Sent]);
    assert_eq!(kinds(&discovered_with(None).await)[1], FolderKind::Archive);

    let read = discovered_with(Some("R&D")).await;
    assert_eq!(read.sent_mailbox_name(), "R&-D", "no mailbox is spelled so");
    assert_eq!(kinds(&read), [FolderKind::User, FolderKind::Sent]);

    let shift_case = discovered_with(Some("r&--d")).await;
    assert_eq!(
        shift_case.sent_mailbox_name(),
        "R&--D",
        "ASCII case, as before"
    );
    assert_eq!(kinds(&shift_case), [FolderKind::Sent, FolderKind::Archive]);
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

/// #313: a mailbox's name arrives in modified UTF-7. The name shown is decoded; the id Rail
/// sends back to the server, as a parent and as the Drafts, Trash and Sent mailbox, is the
/// wire text untouched.
#[tokio::test]
async fn a_listed_mailbox_shows_its_decoded_name_and_keeps_its_wire_id() {
    use super::test_server::{serve, session, within};
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, |_| {
        "* LIST (\\HasNoChildren) \"/\" \"qa289 B&APw-ro &ZeVnLA-\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"qa289 B&APw-ro &ZeVnLA-/&U,BTFw-\"\r\n\
         * LIST (\\HasNoChildren \\Drafts) \"/\" \"Entw&APw-rfe\"\r\n\
         * LIST (\\HasNoChildren \\Trash) \"/\" \"Papierkorb &- M&APw-ll\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"Gesendet &2D3eAA-\"\r\n\
         * LIST (\\HasNoChildren) \"/\" \"R&D\"\r\n\
         {tag} OK done\r\n"
            .to_string()
    }));
    let sent = Some("gesendet \u{1f600}");

    let discovered = within(super::folders::discover_folders(&mut session, sent))
        .await
        .unwrap();
    drop(session);
    server.await.unwrap();

    let listed: Vec<(&str, &str, Option<&str>)> = (discovered.folders.iter())
        .map(|f| (f.remote_id.as_str(), f.name.as_str(), f.parent.as_deref()))
        .collect();
    let office = "qa289 B&APw-ro &ZeVnLA-";
    assert_eq!(
        listed,
        [
            (office, "qa289 Büro 日本", None),
            (
                "qa289 B&APw-ro &ZeVnLA-/&U,BTFw-",
                "qa289 Büro 日本/台北",
                Some(office)
            ),
            ("Entw&APw-rfe", "Entwürfe", None),
            ("Papierkorb &- M&APw-ll", "Papierkorb & Müll", None),
            ("Gesendet &2D3eAA-", "Gesendet \u{1f600}", None),
            ("R&D", "R&D", None),
        ]
    );
    assert_eq!(discovered.drafts_mailbox_name(), "Entw&APw-rfe");
    assert_eq!(
        discovered.trash_mailbox_name(),
        Some("Papierkorb &- M&APw-ll")
    );
    assert_eq!(discovered.sent_mailbox_name(), "Gesendet &2D3eAA-");
    assert_eq!(
        discovered
            .find_by_kind(FolderKind::Sent)
            .map(|f| f.name.as_str()),
        Some("Gesendet \u{1f600}"),
        "`sent_folder` may be written as the name reads"
    );
}
