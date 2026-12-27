use super::*;
use crate::config::model::TlsMode;
use crate::ops::Secret;

fn sample_provider() -> ImapSmtpProvider {
    ImapSmtpProvider::new(
        "imap.example.com".into(),
        993,
        TlsMode::Required,
        "user@example.com".into(),
        Secret::new("password123".to_string()),
        "smtp.example.com".into(),
        Some(465),
        TlsMode::Required,
        Some("user@example.com".into()),
        Some(Secret::new("password123".to_string())),
        Some("Sent Items".into()),
    )
}

#[test]
fn test_imap_smtp_provider_properties() {
    let provider = sample_provider();
    assert_eq!(provider.list_page_size(), 100);
    assert!(!provider.backfills_by_delta());
    assert!(!provider.send_consumes_draft());
    assert!(!provider.forward_carries_originals());
    assert!(provider.standing_error().is_none());
    assert!(provider.walked_everything(&SyncCursor("cursor".into())));
}

#[tokio::test]
async fn test_changes_with_invalid_cursor_returns_cursor_expired() {
    let provider = sample_provider();
    let err = provider
        .changes(&SyncCursor("invalid_cursor".into()))
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::CursorExpired));
}

#[test]
fn test_relay_accepted_tracking() {
    let provider = sample_provider();
    let msg_id = "test-msg-123@example.com";
    assert!(!provider.is_relay_accepted(msg_id));
    provider.mark_relay_accepted(msg_id);
    assert!(provider.is_relay_accepted(msg_id));
}

/// Second review, must fix 4: with no password for SMTP, a send is refused before any
/// connection, not tried with the IMAP password or with no login at all.
#[tokio::test]
async fn a_send_without_an_smtp_password_is_refused() {
    let provider = ImapSmtpProvider {
        smtp_password: None,
        ..sample_provider()
    };
    let Err(error) = provider.smtp_transport() else {
        panic!("a send with no SMTP password must be refused");
    };
    assert_eq!(error, ProviderError::permanent(NO_SMTP_PASSWORD));
    assert!(sample_provider().smtp_transport().is_ok());
}

/// A listener on this machine that counts the connections it is offered and closes each at
/// once; its port stands in for an IMAP server.
async fn counting_listener() -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(socket);
        }
    });
    (port, count)
}

fn mail(message_id: &str) -> OutgoingMail {
    OutgoingMail {
        outgoing: crate::provider::Outgoing {
            from_name: None,
            from: "me@example.com".into(),
            to: vec![crate::provider::Mailbox {
                name: None,
                address: "you@example.com".into(),
            }],
            cc: vec![],
            bcc: vec![],
            subject: "hello".into(),
            message_id: message_id.into(),
            in_reply_to: None,
            references: vec![],
            body: "hi".into(),
            attachments: vec![],
        },
        thread: None,
        remote: None,
        kind: crate::store::drafts::DraftKind::New,
        source: None,
    }
}

/// Second review, item 10: with `append_to_sent = false` the Sent copy is the server's own
/// business. Finishing a send does not even connect to IMAP. With the default it does, and a
/// copy that cannot be filed still leaves the send a success: the relay has the message.
#[tokio::test]
async fn finishing_a_send_files_a_sent_copy_only_when_asked_to() {
    use std::sync::atomic::Ordering;
    for (append_to_sent, connections) in [(false, 0), (true, 1)] {
        let (port, count) = counting_listener().await;
        let provider = ImapSmtpProvider {
            imap_host: "127.0.0.1".into(),
            imap_port: port,
            imap_tls_mode: TlsMode::Off,
            append_to_sent,
            ..sample_provider()
        };
        let message = mail("<m1@example.com>");
        provider.mark_relay_accepted(&message.outgoing.message_id);
        let receipt = SentReceipt {
            message_id: Some("<m1@example.com>".into()),
            thread_id: None,
        };

        let finished = provider.finish_send(&message, receipt.clone()).await;

        assert_eq!(finished, Ok(receipt), "append_to_sent = {append_to_sent}");
        assert_eq!(
            count.load(Ordering::SeqCst),
            connections,
            "append_to_sent = {append_to_sent}"
        );
        assert!(!provider.is_relay_accepted("<m1@example.com>"));
    }
}
