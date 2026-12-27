use super::client::{ImapStream, classify_imap_error};
use super::send::*;
use crate::provider::{Mailbox, Outgoing, OutgoingMail};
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
            subject: "Send Subject".to_string(),
            message_id: msg_id.to_string(),
            in_reply_to: None,
            references: vec![],
            body: "Send body text".to_string(),
            attachments: vec![],
        },
        thread: None,
        remote: None,
        kind: crate::store::drafts::DraftKind::New,
        source: None,
    }
}

#[tokio::test]
async fn test_check_sent_already_found() {
    let (mut session, mut server_io) = setup_mock_session().await;

    let server_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];

        // 1. EXAMINE "Sent"
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        assert!(cmd.to_uppercase().contains("EXAMINE"));
        let tag = cmd.split_whitespace().next().unwrap();
        let resp = format!(
            "* 1 EXISTS\r\n* OK [UIDVALIDITY 777] UIDs valid\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
        );
        server_io.write_all(resp.as_bytes()).await.unwrap();

        // 2. UID SEARCH HEADER Message-ID "sent001@example.com"
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        assert!(cmd.to_uppercase().contains("UID SEARCH"));
        let tag = cmd.split_whitespace().next().unwrap();
        let resp = format!("* SEARCH 10\r\n{tag} OK SEARCH completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
    });

    let already = check_sent_already(&mut session, "Sent", "<sent001@example.com>")
        .await
        .unwrap();
    assert!(already);
    server_task.await.unwrap();
}

#[tokio::test]
async fn test_check_sent_already_not_found() {
    let (mut session, mut server_io) = setup_mock_session().await;

    let server_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 1024];

        // 1. EXAMINE "Sent"
        let n = server_io.read(&mut buf).await.unwrap();
        let tag = cmd_tag(&buf[..n]);
        let resp = format!(
            "* 0 EXISTS\r\n* OK [UIDVALIDITY 777] UIDs valid\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
        );
        server_io.write_all(resp.as_bytes()).await.unwrap();

        // 2. UID SEARCH
        let n = server_io.read(&mut buf).await.unwrap();
        let tag = cmd_tag(&buf[..n]);
        let resp = format!("* SEARCH\r\n{tag} OK SEARCH completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
    });

    let already = check_sent_already(&mut session, "Sent", "<not_found@example.com>")
        .await
        .unwrap();
    assert!(!already);
    server_task.await.unwrap();
}

#[tokio::test]
async fn test_append_to_sent_success() {
    let (mut session, mut server_io) = setup_mock_session().await;

    let server_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];

        // 1. APPEND "Sent" (\Seen)
        let n = server_io.read(&mut buf).await.unwrap();
        let tag = cmd_tag(&buf[..n]);
        server_io.write_all(b"+ Ready\r\n").await.unwrap();

        let _ = server_io.read(&mut buf).await.unwrap();
        let resp = format!("{tag} OK APPEND completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();

        // 2. EXAMINE "Sent"
        let n = server_io.read(&mut buf).await.unwrap();
        let tag = cmd_tag(&buf[..n]);
        let resp = format!(
            "* 1 EXISTS\r\n* OK [UIDVALIDITY 777] UIDs valid\r\n{tag} OK [READ-ONLY] EXAMINE completed\r\n"
        );
        server_io.write_all(resp.as_bytes()).await.unwrap();

        // 3. UID SEARCH
        let n = server_io.read(&mut buf).await.unwrap();
        let tag = cmd_tag(&buf[..n]);
        let resp = format!("* SEARCH 15\r\n{tag} OK SEARCH completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
    });

    let mail = sample_outgoing_mail("<sent_msg@example.com>");
    let sent_id = append_to_sent(&mut session, "Sent", &mail).await.unwrap();
    assert_eq!(sent_id, Some("Sent:777:15".to_string()));
    server_task.await.unwrap();
}

fn cmd_tag(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .split_whitespace()
        .next()
        .unwrap_or("A0000")
        .to_string()
}

mod sent_lookup {
    //! `check_sent_already` against the scripted server.

    use super::super::send::check_sent_already;
    use super::super::test_server::{
        REFUSALS, found, is_refusal, no, refused, selected, serve, session, within,
    };
    use crate::provider::ProviderError;

    async fn lookup(
        answer: impl FnMut(&str) -> String + Send + 'static,
    ) -> (Result<bool, ProviderError>, Vec<String>) {
        let (mut session, io) = session().await;
        let server = tokio::spawn(serve(io, answer));
        let sent = within(check_sent_already(&mut session, "Sent", "<m1@example.com>")).await;
        drop(session);
        (sent, server.await.unwrap())
    }

    fn sent_mailbox(uids: &'static [u32]) -> impl FnMut(&str) -> String + Send {
        move |command| {
            if command.starts_with("EXAMINE") {
                selected(5)
            } else {
                found(uids)
            }
        }
    }

    #[tokio::test]
    async fn a_message_in_sent_is_sent_already_and_one_that_is_not_there_is_not() {
        let (there, seen) = lookup(sent_mailbox(&[12])).await;
        assert_eq!(there, Ok(true));
        assert_eq!(
            seen,
            [
                "EXAMINE \"Sent\"",
                "UID SEARCH HEADER Message-ID \"m1@example.com\""
            ]
        );
        let (missing, _) = lookup(sent_mailbox(&[])).await;
        assert_eq!(missing, Ok(false));
    }

    /// First review, must fix 3: a Sent mailbox that cannot be opened is an error. Answering
    /// "not sent" would make the outbox send the message again.
    #[tokio::test]
    async fn a_sent_mailbox_that_cannot_be_opened_is_an_error_not_a_no() {
        let (sent, _) = lookup(|_| no()).await;
        assert!(
            matches!(sent, Err(ProviderError::Permanent { .. })),
            "{sent:?}"
        );
    }

    /// #289: the Sent mailbox opens and the search is refused. That is an error, so the
    /// outbox neither submits the message again nor files a second Sent copy. Before, it
    /// read as `Ok(false)`, "not in Sent", which lets a send of unknown outcome go out twice.
    #[tokio::test]
    async fn a_refused_sent_search_is_an_error_not_a_no() {
        for refusal in REFUSALS {
            let (sent, seen) = refused("UID SEARCH", refusal, sent_mailbox(&[]), async |s| {
                check_sent_already(s, "Sent", "<m1@example.com>").await
            })
            .await;
            assert!(is_refusal(&sent), "{sent:?}");
            assert_eq!(seen.len(), 2, "{seen:?}");
            let confirmed =
                super::confirmed_in_sent(async { sent }, super::SENT_LOOKUP_TIMEOUT).await;
            assert!(!confirmed, "a refused lookup confirms nothing either");
        }
    }
}

/// Brief 3, G3: after a submission nobody confirmed, the Sent lookup runs once. A server that
/// connects and then stops answering must not hold the send (and every send behind it) for
/// ever: the lookup ends at its limit and counts as "did not confirm".
#[tokio::test(start_paused = true)]
async fn a_sent_lookup_that_never_answers_ends_as_not_confirmed() {
    let stalled = std::future::pending::<Result<bool, crate::provider::ProviderError>>();

    let found = confirmed_in_sent(stalled, SENT_LOOKUP_TIMEOUT).await;

    assert!(!found);
}

#[tokio::test]
async fn a_sent_lookup_confirms_only_a_message_it_found() {
    let limit = SENT_LOOKUP_TIMEOUT;
    assert!(confirmed_in_sent(async { Ok(true) }, limit).await);
    assert!(!confirmed_in_sent(async { Ok(false) }, limit).await);
    let failed = async { Err(crate::provider::ProviderError::transient("no")) };
    assert!(!confirmed_in_sent(failed, limit).await);
}
