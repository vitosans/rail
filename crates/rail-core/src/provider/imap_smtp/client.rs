//! IMAP connection lifecycle, TLS/STARTTLS, capabilities, and error mapping.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use async_imap::error::Error as ImapError;
use async_imap::imap_proto::{Capability, Outcome, Response, ResponseCode, Status};
use async_imap::types::Capabilities;
use async_imap::{Client, Session};
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use super::tls_errors::answered_in_clear;
use crate::config::model::{TlsMode, TlsStart};
use crate::ops::Secret;
use crate::provider::ProviderError;

/// Default timeout for IMAP connect and handshakes.
pub const IMAP_TIMEOUT: Duration = Duration::from_secs(30);

/// How long one command with a small answer (a search, a flag, envelope or size fetch, the
/// mailbox list) may take from its first byte written to its tagged reply. async-imap has no
/// timeout of its own, so without a limit a server that stops answering, or stops reading,
/// holds the sync or outbox call for ever.
pub const IMAP_COMMAND_BUDGET: Duration = Duration::from_secs(300);

/// The slowest link a whole-message fetch allows for: on top of `IMAP_COMMAND_BUDGET` the
/// fetch gets the time the message's size takes at this rate (8 KiB a second).
pub const IMAP_MIN_BYTES_PER_SECOND: u64 = 8 * 1024;

/// What Rail says instead of logging in when TLS is off and the server says `LOGINDISABLED`.
pub const LOGIN_DISABLED: &str = "the IMAP server refuses passwords on an unencrypted connection; set imap_tls = \"required\" for this account";

/// What Rail says when the server still says `LOGINDISABLED` once TLS is up.
pub const LOGIN_DISABLED_OVER_TLS: &str =
    "the IMAP server takes no password login, even over TLS (LOGINDISABLED)";

/// The advice that goes with `LOGIN_DISABLED_OVER_TLS`.
pub const LOGIN_DISABLED_HINT: &str = "Rail logs in with a user name and password only; the server's administrator can allow the LOGIN command";

/// What Rail says to a `PREAUTH` greeting: the connection is logged in already, as someone
/// the server chose, so Rail neither uses it nor sends `LOGIN` on it.
pub const PREAUTH_REFUSED: &str =
    "the IMAP server opened the connection already logged in (PREAUTH); Rail does not use it";

/// The advice that goes with `PREAUTH_REFUSED`.
pub const PREAUTH_HINT: &str = "Rail logs in with the account's own user name and password; check imap_host and imap_port, or turn pre-authentication off on the server";

/// What Rail says when TLS is off and the server would not say what it supports.
pub const NO_CAPABILITIES: &str = "the IMAP server did not list its capabilities";

/// Rail's advice when a connection made in clear waits for a greeting and gets none, or gets
/// something that is no IMAP greeting. Rail has sent nothing on the connection by then.
pub const IMAP_TRY_IMPLICIT: &str = "the server may use implicit TLS on this port; if it does, set imap_tls = \"implicit\" for this account";

/// Rail's advice when TLS from the first byte is answered with bytes that are not TLS.
pub const IMAP_TRY_STARTTLS: &str = "the server may speak clear text first on this port; if it does, set imap_tls = \"starttls\" for this account";

/// Stream abstraction supporting plain TCP, TLS, and mock streams for testing.
pub enum ImapStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
    #[cfg(test)]
    Mock(tokio::io::DuplexStream),
}

impl fmt::Debug for ImapStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain(_) => write!(f, "ImapStream::Plain"),
            Self::Tls(_) => write!(f, "ImapStream::Tls"),
            #[cfg(test)]
            Self::Mock(_) => write!(f, "ImapStream::Mock"),
        }
    }
}

impl AsyncRead for ImapStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            #[cfg(test)]
            Self::Mock(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ImapStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
            #[cfg(test)]
            Self::Mock(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
            #[cfg(test)]
            Self::Mock(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            #[cfg(test)]
            Self::Mock(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// IMAP capabilities detected during connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImapCapabilities {
    pub move_support: bool,
    pub uidplus_support: bool,
    pub idle_support: bool,
    pub starttls_support: bool,
}

impl ImapCapabilities {
    pub fn from_capabilities(caps: &Capabilities) -> Self {
        Self {
            move_support: caps.has_str("MOVE"),
            uidplus_support: caps.has_str("UIDPLUS"),
            idle_support: caps.has_str("IDLE"),
            starttls_support: caps.has_str("STARTTLS"),
        }
    }

    pub fn from_strs<'a>(iter: impl IntoIterator<Item = &'a str>) -> Self {
        let mut caps = Self::default();
        for s in iter {
            if s.eq_ignore_ascii_case("MOVE") {
                caps.move_support = true;
            } else if s.eq_ignore_ascii_case("UIDPLUS") {
                caps.uidplus_support = true;
            } else if s.eq_ignore_ascii_case("IDLE") {
                caps.idle_support = true;
            } else if s.eq_ignore_ascii_case("STARTTLS") {
                caps.starttls_support = true;
            }
        }
        caps
    }
}

/// Builds a TLS connector trust-anchored by `webpki-roots`, reusing a shared `ClientConfig`
/// so connecting does not clone the root store on every IMAP session.
pub fn build_tls_connector() -> Result<TlsConnector, ProviderError> {
    static CONFIG: std::sync::LazyLock<Arc<ClientConfig>> = std::sync::LazyLock::new(|| {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(root_store)
                .with_no_client_auth(),
        )
    });
    Ok(TlsConnector::from(Arc::clone(&CONFIG)))
}

/// Parse server name for TLS handshake.
pub fn parse_server_name(host: &str) -> Result<ServerName<'static>, ProviderError> {
    ServerName::try_from(host.to_string()).map_err(|e| {
        ProviderError::permanent("the IMAP server hostname is not valid for TLS")
            .with_detail(e.to_string())
    })
}

/// Connect to IMAP host and negotiate TLS/STARTTLS per configured mode.
pub async fn connect_imap(
    host: &str,
    port: u16,
    tls_mode: TlsMode,
) -> Result<Client<ImapStream>, ProviderError> {
    let awaits_clear_greeting = AtomicBool::new(false);
    let connecting = async {
        match tls_mode.start(port, 993) {
            TlsStart::Implicit => connect_direct_tls(host, port).await,
            start => connect_plain_and_upgrade(host, port, start, &awaits_clear_greeting).await,
        }
    };
    timed(&awaits_clear_greeting, connecting).await
}

/// Run a connection attempt within `IMAP_TIMEOUT`. A wait that ends while the attempt
/// `awaits_clear_greeting` is what a server with implicit TLS looks like, and says so.
pub(super) async fn timed<T>(
    awaits_clear_greeting: &AtomicBool,
    connecting: impl Future<Output = Result<T, ProviderError>>,
) -> Result<T, ProviderError> {
    let timed_out = |_| {
        let error = ProviderError::transient("IMAP connection timed out");
        match awaits_clear_greeting.load(Ordering::Relaxed) {
            true => error.with_hint(IMAP_TRY_IMPLICIT),
            false => error,
        }
    };
    tokio::time::timeout(IMAP_TIMEOUT, connecting)
        .await
        .map_err(timed_out)?
}

async fn connect_direct_tls(host: &str, port: u16) -> Result<Client<ImapStream>, ProviderError> {
    let connector = build_tls_connector()?;
    let server_name = parse_server_name(host)?;
    let tcp = TcpStream::connect((host, port)).await.map_err(|e| {
        ProviderError::transient("failed to connect to the IMAP server").with_detail(e.to_string())
    })?;
    let tls = connector.connect(server_name, tcp).await.map_err(|e| {
        let error =
            ProviderError::transient("the IMAP TLS handshake failed").with_detail(e.to_string());
        match answered_in_clear(&e) {
            true => error.with_hint(IMAP_TRY_STARTTLS),
            false => error,
        }
    })?;
    open_tls(ImapStream::Tls(Box::new(tls))).await
}

/// Read the greeting of a connection that is encrypted from the start, and send no `LOGIN`
/// to a server that says `LOGINDISABLED`: the rule a connection follows after STARTTLS.
pub(super) async fn open_tls(stream: ImapStream) -> Result<Client<ImapStream>, ProviderError> {
    let mut client = Client::new(stream);
    match read_greeting(&mut client).await? {
        Some(true) => return Err(login_disabled_over_tls()),
        Some(false) => {}
        None => login_allowed_over_tls(&mut client).await?,
    }
    Ok(client)
}

fn login_disabled_over_tls() -> ProviderError {
    ProviderError::permanent(LOGIN_DISABLED_OVER_TLS).with_hint(LOGIN_DISABLED_HINT)
}

async fn connect_plain_and_upgrade(
    host: &str,
    port: u16,
    start: TlsStart,
    awaits_clear_greeting: &AtomicBool,
) -> Result<Client<ImapStream>, ProviderError> {
    let tcp = TcpStream::connect((host, port)).await.map_err(|e| {
        ProviderError::transient("failed to connect to the IMAP server").with_detail(e.to_string())
    })?;
    open_plain(ImapStream::Plain(tcp), host, start, awaits_clear_greeting).await
}

/// Read the greeting of a connection that is not encrypted yet, then do what `start` says
/// before any login. `awaits_clear_greeting` is set for as long as the greeting is awaited.
pub(super) async fn open_plain(
    stream: ImapStream,
    host: &str,
    start: TlsStart,
    awaits_clear_greeting: &AtomicBool,
) -> Result<Client<ImapStream>, ProviderError> {
    let mut client = Client::new(stream);
    awaits_clear_greeting.store(true, Ordering::Relaxed);
    // A greeting that never came may be implicit TLS; one Rail refused has its own advice.
    let greeting_says = (read_greeting(&mut client).await).map_err(|e| match e.hint() {
        Some(_) => e,
        None => e.with_hint(IMAP_TRY_IMPLICIT),
    })?;
    awaits_clear_greeting.store(false, Ordering::Relaxed);

    match start {
        // Credentials are never sent over a connection that is not TLS unless the user
        // explicitly chose `off`. A failed STARTTLS is final, never a reason to reconnect in
        // clear.
        TlsStart::Implicit | TlsStart::StartTls => upgrade_starttls(client, host).await,
        TlsStart::Clear => {
            refuse_disabled_login(&mut client, greeting_says).await?;
            Ok(client)
        }
    }
}

/// RFC 3501 6.2.3: a server that says `LOGINDISABLED` must not be sent `LOGIN`. Only a
/// connection that stays in clear asks; before STARTTLS the capability is the normal case.
async fn refuse_disabled_login(
    client: &mut Client<ImapStream>,
    greeting_says: Option<bool>,
) -> Result<(), ProviderError> {
    let disabled = match greeting_says {
        Some(disabled) => disabled,
        // No list at all is not permission to send a password in clear.
        None => (ask_login_disabled(client).await?)
            .ok_or_else(|| ProviderError::permanent(NO_CAPABILITIES))?,
    };
    if disabled {
        return Err(ProviderError::needs_config(LOGIN_DISABLED));
    }
    Ok(())
}

/// RFC 3501 6.2.1: what the server listed before STARTTLS is discarded. Ask again on the
/// encrypted connection, and send no `LOGIN` to a server that still says `LOGINDISABLED`. One
/// that lists nothing is logged in to: TLS covers the password.
pub(super) async fn login_allowed_over_tls(
    client: &mut Client<ImapStream>,
) -> Result<(), ProviderError> {
    match ask_login_disabled(client).await? {
        Some(true) => Err(login_disabled_over_tls()),
        Some(false) | None => Ok(()),
    }
}

fn says_login_disabled(caps: &[Capability<'_>]) -> bool {
    (caps.iter()).any(
        |cap| matches!(cap, Capability::Atom(name) if name.eq_ignore_ascii_case("LOGINDISABLED")),
    )
}

/// Send `CAPABILITY` before any login and read whether the answer says `LOGINDISABLED`;
/// `None` when the server listed nothing or refused. async-imap only offers the command on a
/// logged-in session, so Rail writes it with its own tag; nothing else is in flight on this
/// connection yet.
async fn ask_login_disabled(
    client: &mut Client<ImapStream>,
) -> Result<Option<bool>, ProviderError> {
    const TAG: &str = "RAILCAP";
    let network = |e: std::io::Error| {
        ProviderError::transient("IMAP network error").with_detail(e.to_string())
    };
    let stream = client.get_mut();
    let command = format!("{TAG} CAPABILITY\r\n");
    stream
        .write_all(command.as_bytes())
        .await
        .map_err(network)?;
    stream.flush().await.map_err(network)?;

    // `None` until a capability list arrives, in any of the three places one may be.
    let mut listed: Option<bool> = None;
    loop {
        let response = (client.read_response().await.map_err(network)?)
            .ok_or_else(|| ProviderError::transient("IMAP connection lost"))?;
        match response.parsed() {
            Response::Capabilities(caps) => listed = also_listed(listed, caps),
            Response::Data { outcome, .. } => {
                if let Some(ResponseCode::Capabilities(caps)) = &outcome.code {
                    listed = also_listed(listed, caps);
                }
            }
            Response::Done {
                tag,
                status,
                outcome,
            } if tag.0 == TAG => {
                if let Some(ResponseCode::Capabilities(caps)) = &outcome.code {
                    listed = also_listed(listed, caps);
                }
                return Ok(listed.filter(|_| *status == Status::Ok));
            }
            _ => {}
        }
    }
}

/// One more capability list: `LOGINDISABLED` in any of them stands.
fn also_listed(listed: Option<bool>, caps: &[Capability<'_>]) -> Option<bool> {
    Some(listed.unwrap_or(false) || says_login_disabled(caps))
}

async fn upgrade_starttls(
    mut client: Client<ImapStream>,
    host: &str,
) -> Result<Client<ImapStream>, ProviderError> {
    client
        .run_command_and_check_ok("STARTTLS", None)
        .await
        .map_err(|e| classify_imap_error(&e))?;
    let plain_tcp = match client.into_inner() {
        ImapStream::Plain(s) => s,
        _ => {
            return Err(ProviderError::permanent(
                "unexpected stream type during STARTTLS upgrade",
            ));
        }
    };
    let connector = build_tls_connector()?;
    let server_name = parse_server_name(host)?;
    let tls = connector
        .connect(server_name, plain_tcp)
        .await
        .map_err(|e| {
            ProviderError::transient("the IMAP TLS handshake failed").with_detail(e.to_string())
        })?;
    let mut client = Client::new(ImapStream::Tls(Box::new(tls)));
    login_allowed_over_tls(&mut client).await?;
    Ok(client)
}

/// Read the greeting. `Some` when it lists capabilities: whether `LOGINDISABLED` is one.
/// A `PREAUTH` greeting is refused: nothing is sent on that connection.
async fn read_greeting(client: &mut Client<ImapStream>) -> Result<Option<bool>, ProviderError> {
    let greeting = client
        .read_response()
        .await
        .map_err(|e| {
            ProviderError::transient("failed to read the IMAP server greeting")
                .with_detail(e.to_string())
        })?
        .ok_or_else(|| ProviderError::transient("unexpected EOF waiting for IMAP greeting"))?;
    Ok(match greeting.parsed() {
        Response::Data {
            status: Status::PreAuth,
            ..
        } => return Err(ProviderError::permanent(PREAUTH_REFUSED).with_hint(PREAUTH_HINT)),
        Response::Data { outcome, .. } => match &outcome.code {
            Some(ResponseCode::Capabilities(caps)) => Some(says_login_disabled(caps)),
            _ => None,
        },
        _ => None,
    })
}

/// Authenticate an IMAP client, returning the active session and capabilities.
pub async fn login_imap(
    client: Client<ImapStream>,
    user: &str,
    pass: &Secret<String>,
) -> Result<(Session<ImapStream>, ImapCapabilities), ProviderError> {
    tokio::time::timeout(IMAP_TIMEOUT, async {
        let (mut session, caps_opt) = client
            .login_with_capabilities(user, pass.expose())
            .await
            .map_err(|(err, _)| classify_login_error(&err))?;
        let caps = match caps_opt {
            Some(c) => ImapCapabilities::from_capabilities(&c),
            None => query_session_capabilities(&mut session).await?,
        };
        Ok((session, caps))
    })
    .await
    .map_err(|_| ProviderError::transient("IMAP login timed out"))?
}

/// Connect and log in to an IMAP server, returning the authenticated session and capabilities.
pub async fn connect_and_login_imap(
    host: &str,
    port: u16,
    tls_mode: TlsMode,
    user: &str,
    pass: &Secret<String>,
) -> Result<(Session<ImapStream>, ImapCapabilities), ProviderError> {
    let client = connect_imap(host, port, tls_mode).await?;
    login_imap(client, user, pass).await
}

/// Query capabilities on an authenticated session.
pub async fn query_session_capabilities(
    session: &mut Session<ImapStream>,
) -> Result<ImapCapabilities, ProviderError> {
    let caps = session
        .capabilities()
        .await
        .map_err(|e| classify_imap_error(&e))?;
    Ok(ImapCapabilities::from_capabilities(&caps))
}

/// A mailbox name as a quoted string, for a command Rail writes itself. Names come from the
/// server's own listing; one with a line break or a NUL cannot be quoted and is refused,
/// because it would end the command and start another.
pub(super) fn quoted(mailbox: &str) -> Result<String, ProviderError> {
    if mailbox.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(ProviderError::permanent(
            "this mailbox's name holds a character Rail cannot send to the IMAP server",
        ));
    }
    Ok(format!(
        "\"{}\"",
        mailbox.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// Run `command` and read its tagged reply: `NO` and `BAD` are errors. async-imap's own
/// `uid_store`, `uid_expunge`, `uid_fetch` and `uid_search` stop at the tagged reply without
/// reading its status, so a refused command there looks like an empty success.
pub(super) async fn run_checked(
    session: &mut Session<ImapStream>,
    command: &str,
) -> Result<(), ProviderError> {
    tokio::time::timeout(
        IMAP_COMMAND_BUDGET,
        session.run_command_and_check_ok(command),
    )
    .await
    .map_err(|_| ProviderError::transient("the IMAP server stopped answering"))?
    .map_err(|e| classify_imap_error(&e))
}

/// Remove exactly the messages of `uid_set` from the selected mailbox: flag them deleted, then
/// `UID EXPUNGE` them (UIDPLUS), which leaves alone what another client flagged.
pub(super) async fn delete_uids(
    session: &mut Session<ImapStream>,
    uid_set: &str,
) -> Result<(), ProviderError> {
    run_checked(
        session,
        &format!("UID STORE {uid_set} +FLAGS.SILENT (\\Deleted)"),
    )
    .await?;
    run_checked(session, &format!("UID EXPUNGE {uid_set}")).await
}

/// Classify an `async_imap::error::Error` into Rail's `ProviderError`. Server text is detail
/// only; `message` is always Rail's own words.
pub fn classify_imap_error(err: &ImapError) -> ProviderError {
    match err {
        ImapError::Io(io_err) => {
            ProviderError::transient("IMAP network error").with_detail(io_err.to_string())
        }
        ImapError::ConnectionLost => ProviderError::transient("IMAP connection lost"),
        ImapError::No(msg) if is_temporary_refusal(msg) => {
            ProviderError::transient("the IMAP server cannot answer right now")
                .with_detail(server_words(msg))
        }
        ImapError::No(msg) | ImapError::Bad(msg) => {
            let lower = msg.to_lowercase();
            if is_auth_failure(&lower) {
                ProviderError::NeedsAuth {
                    detail: Some(server_words(msg)),
                }
            } else {
                ProviderError::permanent("the IMAP server refused the command")
                    .with_detail(server_words(msg))
            }
        }
        ImapError::Parse(e) => ProviderError::permanent("the IMAP response could not be parsed")
            .with_detail(e.to_string()),
        ImapError::Validate(e) => {
            ProviderError::permanent("the IMAP command was invalid").with_detail(e.to_string())
        }
        ImapError::Append => ProviderError::transient("failed to append message to IMAP mailbox"),
        _ => ProviderError::permanent("IMAP protocol error").with_detail(err.to_string()),
    }
}

/// A `NO` to `LOGIN` is the server refusing these credentials, whatever words it uses: the
/// account needs a login and waits for one, so the password is not sent again on every poll.
/// The exception is a refusal the server marks as its own trouble, which the next poll retries.
fn classify_login_error(err: &ImapError) -> ProviderError {
    match err {
        ImapError::No(msg) if is_temporary_refusal(msg) => {
            ProviderError::transient("the IMAP server cannot take the login right now")
                .with_detail(server_words(msg))
        }
        ImapError::No(msg) => ProviderError::NeedsAuth {
            detail: Some(server_words(msg)),
        },
        other => classify_imap_error(other),
    }
}

/// The error a tagged answer other than `OK` stands for. A `NO` the server marks as its own
/// trouble is tried again: as a permanent error it would store an unreadable-body marker or
/// fail an outbox row for good. A `BAD` is a refusal whatever code it carries.
pub(super) fn tagged_refusal(status: &Status, outcome: &Outcome<'_>) -> ProviderError {
    let said = format!("code: {:?}, info: {:?}", outcome.code, outcome.information);
    match status {
        Status::Bad => classify_imap_error(&ImapError::Bad(said)),
        _ => classify_imap_error(&ImapError::No(said)),
    }
}

/// The RFC 5530 response codes that say the password was not the problem: a subsystem is down
/// (`UNAVAILABLE`), the mailbox is busy (`INUSE`), a limit such as connections was reached
/// (`LIMIT`), or the server tripped over itself (`SERVERBUG`). imap-proto does not know these
/// codes, so async-imap hands them over at the start of the reply's text.
fn is_temporary_refusal(msg: &str) -> bool {
    const CODES: [&str; 4] = ["unavailable", "inuse", "limit", "serverbug"];
    let lower = msg.to_lowercase();
    (CODES.iter()).any(|code| lower.contains(&format!("info: some(\"[{code}]")))
}

fn is_auth_failure(lower: &str) -> bool {
    lower.contains("authenticationfailed")
        || lower.contains("authentication failed")
        || lower.contains("invalid credentials")
        || lower.contains("login failed")
        || lower.contains("invalid user")
        || lower.contains("bad username or password")
}

/// The server's own words out of async-imap's rendering of a refusal
/// (`code: None, info: Some("[AUTHENTICATIONFAILED] Authentication failed.")`), as a detail:
/// the text with its quoting undone, after any code imap-proto took out of it. An answer of
/// another shape is kept as it came.
fn server_words(msg: &str) -> String {
    let shaped = msg
        .strip_prefix("code: ")
        .and_then(|rest| rest.split_once(", info: Some(\""))
        .and_then(|(code, quoted)| Some((code, quoted.strip_suffix("\")")?)));
    let Some((code, quoted)) = shaped else {
        return sanitize_detail(msg);
    };
    let mut words = String::with_capacity(quoted.len());
    if let Some(code) = code.strip_prefix("Some(").and_then(|c| c.strip_suffix(')')) {
        words.push_str(&format!("[{code}] "));
    }
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match (c, chars.clone().next()) {
            // `escape_debug` wrote these three with a backslash; any other escape stays visible.
            ('\\', Some(next @ ('"' | '\'' | '\\'))) => {
                words.push(next);
                chars.next();
            }
            _ => words.push(c),
        }
    }
    sanitize_detail(&words)
}

pub(super) fn sanitize_detail(msg: &str) -> String {
    let clean: String = msg
        .chars()
        .filter(|c| !c.is_control() || *c == ' ' || *c == '\t')
        .take(200)
        .collect();
    clean.trim().to_string()
}
