use std::io::{Error as IoError, ErrorKind};

use async_imap::error::Error as ImapError;

use super::client::{
    ImapCapabilities, ImapStream, LOGIN_DISABLED, NO_CAPABILITIES, classify_imap_error, login_imap,
    open_plain, parse_server_name,
};
use super::test_server::{no, ok, serve, within};
use crate::config::model::TlsMode;
use crate::error::ErrorClass;
use crate::ops::Secret;
use crate::provider::ProviderError;

#[test]
fn test_imap_capabilities_detection() {
    let detected = ImapCapabilities::from_strs(["MOVE", "UIDPLUS", "IDLE", "STARTTLS"]);
    assert!(detected.move_support);
    assert!(detected.uidplus_support);
    assert!(detected.idle_support);
    assert!(detected.starttls_support);

    let empty = ImapCapabilities::from_strs(Vec::<&str>::new());
    assert!(!empty.move_support);
    assert!(!empty.uidplus_support);
    assert!(!empty.idle_support);
    assert!(!empty.starttls_support);
}

#[test]
fn test_classify_imap_io_error() {
    let err = ImapError::Io(IoError::new(ErrorKind::ConnectionReset, "connection reset"));
    let classified = classify_imap_error(&err);
    assert_eq!(classified.class(), ErrorClass::Transient);
    assert_eq!(classified.code(), "transient");

    let lost = ImapError::ConnectionLost;
    let classified_lost = classify_imap_error(&lost);
    assert_eq!(classified_lost.class(), ErrorClass::Transient);
}

#[test]
fn test_classify_imap_auth_failure() {
    let err = ImapError::No("[AUTHENTICATIONFAILED] Invalid credentials".to_string());
    let classified = classify_imap_error(&err);
    assert_eq!(classified.class(), ErrorClass::Permanent);
    assert_eq!(classified.code(), "needs_auth");
    assert!(matches!(classified, ProviderError::NeedsAuth { .. }));

    let err2 = ImapError::Bad("Login failed: bad username or password".to_string());
    let classified2 = classify_imap_error(&err2);
    assert_eq!(classified2.class(), ErrorClass::Permanent);
    assert_eq!(classified2.code(), "needs_auth");
}

#[test]
fn test_classify_imap_general_error() {
    let err = ImapError::No("Mailbox does not exist".to_string());
    let classified = classify_imap_error(&err);
    assert_eq!(classified.class(), ErrorClass::Permanent);
    assert_eq!(classified.code(), "permanent");

    let err_append = ImapError::Append;
    let classified_append = classify_imap_error(&err_append);
    assert_eq!(classified_append.class(), ErrorClass::Transient);
}

#[test]
fn test_parse_server_name() {
    assert!(parse_server_name("imap.example.com").is_ok());
    assert!(parse_server_name("127.0.0.1").is_ok());
    assert!(parse_server_name("").is_err());
}

#[tokio::test]
async fn test_mock_stream_greeting_and_login() {
    let (client_io, mut server_io) = tokio::io::duplex(4096);
    let mut client = async_imap::Client::new(ImapStream::Mock(client_io));

    // Spawn mock server interaction
    let server_handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Send server greeting
        server_io
            .write_all(b"* OK [CAPABILITY IMAP4rev1 IDLE MOVE UIDPLUS] IMAP4rev1 Service Ready\r\n")
            .await
            .unwrap();

        // Read login command
        let mut buf = vec![0u8; 1024];
        let n = server_io.read(&mut buf).await.unwrap();
        let cmd = String::from_utf8_lossy(&buf[..n]);
        // Extract tag from cmd: e.g. "a0000 LOGIN ..."
        let tag = cmd.split_whitespace().next().unwrap_or("a0000");

        // Respond with login OK with matching tag
        let resp = format!("{tag} OK [CAPABILITY IMAP4rev1 IDLE MOVE UIDPLUS] LOGIN completed\r\n");
        server_io.write_all(resp.as_bytes()).await.unwrap();
    });

    // Client reads greeting
    let greeting = client.read_response().await.unwrap();
    assert!(greeting.is_some());

    // Client logs in
    let password = Secret::new("s3cr3t_p@ss".to_string());
    let (session, caps) = client
        .login_with_capabilities("user@example.com", password.expose())
        .await
        .map_err(|(e, _)| classify_imap_error(&e))
        .unwrap();

    let resolved_caps = match caps {
        Some(c) => ImapCapabilities::from_capabilities(&c),
        None => ImapCapabilities::default(),
    };
    assert!(resolved_caps.move_support);
    assert!(resolved_caps.uidplus_support);
    assert!(resolved_caps.idle_support);

    server_handle.await.unwrap();
    let _ = session;
}

#[test]
fn a_mailbox_name_is_quoted_with_its_backslashes_and_quotes_escaped() {
    use super::client::quoted;
    assert_eq!(quoted("INBOX").unwrap(), "\"INBOX\"");
    assert_eq!(quoted("Sent Items").unwrap(), "\"Sent Items\"");
    assert_eq!(quoted("a\\b \"c\"").unwrap(), "\"a\\\\b \\\"c\\\"\"");
}

/// A name with a line break would end the command and start one of the server's choosing.
#[test]
fn a_mailbox_name_that_would_break_out_of_the_command_is_refused() {
    use super::client::quoted;
    for name in ["Trash\r\nA1 DELETE INBOX", "a\nb", "a\0b"] {
        assert!(quoted(name).is_err(), "{name:?}");
    }
}

/// Open a connection in `mode` to a scripted server that greets with `greeting` and answers
/// with `answer`, try to log in, hang up, and return what happened and what the server saw.
async fn open_and_login(
    greeting: &str,
    mode: TlsMode,
    answer: impl FnMut(&str) -> String + Send + 'static,
) -> (Result<(), ProviderError>, Vec<String>) {
    use tokio::io::AsyncWriteExt;
    let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
    server_io.write_all(greeting.as_bytes()).await.unwrap();
    let server = tokio::spawn(serve(server_io, answer));
    let outcome = within(async {
        let client = open_plain(ImapStream::Mock(client_io), "imap.example.com", mode).await?;
        let password = Secret::new("s3cr3t".to_string());
        login_imap(client, "user", &password).await.map(|_| ())
    })
    .await;
    (outcome, within(server).await.unwrap())
}

/// Issue #293: RFC 3501 6.2.3 forbids `LOGIN` once the server says `LOGINDISABLED`. With TLS
/// off the password would cross the wire in clear only to be refused, so Rail stops first.
#[tokio::test]
async fn tls_off_never_sends_login_when_the_greeting_says_logindisabled() {
    let (outcome, seen) = open_and_login(
        "* OK [CAPABILITY IMAP4rev1 STARTTLS LOGINDISABLED] ready\r\n",
        TlsMode::Off,
        |_| ok(),
    )
    .await;

    assert_eq!(outcome, Err(ProviderError::permanent(LOGIN_DISABLED)));
    assert_eq!(seen, Vec::<String>::new());
}

/// A greeting may carry no capabilities; then Rail asks before it logs in. The answer may be
/// an untagged `CAPABILITY`, or a `CAPABILITY` code on an untagged `OK` or on the completion.
#[tokio::test]
async fn tls_off_asks_for_capabilities_when_the_greeting_has_none() {
    for answer in [
        "* CAPABILITY IMAP4rev1 STARTTLS logindisabled\r\n{tag} OK done\r\n",
        "* OK [CAPABILITY IMAP4rev1 LOGINDISABLED] listed\r\n{tag} OK done\r\n",
        "{tag} OK [CAPABILITY IMAP4rev1 LOGINDISABLED] done\r\n",
        "* CAPABILITY IMAP4rev1\r\n{tag} OK [CAPABILITY IMAP4rev1 LOGINDISABLED] done\r\n",
    ] {
        let (outcome, seen) =
            open_and_login(
                "* OK ready\r\n",
                TlsMode::Off,
                move |command| match command {
                    "CAPABILITY" => answer.to_string(),
                    _ => ok(),
                },
            )
            .await;

        assert_eq!(
            outcome,
            Err(ProviderError::permanent(LOGIN_DISABLED)),
            "{answer}"
        );
        assert_eq!(seen, ["CAPABILITY"], "{answer}");
    }
}

/// A completed `CAPABILITY` that listed nothing has not said that passwords are welcome in
/// clear: with TLS off Rail does not log in on silence.
#[tokio::test]
async fn tls_off_does_not_log_in_when_no_capability_list_arrives() {
    let (outcome, seen) = open_and_login("* OK ready\r\n", TlsMode::Off, |_| ok()).await;

    assert_eq!(outcome, Err(ProviderError::permanent(NO_CAPABILITIES)));
    assert_eq!(seen, ["CAPABILITY"]);
}

/// A server that takes passwords in clear still gets one when the user chose `off`.
#[tokio::test]
async fn tls_off_logs_in_when_the_server_allows_it() {
    for greeting in [
        "* OK ready\r\n",
        "* OK [CAPABILITY IMAP4rev1 IDLE] ready\r\n",
    ] {
        let (outcome, seen) = open_and_login(greeting, TlsMode::Off, |command| match command {
            "CAPABILITY" => "* CAPABILITY IMAP4rev1 IDLE\r\n{tag} OK done\r\n".to_string(),
            _ => ok(),
        })
        .await;

        assert_eq!(outcome, Ok(()), "{greeting}");
        assert!(seen.iter().any(|c| c.starts_with("LOGIN ")), "{seen:?}");
    }
}

/// A server that will not answer `CAPABILITY` has not said that it takes passwords in clear.
#[tokio::test]
async fn tls_off_does_not_log_in_when_capabilities_are_refused() {
    let (outcome, seen) = open_and_login("* OK ready\r\n", TlsMode::Off, |_| no()).await;

    let error = outcome.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Permanent);
    assert_eq!(seen, ["CAPABILITY"]);
}

/// `LOGINDISABLED` before STARTTLS is what every such server says: the modes that upgrade go
/// on to STARTTLS and are not refused for it.
#[tokio::test]
async fn logindisabled_before_starttls_does_not_refuse_the_modes_that_upgrade() {
    for mode in [TlsMode::Required, TlsMode::Opportunistic] {
        let (outcome, seen) = open_and_login(
            "* OK [CAPABILITY IMAP4rev1 STARTTLS LOGINDISABLED] ready\r\n",
            mode,
            |_| no(),
        )
        .await;

        assert_eq!(seen, ["STARTTLS"], "{mode:?}");
        assert_ne!(outcome, Err(ProviderError::permanent(LOGIN_DISABLED)));
    }
}
