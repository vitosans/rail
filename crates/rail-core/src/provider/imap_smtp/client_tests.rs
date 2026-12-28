use std::io::{Error as IoError, ErrorKind};

use async_imap::error::Error as ImapError;

use std::sync::atomic::AtomicBool;

use super::client::{
    IMAP_TRY_IMPLICIT, IMAP_TRY_STARTTLS, ImapCapabilities, ImapStream, LOGIN_DISABLED,
    LOGIN_DISABLED_HINT, LOGIN_DISABLED_OVER_TLS, NO_CAPABILITIES, PREAUTH_HINT, PREAUTH_REFUSED,
    classify_imap_error, connect_imap, login_allowed_over_tls, login_imap, open_plain, open_tls,
    parse_server_name, timed,
};
use super::test_server::{no, ok, serve, within};
use crate::config::model::{TlsMode, TlsStart};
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
    start: TlsStart,
    answer: impl FnMut(&str) -> String + Send + 'static,
) -> (Result<(), ProviderError>, Vec<String>) {
    use tokio::io::AsyncWriteExt;
    let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
    server_io.write_all(greeting.as_bytes()).await.unwrap();
    let server = tokio::spawn(serve(server_io, answer));
    let outcome = within(async {
        let stream = ImapStream::Mock(client_io);
        let client = open_plain(stream, "imap.example.com", start, &AtomicBool::new(false)).await?;
        let password = Secret::new("s3cr3t".to_string());
        login_imap(client, "user", &password).await.map(|_| ())
    })
    .await;
    (outcome, within(server).await.unwrap())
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
                TlsStart::Clear,
                move |command| match command {
                    "CAPABILITY" => answer.to_string(),
                    _ => ok(),
                },
            )
            .await;

        assert_eq!(
            outcome,
            Err(ProviderError::needs_config(LOGIN_DISABLED)),
            "{answer}"
        );
        assert_eq!(seen, ["CAPABILITY"], "{answer}");
    }
}

/// A completed `CAPABILITY` that listed nothing has not said that passwords are welcome in
/// clear: with TLS off Rail does not log in on silence.
#[tokio::test]
async fn tls_off_does_not_log_in_when_no_capability_list_arrives() {
    let (outcome, seen) = open_and_login("* OK ready\r\n", TlsStart::Clear, |_| ok()).await;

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
        let (outcome, seen) = open_and_login(greeting, TlsStart::Clear, |command| match command {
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
    let (outcome, seen) = open_and_login("* OK ready\r\n", TlsStart::Clear, |_| no()).await;

    let error = outcome.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Permanent);
    assert_eq!(seen, ["CAPABILITY"]);
}

/// `LOGINDISABLED` before STARTTLS is what every such server says: the modes that upgrade go
/// on to STARTTLS and are not refused for it. Issue #288: `starttls` upgrades on 993 too, and
/// `required` still does on every port but 993. No password is sent before TLS is up.
#[tokio::test]
async fn logindisabled_before_starttls_does_not_refuse_the_modes_that_upgrade() {
    for (mode, port) in [
        (TlsMode::Required, 143),
        (TlsMode::Required, 1993),
        (TlsMode::Opportunistic, 143),
        (TlsMode::StartTls, 993),
        (TlsMode::StartTls, 143),
    ] {
        let (outcome, seen) = open_and_login(
            "* OK [CAPABILITY IMAP4rev1 STARTTLS LOGINDISABLED] ready\r\n",
            mode.start(port, 993),
            |_| no(),
        )
        .await;

        assert_eq!(seen, ["STARTTLS"], "{mode:?}");
        assert_ne!(outcome, Err(ProviderError::needs_config(LOGIN_DISABLED)));
    }
}

/// A server on a loopback port that says `greeting` at once, if any, and returns the first
/// bytes Rail sent it.
async fn clear_text_server(greeting: &'static [u8]) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(greeting).await.unwrap();
        // A command can arrive in several writes: read to the end of its line. A TLS
        // handshake record (0x16) is not a line, so its first bytes are enough.
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = socket.read(&mut buf).await.unwrap_or(0);
            got.extend_from_slice(&buf[..n]);
            if n == 0 || got.first() == Some(&0x16) || got.ends_with(b"\r\n") {
                return got;
            }
        }
    });
    (port, server)
}

/// Issue #288: `implicit` starts TLS with the first byte on any port, and a server that
/// answers the handshake with a clear-text greeting gets the advice to use `starttls`.
/// `required` on the same port waits for the greeting and upgrades, as before.
#[tokio::test]
async fn implicit_starts_tls_at_once_on_any_port_and_required_upgrades_there() {
    let (port, server) = clear_text_server(b"* OK ready\r\n").await;
    let error = within(connect_imap("127.0.0.1", port, TlsMode::Implicit))
        .await
        .unwrap_err();
    let hello = within(server).await.unwrap();
    assert_eq!(hello.first(), Some(&0x16), "a TLS handshake record");
    assert_eq!(error.to_string(), "the IMAP TLS handshake failed");
    assert_eq!(error.hint(), Some(IMAP_TRY_STARTTLS));
    assert!(IMAP_TRY_STARTTLS.contains("imap_tls = \"starttls\""));

    let (port, server) = clear_text_server(b"* OK ready\r\n").await;
    let _ = within(connect_imap("127.0.0.1", port, TlsMode::Required)).await;
    let command = String::from_utf8(within(server).await.unwrap()).unwrap();
    assert!(command.ends_with(" STARTTLS\r\n"), "{command}");
}

/// A loopback port nothing listens on.
async fn closed_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

/// The advice to use `starttls` is only for an answer that is not TLS. A refused connection
/// and a handshake the server ends without a word say nothing about the mode.
#[tokio::test]
async fn an_implicit_connection_that_fails_for_another_reason_has_no_hint() {
    let port = closed_port().await;
    let refused = within(connect_imap("127.0.0.1", port, TlsMode::Implicit))
        .await
        .unwrap_err();
    assert_eq!(refused.to_string(), "failed to connect to the IMAP server");
    assert_eq!(refused.hint(), None, "{refused:?}");

    let (port, _server) = clear_text_server(b"").await;
    let hung_up = within(connect_imap("127.0.0.1", port, TlsMode::Implicit))
        .await
        .unwrap_err();
    assert_eq!(hung_up.to_string(), "the IMAP TLS handshake failed");
    assert_eq!(hung_up.hint(), None, "{hung_up:?}");
}

/// The advice to use `implicit` is only for a wait for the greeting: a clear connection that
/// never opened has no hint.
#[tokio::test]
async fn a_clear_connection_that_is_refused_has_no_hint() {
    let port = closed_port().await;
    for mode in [TlsMode::Required, TlsMode::StartTls, TlsMode::Off] {
        let refused = within(connect_imap("127.0.0.1", port, mode))
            .await
            .unwrap_err();
        assert_eq!(refused.hint(), None, "{mode:?} {refused:?}");
    }
}

/// Issue #288: a server with implicit TLS never greets a connection made in clear. The wait
/// ends with the advice to say `implicit`, in the modes that upgrade and in `off`.
#[tokio::test(start_paused = true)]
async fn a_clear_connection_that_is_never_greeted_hints_at_implicit_tls() {
    for start in [TlsStart::StartTls, TlsStart::Clear] {
        let (client_io, _server_io) = tokio::io::duplex(4096);
        let waiting = AtomicBool::new(false);
        let opening = open_plain(
            ImapStream::Mock(client_io),
            "imap.example.com",
            start,
            &waiting,
        );
        let error = timed(&waiting, opening).await.unwrap_err();

        assert_eq!(error.to_string(), "IMAP connection timed out");
        assert_eq!(error.hint(), Some(IMAP_TRY_IMPLICIT), "{start:?}");
    }
    assert!(IMAP_TRY_IMPLICIT.contains("imap_tls = \"implicit\""));
    // A wait that was not for a clear greeting says nothing about TLS.
    let unrelated = timed::<()>(&AtomicBool::new(false), std::future::pending()).await;
    assert_eq!(unrelated.unwrap_err().hint(), None);
}

/// The same advice when what arrives first is not an IMAP greeting, or nothing at all.
#[tokio::test]
async fn a_clear_connection_that_gets_no_imap_greeting_hints_at_implicit_tls() {
    use tokio::io::AsyncWriteExt;
    for first_bytes in [&b""[..], &b"\x15\x03\x03\x00\x02\x02\x46\r\n"[..]] {
        let (client_io, mut server_io) = tokio::io::duplex(4096);
        server_io.write_all(first_bytes).await.unwrap();
        drop(server_io);
        let waiting = AtomicBool::new(false);
        let stream = ImapStream::Mock(client_io);
        let opened = open_plain(stream, "imap.example.com", TlsStart::StartTls, &waiting).await;
        assert_eq!(opened.unwrap_err().hint(), Some(IMAP_TRY_IMPLICIT));
    }
}

/// Issue #294: a `PREAUTH` greeting means the connection is logged in already, as someone Rail
/// did not choose. Rail refuses it in its own words and sends nothing, `LOGIN` least of all.
#[tokio::test]
async fn a_preauth_greeting_is_refused_and_nothing_is_sent() {
    for start in [TlsStart::Clear, TlsStart::StartTls] {
        let greeting = "* PREAUTH [CAPABILITY IMAP4rev1] logged in as someone\r\n";
        let (outcome, seen) = open_and_login(greeting, start, |_| ok()).await;

        let refused = ProviderError::permanent(PREAUTH_REFUSED).with_hint(PREAUTH_HINT);
        assert_eq!(outcome, Err(refused), "{start:?}");
        assert_eq!(seen, Vec::<String>::new(), "{start:?}");
    }
}

/// Issue #294: what a server listed before STARTTLS is discarded (RFC 3501 6.2.1). Once TLS is
/// up Rail asks again, and a server that still says `LOGINDISABLED` is not sent `LOGIN`. One
/// that lists nothing, or refuses to list, is logged in to as before: TLS covers the password.
#[tokio::test]
async fn after_starttls_the_capabilities_are_read_again_before_login() {
    for (answer, allowed) in [
        (
            "* CAPABILITY IMAP4rev1 LOGINDISABLED\r\n{tag} OK done\r\n",
            false,
        ),
        (
            "* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n{tag} OK done\r\n",
            true,
        ),
        ("{tag} OK done\r\n", true),
        ("{tag} NO refused\r\n", true),
    ] {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(serve(server_io, move |_| answer.to_string()));
        let outcome = within(async {
            let mut client = async_imap::Client::new(ImapStream::Mock(client_io));
            login_allowed_over_tls(&mut client).await?;
            let password = Secret::new("s3cr3t".to_string());
            login_imap(client, "user", &password).await.map(|_| ())
        })
        .await;
        let seen = within(server).await.unwrap();

        assert_eq!(seen[0], "CAPABILITY", "{answer}");
        assert_eq!(seen.len() > 1, allowed, "{answer}: {seen:?}");
        if !allowed {
            let refused = ProviderError::permanent(LOGIN_DISABLED_OVER_TLS);
            assert_eq!(outcome, Err(refused.with_hint(LOGIN_DISABLED_HINT)));
        }
    }
}

/// Issue #294: `LOGINDISABLED` is not one of the words that mean "needs a login". Rail sends
/// no `LOGIN` to a server that says it, a `NO` to `LOGIN` needs a login whatever its words,
/// and a later command refused with that word has not asked for a new password.
#[tokio::test]
async fn logindisabled_in_a_refusal_is_not_what_asks_for_a_login() {
    let later = classify_imap_error(&ImapError::No("LOGINDISABLED".to_string()));
    assert_eq!(later.code(), "permanent");

    let greeting = "* OK [CAPABILITY IMAP4rev1] ready\r\n";
    let (outcome, seen) = open_and_login(greeting, TlsStart::Clear, |_| no()).await;
    assert!(matches!(outcome, Err(ProviderError::NeedsAuth { .. })));
    assert_eq!(seen.len(), 1, "one LOGIN and nothing else");
}

/// Issue #294: implicit TLS follows the rule STARTTLS does. A greeting that says
/// `LOGINDISABLED` is refused with nothing sent; one without a list makes Rail ask first; one
/// that lists other capabilities is logged in to without asking.
#[tokio::test]
async fn implicit_tls_sends_no_login_to_a_server_that_says_logindisabled() {
    use tokio::io::AsyncWriteExt;
    let disabled = "* CAPABILITY IMAP4rev1 LOGINDISABLED\r\n{tag} OK done\r\n";
    let refused = ProviderError::permanent(LOGIN_DISABLED_OVER_TLS).with_hint(LOGIN_DISABLED_HINT);
    for (greeting, answer, expected) in [
        (
            "* OK [CAPABILITY IMAP4rev1 LOGINDISABLED] ready\r\n",
            "{tag} OK done\r\n",
            vec![],
        ),
        ("* OK ready\r\n", disabled, vec!["CAPABILITY"]),
        (
            "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\r\n",
            "{tag} OK done\r\n",
            vec!["LOGIN"],
        ),
        (
            "* OK ready\r\n",
            "{tag} OK done\r\n",
            vec!["CAPABILITY", "LOGIN"],
        ),
    ] {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        server_io.write_all(greeting.as_bytes()).await.unwrap();
        let server = tokio::spawn(serve(server_io, move |_| answer.to_string()));
        let outcome = within(async {
            let client = open_tls(ImapStream::Mock(client_io)).await?;
            let password = Secret::new("s3cr3t".to_string());
            login_imap(client, "user", &password).await.map(|_| ())
        })
        .await;
        let seen = within(server).await.unwrap();

        let verbs: Vec<&str> = (seen.iter())
            .map(|command| command.split(' ').next().unwrap_or(""))
            .collect();
        if expected.contains(&"LOGIN") {
            assert_eq!(verbs[..expected.len()], expected[..], "{greeting}");
        } else {
            assert_eq!(verbs, expected, "{greeting}");
            assert_eq!(outcome, Err(refused.clone()), "{greeting}");
        }
    }
}

/// Issue #291: async-imap hands a refusal over as `code: None, info: Some("...")`. The detail
/// is the server's own words, and the classification still reads the same answer.
#[test]
fn a_refusal_keeps_the_servers_words_without_the_debug_rendering() {
    let said = |text: &str| ImapError::No(format!("code: None, info: {:?}", Some(text)));

    let refused = classify_imap_error(&said(r#"[AUTHENTICATIONFAILED] Bad "user" or password"#));
    assert!(matches!(refused, ProviderError::NeedsAuth { .. }));
    assert_eq!(
        refused.detail(),
        Some(r#"[AUTHENTICATIONFAILED] Bad "user" or password"#)
    );

    let busy = classify_imap_error(&said("[UNAVAILABLE] Temporary failure"));
    assert_eq!(busy.class(), ErrorClass::Transient);
    assert_eq!(busy.detail(), Some("[UNAVAILABLE] Temporary failure"));

    let coded = ImapError::No(r#"code: Some(TryCreate), info: Some("No such mailbox")"#.into());
    assert_eq!(
        classify_imap_error(&coded).detail(),
        Some("[TryCreate] No such mailbox")
    );

    // Another shape is shown as it came.
    let other = classify_imap_error(&ImapError::Bad("Mailbox does not exist".into()));
    assert_eq!(other.detail(), Some("Mailbox does not exist"));
}
