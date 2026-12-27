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
    let deleted = delete_draft(&mut session, &caps, "Drafts", "Drafts:999:50").await;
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
    let deleted = delete_draft(&mut session, &caps, "Drafts", "Drafts:1000:50").await;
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
            delete_draft(s, &caps, "Drafts", "Drafts:999:50").await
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

/// A Drafts mailbox that keeps what is appended. The search for a new draft's UID (the one
/// after `EXAMINE`) answers `lookup`, so every save ends in the placeholder id; the search
/// after `SELECT` answers `removal`, or the truth when that is `None`: as on a real server,
/// every draft whose Message-ID contains the text asked for, whatever its letter case. A
/// fetch returns the Message-ID header of each UID named, folded and in lower-case letters.
async fn placeholder_draft<T>(
    lookup: fn() -> String,
    removal: Option<fn() -> String>,
    work: impl AsyncFnOnce(&mut async_imap::Session<ImapStream>, &dyn Fn() -> usize) -> T,
) -> T {
    use super::test_server::{found, selected, serve, session, within};
    let copies = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u32, String)>::new()));
    let (held, mut read_only) = (copies.clone(), false);
    let (mut session, io) = session().await;
    let server = tokio::spawn(serve(io, move |command| {
        let mut held = held.lock().unwrap();
        let named = |uid: &u32| {
            command
                .split([' ', ','])
                .any(|word| word == uid.to_string())
        };
        match command.split(' ').nth(1).unwrap_or_default() {
            _ if command.starts_with("APPEND") => {
                let id = command.lines().find_map(|l| l.strip_prefix("Message-ID:"));
                let next = held.last().map_or(1, |(uid, _)| uid + 1);
                held.push((next, id.unwrap().trim().to_string()));
            }
            _ if !command.starts_with("UID") => read_only = command.starts_with("EXAMINE"),
            "SEARCH" if read_only => return lookup(),
            "SEARCH" => {
                let asked = command.split('"').nth(1).unwrap().to_lowercase();
                let hits = held
                    .iter()
                    .filter(|(_, id)| id.to_lowercase().contains(&asked));
                let hits: Vec<u32> = hits.map(|(uid, _)| *uid).collect();
                return removal.map_or_else(|| found(&hits), |answer| answer());
            }
            "FETCH" => {
                let named = held.iter().filter(|(uid, _)| named(uid));
                let records = named.map(|(uid, id)| {
                    let header = format!("message-id:\r\n {id}\r\n\r\n");
                    let size = header.len();
                    format!("* {uid} FETCH (UID {uid} BODY[HEADER.FIELDS (MESSAGE-ID)] {{{size}}}\r\n{header})\r\n")
                });
                return records.chain([super::test_server::ok()]).collect();
            }
            "EXPUNGE" => held.retain(|(uid, _)| !named(uid)),
            _ => {}
        }
        selected(999)
    }));
    let result = within(work(&mut session, &|| copies.lock().unwrap().len())).await;
    drop(session);
    server.await.unwrap();
    result
}

/// Review of #289, F1: a draft saved under the placeholder id (its UID lookup failed or found
/// nothing) is replaced by an update and removed by a delete. Before, the placeholder read as
/// "no such draft": an update appended a second copy and a delete left the copy behind.
#[tokio::test]
async fn a_draft_saved_under_a_placeholder_id_is_replaced_and_deleted() {
    use super::test_server::{bad, found, no};
    const PLACEHOLDER: &str = "Drafts:0:<draft001@example.com>";
    for (uidplus, lookup) in [
        (true, no as fn() -> String),
        (true, bad),
        (true, || found(&[])),
    ] {
        let caps = ImapCapabilities {
            uidplus_support: uidplus,
            ..Default::default()
        };
        placeholder_draft(lookup, None, async |session, copies| {
            let mut mail = sample_outgoing_mail("<draft001@example.com>");
            let saved = save_draft(session, &caps, "Drafts", &mail).await.unwrap();
            assert_eq!(saved.ids.draft_id, PLACEHOLDER);
            mail.remote = Some(saved.ids);
            let updated = save_draft(session, &caps, "Drafts", &mail).await.unwrap();
            assert_eq!((updated.ids.draft_id.as_str(), copies()), (PLACEHOLDER, 1));
            let deleted = delete_draft(session, &caps, "Drafts", PLACEHOLDER).await;
            assert_eq!((deleted, copies()), (Ok(()), 0));
            let again = delete_draft(session, &caps, "Drafts", PLACEHOLDER).await;
            assert_eq!(again, Err(ProviderError::NotFound), "found nothing: gone");
        })
        .await;
    }
}

/// Without UIDPLUS one message cannot be removed safely, and a lookup the server refuses says
/// nothing about the draft: both are errors (never "already gone"), and nothing is appended.
#[tokio::test]
async fn a_placeholder_draft_that_cannot_be_looked_up_or_removed_is_an_error() {
    use super::test_server::{REFUSALS, found, is_refusal};
    const PLACEHOLDER: &str = "Drafts:0:<draft001@example.com>";
    let cases = REFUSALS.map(|refusal| (true, Some(refusal)));
    for (uidplus, removal) in cases.into_iter().chain([(false, None)]) {
        let caps = ImapCapabilities {
            uidplus_support: uidplus,
            ..Default::default()
        };
        placeholder_draft(
            || found(&[]),
            removal,
            async |session, copies| {
                let mut mail = sample_outgoing_mail("<draft001@example.com>");
                let saved = save_draft(session, &caps, "Drafts", &mail).await.unwrap();
                mail.remote = Some(saved.ids);
                let updated = save_draft(session, &caps, "Drafts", &mail).await;
                let deleted = delete_draft(session, &caps, "Drafts", PLACEHOLDER).await;
                for result in [updated.map(|_| ()), deleted] {
                    assert!(
                        matches!(result, Err(ProviderError::Permanent { .. })),
                        "{result:?}"
                    );
                    assert_eq!(uidplus, is_refusal(&result), "{result:?}");
                }
                assert_eq!(copies(), 1);
            },
        )
        .await;
    }
}

/// Review round 2, H1: the server's `HEADER` search matches a part of a Message-ID in any
/// letter case, so it only names candidates. A placeholder delete removes the one draft whose
/// Message-ID is exactly its own. Before, it expunged every hit: two other drafts went too.
#[tokio::test]
async fn a_placeholder_delete_removes_only_the_draft_with_exactly_its_message_id() {
    use super::test_server::found;
    let caps = ImapCapabilities::from_strs(["UIDPLUS"]);
    let ids = [
        "<draft001@example.com>",
        "<old-draft001@example.com.au>",
        "<DRAFT001@example.com>",
    ];
    placeholder_draft(
        || found(&[]),
        None,
        async |session, copies| {
            for id in ids {
                let mail = sample_outgoing_mail(id);
                save_draft(session, &caps, "Drafts", &mail).await.unwrap();
            }
            for (done, id) in ids.iter().enumerate() {
                let deleted =
                    delete_draft(session, &caps, "Drafts", &format!("Drafts:0:{id}")).await;
                assert_eq!((deleted, copies()), (Ok(()), ids.len() - done - 1), "{id}");
            }
        },
    )
    .await;
}

/// Two drafts with exactly one Message-ID (another mail client copied the draft and kept its
/// id): Rail does not choose. Update and delete both stop, and the update appends nothing.
#[tokio::test]
async fn several_drafts_with_one_message_id_are_all_left_alone() {
    use super::test_server::found;
    const PLACEHOLDER: &str = "Drafts:0:<draft001@example.com>";
    let caps = ImapCapabilities::from_strs(["UIDPLUS"]);
    placeholder_draft(
        || found(&[]),
        None,
        async |session, copies| {
            let mut mail = sample_outgoing_mail("<draft001@example.com>");
            for _ in 0..2 {
                let saved = save_draft(session, &caps, "Drafts", &mail).await.unwrap();
                assert_eq!(saved.ids.draft_id, PLACEHOLDER);
            }
            mail.remote = Some(crate::provider::DraftIds {
                draft_id: PLACEHOLDER.into(),
                message_id: PLACEHOLDER.into(),
            });
            let updated = save_draft(session, &caps, "Drafts", &mail).await;
            let deleted = delete_draft(session, &caps, "Drafts", PLACEHOLDER).await;
            for result in [updated.map(|_| ()), deleted] {
                let error = result.unwrap_err();
                assert!(
                    matches!(error, ProviderError::Permanent { .. }),
                    "{error:?}"
                );
                assert!(error.to_string().starts_with("several drafts"), "{error}");
            }
            assert_eq!(copies(), 2, "nothing removed, nothing appended");
        },
    )
    .await;
}

/// A placeholder that names another mailbox, or no well-formed Message-ID, is refused before
/// the server is asked anything.
#[tokio::test]
async fn a_placeholder_for_another_mailbox_or_without_a_message_id_is_refused_untouched() {
    use super::test_server::{no, refused};
    let caps = ImapCapabilities::from_strs(["UIDPLUS"]);
    for id in [
        "INBOX:0:<draft001@example.com>",
        "Drafts:0:<>",
        "Drafts:0:<draft 001@example.com>",
        "Drafts:0:draft001@example.com",
        "Drafts:0:<draft001>",
    ] {
        let (deleted, seen) = refused("nothing", no, drafts_mailbox, async |s| {
            delete_draft(s, &caps, "Drafts", id).await
        })
        .await;
        assert!(
            matches!(deleted, Err(ProviderError::Permanent { .. })),
            "{id}: {deleted:?}"
        );
        assert!(seen.is_empty(), "{id}: {seen:?}");
    }
}

/// Review round 3, J1: a numeric id names its mailbox and UIDVALIDITY, so its delete needs no
/// `LIST`. Before, a refused `LIST` failed the cleanup of a draft that could be removed.
#[tokio::test]
async fn a_numeric_draft_delete_does_not_depend_on_list() {
    use super::test_server::{REFUSALS, refused};
    let caps = ImapCapabilities::from_strs(["UIDPLUS"]);
    for refusal in REFUSALS {
        let (deleted, seen) = refused("LIST", refusal, drafts_mailbox, async |s| {
            delete_draft_in_account(s, &caps, None, "Drafts:999:50").await
        })
        .await;
        assert_eq!(deleted, Ok(()));
        assert!(
            seen.iter().any(|c| c.starts_with("UID EXPUNGE")),
            "{seen:?}"
        );
    }
}

/// A delete, then an update, of the placeholder draft `<draft001@example.com>` in a Drafts
/// mailbox whose search names `uids` and whose header fetch answers `headers` (an empty header
/// is `NIL`): each result, and whether the server was asked to change anything.
async fn placeholder_against(
    uids: &'static [u32],
    headers: &'static [(u32, &str)],
) -> [(Result<(), ProviderError>, bool); 2] {
    use super::test_server::{found, ok, refused, selected};
    const PLACEHOLDER: &str = "Drafts:0:<draft001@example.com>";
    let caps = ImapCapabilities::from_strs(["UIDPLUS"]);
    let mut mail = sample_outgoing_mail("<draft001@example.com>");
    mail.remote = Some(crate::provider::DraftIds {
        draft_id: PLACEHOLDER.into(),
        message_id: PLACEHOLDER.into(),
    });
    let mut results = Vec::new();
    for update in [false, true] {
        let answer = move |command: &str| match command.split(' ').nth(1).unwrap_or_default() {
            "SEARCH" => found(uids),
            "FETCH" => {
                let records = headers.iter().map(|(uid, header)| {
                    let literal = format!("{{{}}}\r\n{header}", header.len());
                    let data = if header.is_empty() { "NIL" } else { &literal };
                    format!("* {uid} FETCH (UID {uid} BODY[HEADER.FIELDS (MESSAGE-ID)] {data})\r\n")
                });
                records.chain([ok()]).collect()
            }
            _ if command.starts_with("UID") || command.starts_with("APPEND") => ok(),
            _ => selected(999),
        };
        let (result, seen) = refused("nothing", ok, answer, async |s| match update {
            true => save_draft(s, &caps, "Drafts", &mail).await.map(|_| ()),
            false => delete_draft(s, &caps, "Drafts", PLACEHOLDER).await,
        })
        .await;
        let changes = ["UID STORE", "UID EXPUNGE", "APPEND"];
        let changed = seen
            .iter()
            .any(|c| changes.iter().any(|v| c.starts_with(v)));
        results.push((result, changed));
    }
    [results.remove(0), results.remove(0)]
}

/// J2: a tagged `OK` does not prove every candidate's header arrived. A candidate that sent
/// none (or `NIL`) may be the draft, or a second copy of it: nothing is changed on the server
/// and the error is one to retry. Before, UID 7 was expunged, or the update appended a copy.
#[tokio::test]
async fn a_candidate_draft_without_a_header_stops_the_delete_and_the_update() {
    const OURS: &str = "Message-ID: <draft001@example.com>\r\n\r\n";
    let partial = placeholder_against(&[7, 8], &[(7, OURS)]).await;
    let none = placeholder_against(&[7], &[]).await;
    let nil = placeholder_against(&[7], &[(7, "")]).await;
    let no_field = placeholder_against(&[7], &[(7, "\r\n")]).await;
    for (result, changed) in [partial, none, nil, no_field].into_iter().flatten() {
        let error = result.unwrap_err();
        assert!(
            matches!(error, ProviderError::Transient { .. }),
            "{error:?}"
        );
        assert!(
            error
                .to_string()
                .contains("header of every candidate draft")
        );
        assert!(!changed, "nothing is flagged, expunged or appended");
    }
}

/// J3: whitespace and RFC 5322 comments around the id are still that id. Before, the comment
/// made it another id: a discard left the draft behind and an update appended beside it.
#[tokio::test]
async fn a_message_id_with_a_comment_or_whitespace_around_it_is_the_draft() {
    for header in [
        "Message-ID: <draft001@example.com> (draft)\r\n\r\n",
        "Message-ID: (a \\) (nested) one)\r\n\t<draft001@example.com>  \r\n\r\n",
    ] {
        let headers = Box::leak(Box::new([(7, header)]));
        for (result, changed) in placeholder_against(&[7], headers).await {
            assert_eq!((result, changed), (Ok(()), true), "{header}");
        }
    }
}

/// J3: a candidate with two Message-ID fields, or one with other text beside an id, is neither
/// the draft nor another one. Rail changes nothing and says it cannot tell. Before, the first
/// was expunged on one matching field and the second read as "no such draft".
#[tokio::test]
async fn a_candidate_with_an_ambiguous_message_id_stops_the_delete_and_the_update() {
    const OURS: &str = "Message-ID: <draft001@example.com>\r\n\r\n";
    for header in [
        "Message-ID: <draft001@example.com>\r\nMessage-ID: <other@example.com>\r\n\r\n",
        "Message-ID: <draft001@example.com> stray\r\n\r\n",
        "Message-ID: <draft001@example.com> <other@example.com>\r\n\r\n",
        "Message-ID: <draft001@example.com> (open\r\n\r\n",
    ] {
        let headers = Box::leak(Box::new([(7, OURS), (8, header)]));
        for (result, changed) in placeholder_against(&[7, 8], headers).await {
            let error = result.unwrap_err();
            assert!(
                matches!(error, ProviderError::Permanent { .. }),
                "{error:?}"
            );
            assert!(error.to_string().starts_with("Rail cannot tell"), "{error}");
            assert!(!changed, "{header}");
        }
    }
}
