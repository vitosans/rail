use super::client::{ImapCapabilities, ImapStream, classify_imap_error};
use super::drafts::*;
use crate::provider::{Mailbox, Outgoing, OutgoingMail, ProviderError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn setup_mock_session() -> (async_imap::Session<ImapStream>, tokio::io::DuplexStream) {
    let (client_io, mut server_io) = tokio::io::duplex(4096);
    let mut client = async_imap::Client::new(ImapStream::Mock(client_io));

    server_io
        .write_all(b"* OK Mock IMAP Server Ready\r\n")
        .await
        .unwrap();
    client.read_response().await.unwrap();

    let login_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        let tag = cmd.split_whitespace().next().unwrap_or("a0000");
        let resp = format!("{tag} OK LOGIN completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
        server_io
    });

    let (session, _) = client
        .login_with_capabilities("user", "pass")
        .await
        .map_err(|(e, _)| classify_imap_error(&e))
        .unwrap();

    let server_io = login_task.await.unwrap();
    (session, server_io)
}

fn sample_outgoing_mail(msg_id: &str) -> OutgoingMail {
    OutgoingMail {
        outgoing: Outgoing {
            from_name: Some("Alice".to_string()),
            from: "alice@example.com".to_string(),
            to: vec![Mailbox {
                name: Some("Bob".to_string()),
                address: "bob@example.com".to_string(),
            }],
            cc: vec![],
            bcc: vec![],
            subject: "Draft Subject".to_string(),
            message_id: msg_id.to_string(),
            in_reply_to: None,
            references: vec![],
            body: "Draft body text".to_string(),
            attachments: vec![],
        },
        thread: None,
        remote: None,
        kind: crate::store::drafts::DraftKind::New,
        source: None,
    }
}

#[tokio::test]
async fn test_save_draft_append_and_find() {
    let (mut session, mut server_io) = setup_mock_session().await;

    let server_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];

        // 1. APPEND "Drafts" (\Draft \Seen) {size}
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        assert!(cmd.to_uppercase().contains("APPEND"));
        let tag = cmd.split_whitespace().next().unwrap().to_string();
        // Server asks for literal bytes
        server_io
            .write_all(b"+ Ready for literal data\r\n")
            .await
            .unwrap();

        // Read literal bytes
        let _ = server_io.read(&mut buf).await.unwrap();
        let resp = format!("{tag} OK [APPENDUID 999 50] APPEND completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();

        // 2. EXAMINE "Drafts"
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        assert!(cmd.to_uppercase().contains("EXAMINE"));
        let tag = cmd.split_whitespace().next().unwrap();
        let resp = format!(
            "* 1 EXISTS\r\n* OK [UIDVALIDITY 999] UIDs valid\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
        );
        server_io.write_all(resp.as_bytes()).await.unwrap();

        // 3. UID SEARCH HEADER Message-ID "draft001@example.com"
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        assert!(cmd.to_uppercase().contains("UID SEARCH"));
        let tag = cmd.split_whitespace().next().unwrap();
        let resp = format!("* SEARCH 50\r\n{tag} OK SEARCH completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
    });

    let mail = sample_outgoing_mail("<draft001@example.com>");
    let caps = ImapCapabilities {
        uidplus_support: true,
        ..Default::default()
    };
    let saved = save_draft(&mut session, &caps, "Drafts", &mail)
        .await
        .unwrap();

    assert_eq!(saved.ids.draft_id, "Drafts:999:50");
    assert_eq!(saved.ids.message_id, "Drafts:999:50");
    server_task.await.unwrap();
}

/// What the scripted server says about the old draft, `Drafts:999:50`: it is there and can
/// be removed, it is gone, or the server refuses to flag it.
#[derive(Clone, Copy)]
enum OldDraft {
    Found,
    Gone,
    Refused,
}

/// A server that answers whatever a draft save sends and records each command's verb, until
/// the client hangs up.
async fn scripted_server(mut io: tokio::io::DuplexStream, old: OldDraft) -> Vec<String> {
    let mut seen = Vec::new();
    let mut buf = vec![0u8; 4096];
    loop {
        let n = io.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            return seen;
        }
        let raw = String::from_utf8_lossy(&buf[..n]).to_string();
        let tag = raw.split_whitespace().next().unwrap_or("a0").to_string();
        let cmd = raw.to_uppercase();
        let (verb, answer) = if cmd.contains("APPEND") {
            io.write_all(b"+ go\r\n").await.unwrap();
            let _ = io.read(&mut buf).await.unwrap();
            ("APPEND", format!("{tag} OK APPEND completed\r\n"))
        } else if cmd.contains("UID SEARCH UID") {
            let found = if matches!(old, OldDraft::Gone) {
                ""
            } else {
                " 50"
            };
            ("LOOKUP", format!("* SEARCH{found}\r\n{tag} OK done\r\n"))
        } else if cmd.contains("UID SEARCH") {
            ("SEARCH", format!("* SEARCH 51\r\n{tag} OK done\r\n"))
        } else if cmd.contains("UID STORE") {
            let answer = match old {
                OldDraft::Refused => format!("{tag} NO the mailbox is read-only\r\n"),
                OldDraft::Found | OldDraft::Gone => format!("{tag} OK done\r\n"),
            };
            ("STORE", answer)
        } else if cmd.contains("UID EXPUNGE") {
            ("EXPUNGE", format!("{tag} OK done\r\n"))
        } else {
            let answer = format!("* 1 EXISTS\r\n* OK [UIDVALIDITY 999] valid\r\n{tag} OK done\r\n");
            ("SELECT", answer)
        };
        seen.push(verb.to_string());
        io.write_all(answer.as_bytes()).await.unwrap();
    }
}

/// Save an update of the draft `Drafts:999:50` and return the result with what the server saw.
async fn update_draft(
    uidplus: bool,
    old: OldDraft,
) -> (
    Result<crate::provider::SavedDraft, ProviderError>,
    Vec<String>,
) {
    let (mut session, server_io) = setup_mock_session().await;
    let server = tokio::spawn(scripted_server(server_io, old));
    let mut mail = sample_outgoing_mail("<draft001@example.com>");
    mail.remote = Some(crate::provider::DraftIds {
        draft_id: "Drafts:999:50".into(),
        message_id: "Drafts:999:50".into(),
    });
    let caps = ImapCapabilities {
        uidplus_support: uidplus,
        ..Default::default()
    };
    let saved = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        save_draft(&mut session, &caps, "Drafts", &mail),
    )
    .await
    .expect("the save answers");
    drop(session);
    (saved, server.await.unwrap())
}

/// Second review, must fix 5: without UIDPLUS the old copy cannot be removed. The update is
/// refused, not appended beside it, so saves do not pile up.
#[tokio::test]
async fn a_draft_update_without_uidplus_is_refused_and_nothing_is_appended() {
    let (saved, seen) = update_draft(false, OldDraft::Found).await;
    assert!(
        matches!(saved, Err(ProviderError::Permanent { .. })),
        "{saved:?}"
    );
    assert!(!seen.contains(&"APPEND".to_string()), "{seen:?}");
}

#[tokio::test]
async fn a_draft_update_whose_old_copy_cannot_be_removed_appends_nothing() {
    let (saved, seen) = update_draft(true, OldDraft::Refused).await;
    assert!(
        matches!(saved, Err(ProviderError::Permanent { .. })),
        "{saved:?}"
    );
    assert_eq!(seen, ["SELECT", "LOOKUP", "STORE"], "no expunge, no append");
}

/// The old copy is already gone (another client deleted it): there is nothing to pile up on,
/// so the update is saved.
#[tokio::test]
async fn a_draft_update_whose_old_copy_is_gone_is_saved() {
    let (saved, seen) = update_draft(true, OldDraft::Gone).await;
    assert_eq!(saved.unwrap().ids.draft_id, "Drafts:999:51");
    assert!(seen.contains(&"APPEND".to_string()), "{seen:?}");
}

#[tokio::test]
async fn a_draft_update_replaces_the_old_copy() {
    let (saved, seen) = update_draft(true, OldDraft::Found).await;
    assert_eq!(saved.unwrap().ids.draft_id, "Drafts:999:51");
    assert_eq!(
        seen,
        [
            "SELECT", "LOOKUP", "STORE", "EXPUNGE", "APPEND", "SELECT", "SEARCH"
        ]
    );
}

/// Delete `Drafts:999:50` on a server with UIDPLUS; the result and what the server saw.
async fn delete_old_draft(old: OldDraft) -> (Result<(), ProviderError>, Vec<String>) {
    let (mut session, server_io) = setup_mock_session().await;
    let server = tokio::spawn(scripted_server(server_io, old));
    let caps = ImapCapabilities {
        uidplus_support: true,
        ..Default::default()
    };
    let deleted = delete_draft(&mut session, &caps, "Drafts:999:50").await;
    drop(session);
    (deleted, server.await.unwrap())
}

#[tokio::test]
async fn deleting_a_draft_flags_it_and_expunges_only_its_uid() {
    let (deleted, seen) = delete_old_draft(OldDraft::Found).await;
    assert_eq!(deleted, Ok(()));
    assert_eq!(seen, ["SELECT", "LOOKUP", "STORE", "EXPUNGE"]);
}

#[tokio::test]
async fn deleting_a_draft_the_server_no_longer_has_is_not_found() {
    let (deleted, seen) = delete_old_draft(OldDraft::Gone).await;
    assert_eq!(deleted, Err(ProviderError::NotFound));
    assert_eq!(seen, ["SELECT", "LOOKUP"]);
}

/// A tagged `NO` to the flag change is an error, not a quiet success.
#[tokio::test]
async fn a_refused_flag_change_is_reported() {
    let (deleted, _) = delete_old_draft(OldDraft::Refused).await;
    assert!(
        matches!(deleted, Err(ProviderError::Permanent { .. })),
        "{deleted:?}"
    );
}

#[tokio::test]
async fn deleting_a_draft_from_another_uidvalidity_is_not_found() {
    let (mut session, server_io) = setup_mock_session().await;
    let server = tokio::spawn(scripted_server(server_io, OldDraft::Found));
    let caps = ImapCapabilities {
        uidplus_support: true,
        ..Default::default()
    };
    let deleted = delete_draft(&mut session, &caps, "Drafts:1000:50").await;
    drop(session);
    assert_eq!(deleted, Err(ProviderError::NotFound));
    assert_eq!(server.await.unwrap(), ["SELECT"]);
}

/// A Drafts mailbox at UIDVALIDITY 999 that holds UID 50 and takes every command.
fn drafts_mailbox(command: &str) -> String {
    use super::test_server::{found, ok, selected};
    if command.starts_with("SELECT") || command.starts_with("EXAMINE") {
        selected(999)
    } else if command.starts_with("UID SEARCH") {
        found(&[50])
    } else {
        ok()
    }
}

/// #289: a refused search is an error for a draft lookup and for the existence check before
/// a delete. Before, the lookup read as "no such draft" and the check as "already gone", so
/// an update appended a second copy beside the old one it never removed.
#[tokio::test]
async fn a_refused_draft_search_is_an_error_and_an_update_appends_nothing() {
    use super::test_server::{REFUSALS, is_refusal, refused};
    let caps = ImapCapabilities {
        uidplus_support: true,
        ..Default::default()
    };
    let mut mail = sample_outgoing_mail("<draft001@example.com>");
    mail.remote = Some(crate::provider::DraftIds {
        draft_id: "Drafts:999:50".into(),
        message_id: "Drafts:999:50".into(),
    });
    for refusal in REFUSALS {
        let (found, _) = refused("UID SEARCH", refusal, drafts_mailbox, async |s| {
            find_draft(s, "Drafts", "<draft001@example.com>").await
        })
        .await;
        assert!(is_refusal(&found), "{found:?}");
        let (deleted, seen) = refused("UID SEARCH", refusal, drafts_mailbox, async |s| {
            delete_draft(s, &caps, "Drafts:999:50").await
        })
        .await;
        assert!(is_refusal(&deleted), "{deleted:?}");
        assert!(!seen.iter().any(|c| c.contains("STORE")), "{seen:?}");
        let (saved, seen) = refused("UID SEARCH", refusal, drafts_mailbox, async |s| {
            save_draft(s, &caps, "Drafts", &mail).await
        })
        .await;
        assert!(is_refusal(&saved), "{saved:?}");
        assert!(!seen.iter().any(|c| c.starts_with("APPEND")), "{seen:?}");
    }
}

/// A new draft was appended and only the search for its UID is refused: the draft is saved
/// (failing here would make the next attempt append it again) under the placeholder id it
/// also gets when the search finds nothing.
#[tokio::test]
async fn a_new_draft_whose_uid_lookup_is_refused_is_still_saved_once() {
    use super::test_server::{REFUSALS, refused};
    let caps = ImapCapabilities::default();
    let mail = sample_outgoing_mail("<draft001@example.com>");
    for refusal in REFUSALS {
        let (saved, seen) = refused("UID SEARCH", refusal, drafts_mailbox, async |s| {
            save_draft(s, &caps, "Drafts", &mail).await
        })
        .await;
        assert_eq!(
            saved.unwrap().ids.draft_id,
            "Drafts:0:<draft001@example.com>"
        );
        assert_eq!(seen.iter().filter(|c| c.starts_with("APPEND")).count(), 1);
    }
}
