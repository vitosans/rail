use lettre::address::Address;

use super::smtp::{build_smtp_transport, collect_recipient_addresses, default_smtp_port};
use crate::config::model::TlsMode;
use crate::ops::Secret;
use crate::provider::types::{Mailbox, Outgoing, OutgoingMail};
use crate::store::drafts::DraftKind;

#[test]
fn test_default_smtp_ports() {
    assert_eq!(default_smtp_port(TlsMode::Required), 465);
    assert_eq!(default_smtp_port(TlsMode::Opportunistic), 587);
    assert_eq!(default_smtp_port(TlsMode::Off), 587);
    assert_eq!(default_smtp_port(TlsMode::Implicit), 465);
    assert_eq!(default_smtp_port(TlsMode::StartTls), 587);
}

/// Issue #288: `required` lets the port decide as before; `implicit` wraps the connection in
/// TLS on any port, `starttls` upgrades on any port (lettre's `Required` never stays in
/// clear), and only `off` goes without.
#[test]
fn the_tls_setting_follows_the_mode_and_only_required_reads_the_port() {
    use lettre::transport::smtp::client::Tls;
    let setting = |mode, port| super::smtp::build_tls_setting("smtp.example.com", port, mode);
    for (mode, port, implicit) in [
        (TlsMode::Required, 465, true),
        (TlsMode::Required, 587, false),
        (TlsMode::Required, 2465, false),
        (TlsMode::Opportunistic, 465, true),
        (TlsMode::Opportunistic, 587, false),
        (TlsMode::Implicit, 2465, true),
        (TlsMode::Implicit, 587, true),
        (TlsMode::StartTls, 465, false),
        (TlsMode::StartTls, 2587, false),
    ] {
        let tls = setting(mode, port).unwrap();
        let wrapped = matches!(tls, Tls::Wrapper(_));
        assert_eq!(wrapped, implicit, "{mode:?} on {port}");
        assert!(wrapped || matches!(tls, Tls::Required(_)), "{mode:?}");
    }
    assert!(matches!(setting(TlsMode::Off, 465).unwrap(), Tls::None));
}

/// Second review, should fix: `account.validate` takes the port from the account and a send
/// takes it from here. With different defaults the two would talk to different ports.
#[test]
fn a_send_and_a_validation_default_to_the_same_port() {
    for tls in [TlsMode::Required, TlsMode::Opportunistic, TlsMode::Off] {
        let account = crate::config::AccountConfig {
            smtp_tls: Some(tls),
            ..Default::default()
        };
        assert_eq!(default_smtp_port(tls), account.smtp_port(), "{tls:?}");
    }
}

#[tokio::test]
async fn test_build_smtp_transport_configurations() {
    let pass = Secret::new("secret123".to_string());

    // Required TLS (port 465 -> wrapper)
    let t1 = build_smtp_transport(
        "smtp.example.com",
        Some(465),
        TlsMode::Required,
        Some("user@example.com"),
        Some(&pass),
    );
    assert!(t1.is_ok());

    // Required TLS (port 587 -> STARTTLS)
    let t2 = build_smtp_transport(
        "smtp.example.com",
        Some(587),
        TlsMode::Required,
        Some("user@example.com"),
        Some(&pass),
    );
    assert!(t2.is_ok());

    // Opportunistic TLS
    let t3 = build_smtp_transport("smtp.example.com", None, TlsMode::Opportunistic, None, None);
    assert!(t3.is_ok());

    // Plain TLS off
    let t4 = build_smtp_transport("127.0.0.1", Some(2525), TlsMode::Off, None, None);
    assert!(t4.is_ok());
}

#[test]
fn test_collect_recipient_addresses() {
    let mail = OutgoingMail {
        outgoing: Outgoing {
            from_name: Some("Sender".into()),
            from: "sender@example.com".into(),
            to: vec![Mailbox {
                name: Some("To".into()),
                address: "to@example.com".into(),
            }],
            cc: vec![Mailbox {
                name: None,
                address: "cc@example.com".into(),
            }],
            bcc: vec![Mailbox {
                name: None,
                address: "bcc@example.com".into(),
            }],
            subject: "Test".into(),
            message_id: "<msg123@example.com>".into(),
            in_reply_to: None,
            references: vec![],
            body: "Hello".into(),
            attachments: vec![],
        },
        kind: DraftKind::New,
        source: None,
        remote: None,
        thread: None,
    };

    let addrs = collect_recipient_addresses(&mail).unwrap();
    assert_eq!(addrs.len(), 3);
    assert_eq!(addrs[0], "to@example.com".parse::<Address>().unwrap());
    assert_eq!(addrs[1], "cc@example.com".parse::<Address>().unwrap());
    assert_eq!(addrs[2], "bcc@example.com".parse::<Address>().unwrap());

    // Empty recipients
    let empty_mail = OutgoingMail {
        outgoing: Outgoing {
            from_name: None,
            from: "sender@example.com".into(),
            to: vec![],
            cc: vec![],
            bcc: vec![],
            subject: "".into(),
            message_id: "<id>".into(),
            in_reply_to: None,
            references: vec![],
            body: "".into(),
            attachments: vec![],
        },
        kind: DraftKind::New,
        source: None,
        remote: None,
        thread: None,
    };
    let empty_addrs = collect_recipient_addresses(&empty_mail).unwrap();
    assert!(empty_addrs.is_empty());

    // Invalid recipient
    let bad_mail = OutgoingMail {
        outgoing: Outgoing {
            from_name: None,
            from: "sender@example.com".into(),
            to: vec![Mailbox {
                name: None,
                address: "not an email".into(),
            }],
            cc: vec![],
            bcc: vec![],
            subject: "".into(),
            message_id: "<id>".into(),
            in_reply_to: None,
            references: vec![],
            body: "".into(),
            attachments: vec![],
        },
        kind: DraftKind::New,
        source: None,
        remote: None,
        thread: None,
    };
    assert!(collect_recipient_addresses(&bad_mail).is_err());
}

#[tokio::test]
async fn test_classify_smtp_connection_error() {
    use super::smtp::validate_smtp_connection;
    use crate::error::ErrorClass;

    // Connect to unroutable port on localhost to produce real SmtpError
    let transport = build_smtp_transport("127.0.0.1", Some(1), TlsMode::Off, None, None).unwrap();
    let err = validate_smtp_connection(&transport).await.unwrap_err();
    assert_eq!(err.class(), ErrorClass::Transient);
}

pub(crate) mod wire {
    //! Sends against a scripted SMTP server on a loopback port (no TLS, no network).

    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::super::smtp::{
        SMTP_NO_AUTH, SendFailure, build_smtp_transport, send_smtp, validate_smtp_connection,
    };
    use crate::config::model::TlsMode;
    use crate::provider::types::{Mailbox, Outgoing, OutgoingMail};
    use crate::provider::{ProviderError, SentReceipt};
    use crate::store::drafts::DraftKind;

    /// What the server does differently from a well-behaved one.
    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Quirk {
        None,
        /// Take the message, then close the connection without replying to it.
        DropAfterData,
        /// Answer `NOOP` with a 5xx.
        RefuseNoop,
        /// Answer `RCPT TO` with a 5xx.
        RefuseRcpt,
        /// Offer no `AUTH` in the `EHLO` reply, as a server does before STARTTLS.
        NoAuth,
    }

    /// What the server was sent: every `RCPT TO` argument, and each message's bytes.
    #[derive(Default)]
    pub(crate) struct Seen {
        pub(crate) recipients: Vec<String>,
        pub(crate) messages: Vec<String>,
    }

    async fn serve_one(socket: tokio::net::TcpStream, quirk: Quirk, seen: Arc<Mutex<Seen>>) {
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        let _ = write.write_all(b"220 test ESMTP\r\n").await;
        while let Ok(Some(line)) = lines.next_line().await {
            let upper = line.to_uppercase();
            let reply: &[u8] = if upper.starts_with("EHLO") && quirk == Quirk::NoAuth {
                b"250-test\r\n250 STARTTLS\r\n"
            } else if upper.starts_with("EHLO") {
                b"250-test\r\n250 AUTH PLAIN\r\n"
            } else if upper.starts_with("AUTH") {
                b"235 ok\r\n"
            } else if upper.starts_with("RCPT TO") {
                seen.lock().unwrap().recipients.push(line[8..].to_string());
                if quirk == Quirk::RefuseRcpt {
                    b"550 no such user\r\n"
                } else {
                    b"250 ok\r\n"
                }
            } else if upper.starts_with("DATA") {
                let _ = write.write_all(b"354 go\r\n").await;
                let mut message = String::new();
                while let Ok(Some(body)) = lines.next_line().await {
                    if body == "." {
                        break;
                    }
                    message.push_str(&body);
                    message.push('\n');
                }
                seen.lock().unwrap().messages.push(message);
                if quirk == Quirk::DropAfterData {
                    return;
                }
                b"250 queued\r\n"
            } else if upper.starts_with("NOOP") && quirk == Quirk::RefuseNoop {
                b"554 not today\r\n"
            } else if upper.starts_with("QUIT") {
                let _ = write.write_all(b"221 bye\r\n").await;
                return;
            } else {
                b"250 ok\r\n"
            };
            if write.write_all(reply).await.is_err() {
                return;
            }
        }
    }

    /// A server on a loopback port; its port and what it has seen so far.
    pub(crate) async fn server(quirk: Quirk) -> (u16, Arc<Mutex<Seen>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let shared = seen.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve_one(socket, quirk, shared.clone()));
            }
        });
        (port, seen)
    }

    fn mailbox(address: &str) -> Mailbox {
        Mailbox {
            name: None,
            address: address.into(),
        }
    }

    pub(super) fn mail(to: &[&str], bcc: &[&str]) -> OutgoingMail {
        OutgoingMail {
            outgoing: Outgoing {
                from_name: None,
                from: "me@example.com".into(),
                to: to.iter().map(|a| mailbox(a)).collect(),
                cc: vec![],
                bcc: bcc.iter().map(|a| mailbox(a)).collect(),
                subject: "hello".into(),
                message_id: "<m1@example.com>".into(),
                in_reply_to: None,
                references: vec![],
                body: "hi there".into(),
                attachments: vec![],
            },
            thread: None,
            remote: None,
            kind: DraftKind::New,
            source: None,
        }
    }

    pub(super) async fn send(port: u16, mail: &OutgoingMail) -> Result<SentReceipt, ProviderError> {
        let transport = build_smtp_transport("127.0.0.1", Some(port), TlsMode::Off, None, None)?;
        send_smtp(&transport, mail)
            .await
            .map_err(|failure| match failure {
                SendFailure::NotSubmitted(error) | SendFailure::Unconfirmed(error) => error,
            })
    }

    /// Brief 2, F1: SMTP delivers the bytes it is given to every recipient. The Bcc
    /// addresses are in the envelope and nowhere in what is transmitted.
    #[tokio::test]
    async fn a_bcc_recipient_is_in_the_envelope_and_not_in_the_message() {
        let (port, seen) = server(Quirk::None).await;
        let message = mail(&["to@example.com"], &["hidden@example.com"]);

        send(port, &message).await.unwrap();

        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.recipients,
            ["<to@example.com>", "<hidden@example.com>"]
        );
        let sent = &seen.messages[0];
        assert!(
            sent.contains("To: <to@example.com>") || sent.contains("To: to@example.com"),
            "{sent}"
        );
        assert!(!sent.to_lowercase().contains("bcc"), "{sent}");
        assert!(!sent.contains("hidden@example.com"), "{sent}");
    }

    /// The draft and the Sent copy are built from the same message and keep the header.
    #[test]
    fn the_message_built_for_drafts_and_sent_keeps_its_bcc_header() {
        let message = mail(&["to@example.com"], &["hidden@example.com"]);
        let raw = crate::provider::gmail::mime::build(&message.outgoing).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(
            text.contains("Bcc:") && text.contains("hidden@example.com"),
            "{text}"
        );
    }

    /// Brief 2, F2: lettre answers a failed `NOOP` with `Ok(false)`. That is a server that
    /// did not pass the test, not a validated one.
    #[tokio::test]
    async fn a_server_that_refuses_the_connection_test_is_not_validated() {
        let (port, _) = server(Quirk::RefuseNoop).await;
        let transport =
            build_smtp_transport("127.0.0.1", Some(port), TlsMode::Off, None, None).unwrap();
        let refused = validate_smtp_connection(&transport).await;
        assert!(refused.is_err(), "{refused:?}");

        let (port, _) = server(Quirk::None).await;
        let transport =
            build_smtp_transport("127.0.0.1", Some(port), TlsMode::Off, None, None).unwrap();
        assert_eq!(validate_smtp_connection(&transport).await, Ok(()));
    }

    /// Issue #293: with `smtp_tls = "off"` a server that offers `AUTH` only after STARTTLS
    /// can never be logged in to. That is a configuration to change, not a send to keep
    /// queued and try again: the failure is permanent and names the key.
    #[tokio::test]
    async fn a_server_that_offers_no_auth_without_tls_fails_for_good() {
        let (port, seen) = server(Quirk::NoAuth).await;
        let password = crate::ops::Secret::new("s3cr3t".to_string());
        let transport = build_smtp_transport(
            "127.0.0.1",
            Some(port),
            TlsMode::Off,
            Some("me@example.com"),
            Some(&password),
        )
        .unwrap();

        let validated = validate_smtp_connection(&transport).await;
        let sent = send_smtp(&transport, &mail(&["to@example.com"], &[])).await;

        let expected = ProviderError::permanent(SMTP_NO_AUTH);
        assert!(SMTP_NO_AUTH.contains("smtp_tls"));
        assert_eq!(validated, Err(expected.clone()));
        assert_eq!(sent, Err(SendFailure::NotSubmitted(expected)));
        assert!(seen.lock().unwrap().messages.is_empty());
    }

    async fn failure(quirk: Quirk, port: Option<u16>) -> (SendFailure, usize) {
        let (served, seen) = server(quirk).await;
        let port = port.unwrap_or(served);
        let transport =
            build_smtp_transport("127.0.0.1", Some(port), TlsMode::Off, None, None).unwrap();
        let message = mail(&["to@example.com"], &[]);
        let failed = send_smtp(&transport, &message).await.unwrap_err();
        let submitted = seen.lock().unwrap().messages.len();
        (failed, submitted)
    }

    /// Brief 2, F5: a refusal and a server that cannot be reached submitted nothing; a
    /// connection that breaks once the message is on its way leaves the outcome unknown.
    #[tokio::test]
    async fn a_send_failure_says_whether_the_message_may_have_gone_out() {
        let (refused, submitted) = failure(Quirk::RefuseRcpt, None).await;
        assert!(
            matches!(refused, SendFailure::NotSubmitted(_)),
            "{refused:?}"
        );
        assert_eq!(submitted, 0);

        let (unreachable, _) = failure(Quirk::None, Some(1)).await;
        assert!(
            matches!(unreachable, SendFailure::NotSubmitted(_)),
            "{unreachable:?}"
        );

        let (dropped, submitted) = failure(Quirk::DropAfterData, None).await;
        assert!(
            matches!(dropped, SendFailure::Unconfirmed(_)),
            "{dropped:?}"
        );
        assert_eq!(submitted, 1);
    }
}

/// Issue #288: what the connection test says when the TLS setting and the port disagree.
mod tls_hints {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::super::smtp::{SMTP_TRY_STARTTLS, build_smtp_transport, validate_within};
    use crate::config::model::TlsMode;
    use crate::provider::ProviderError;

    /// A server that says `first` at once, if anything, and returns Rail's first bytes. It
    /// answers nothing after that and keeps the connection open until Rail gives up.
    async fn server(first: &'static [u8]) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.write_all(first).await.unwrap();
            let mut buf = vec![0u8; 1024];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            buf.truncate(n);
            let mut rest = Vec::new();
            let _ = socket.read_to_end(&mut rest).await;
            buf
        });
        (port, task)
    }

    async fn test(port: u16, mode: TlsMode, limit: Duration) -> ProviderError {
        let transport = build_smtp_transport("127.0.0.1", Some(port), mode, None, None).unwrap();
        validate_within(&transport, limit).await.unwrap_err()
    }

    #[tokio::test]
    async fn implicit_starts_tls_at_once_and_a_clear_text_server_hints_at_starttls() {
        let (port, task) = server(b"220 mail.example.com ESMTP\r\n").await;
        let error = test(port, TlsMode::Implicit, Duration::from_secs(5)).await;
        assert_eq!(
            task.await.unwrap().first(),
            Some(&0x16),
            "a TLS handshake record"
        );
        assert_eq!(error.hint(), Some(SMTP_TRY_STARTTLS), "{error:?}");
        assert!(SMTP_TRY_STARTTLS.contains("smtp_tls = \"starttls\""));
    }

    /// A refused connection, and a wait that ends with no answer to the handshake, say
    /// nothing about the mode.
    #[tokio::test]
    async fn an_implicit_connection_that_fails_for_another_reason_has_no_hint() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed = listener.local_addr().unwrap().port();
        drop(listener);
        let refused = test(closed, TlsMode::Implicit, Duration::from_secs(5)).await;
        assert_eq!(refused.hint(), None, "{refused:?}");

        let (port, _task) = server(b"").await;
        let silent = test(port, TlsMode::Implicit, Duration::from_millis(200)).await;
        assert_eq!(silent.to_string(), "SMTP connection test timed out");
        assert_eq!(silent.hint(), None, "{silent:?}");
    }

    /// Review round 1, F1: lettre does not say how far a clear connection got, so a failure
    /// on one has no hint. A server that greets and then stalls (the password of an `off`
    /// account may already be out) looks to Rail like one that never greets.
    #[tokio::test]
    async fn a_clear_connection_that_fails_has_no_hint_whatever_the_stage() {
        for mode in [TlsMode::Required, TlsMode::StartTls, TlsMode::Off] {
            let (port, task) = server(b"").await;
            let never_greeted = test(port, mode, Duration::from_millis(200)).await;
            assert_eq!(never_greeted.hint(), None, "{mode:?} {never_greeted:?}");
            assert_eq!(
                task.await.unwrap(),
                b"",
                "nothing is sent before the greeting"
            );

            let (port, task) = server(b"220 mail.example.com ESMTP\r\n").await;
            let stalled = test(port, mode, Duration::from_millis(200)).await;
            assert_eq!(stalled.hint(), None, "{mode:?} {stalled:?}");
            assert!(task.await.unwrap().starts_with(b"EHLO "), "{mode:?}");
        }
        let (port, _task) = server(b"\x15\x03\x03\x00\x02\x02\x46\r\n").await;
        let not_smtp = test(port, TlsMode::StartTls, Duration::from_secs(5)).await;
        assert_eq!(not_smtp.hint(), None, "{not_smtp:?}");
    }
}
