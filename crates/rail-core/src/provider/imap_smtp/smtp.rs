//! SMTP connection, authentication, and mail submission using Lettre.

use std::str::FromStr;
use std::time::Duration;

use lettre::address::{Address, Envelope};
use lettre::transport::smtp::Error as SmtpError;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

use crate::config::model::{TlsMode, TlsStart};
use crate::ops::Secret;
use crate::provider::{OutgoingMail, ProviderError, SentReceipt};

/// Default timeout for SMTP connect and submission.
pub const SMTP_TIMEOUT: Duration = Duration::from_secs(30);

/// What Rail says when the SMTP server offers no way to log in on this connection.
pub const SMTP_NO_AUTH: &str = "the SMTP server offers no login on this connection; if smtp_tls is \"off\", set smtp_tls = \"required\" for this account";

/// Rail's advice when a connection made in clear is never greeted, or not by an SMTP server.
pub const SMTP_TRY_IMPLICIT: &str = "the server may use implicit TLS on this port; if it does, set smtp_tls = \"implicit\" for this account";

/// Rail's advice when TLS from the first byte fails.
pub const SMTP_TRY_STARTTLS: &str = "the server may speak clear text first on this port; if it does, set smtp_tls = \"starttls\" for this account";

/// lettre's transport, and how its connections start: what a failed connection test needs
/// to give its advice.
#[derive(Debug)]
pub struct SmtpTransport {
    inner: AsyncSmtpTransport<Tokio1Executor>,
    start: TlsStart,
}

/// Build an SMTP transport for an account's configuration.
pub fn build_smtp_transport(
    host: &str,
    port: Option<u16>,
    tls_mode: TlsMode,
    username: Option<&str>,
    password: Option<&Secret<String>>,
) -> Result<SmtpTransport, ProviderError> {
    let effective_port = port.unwrap_or_else(|| default_smtp_port(tls_mode));

    let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
        .port(effective_port)
        .timeout(Some(SMTP_TIMEOUT));

    let tls = build_tls_setting(host, effective_port, tls_mode)?;
    builder = builder.tls(tls);

    if let (Some(user), Some(pass)) = (username, password) {
        let creds = Credentials::new(user.to_string(), pass.expose().to_string());
        builder = builder.credentials(creds);
    }

    Ok(SmtpTransport {
        inner: builder.build(),
        start: tls_mode.start(effective_port, 465),
    })
}

/// Default port per TLS mode: the same answer as `AccountConfig::smtp_port`, which
/// `account.validate` uses, so a send and a validation reach the same port. Without TLS that
/// is the submission port 587, not 25: Rail submits mail, it does not relay it.
pub fn default_smtp_port(tls_mode: TlsMode) -> u16 {
    match tls_mode.defaults_to_implicit_port() {
        true => 465,
        false => 587,
    }
}

pub(super) fn build_tls_setting(
    host: &str,
    port: u16,
    tls_mode: TlsMode,
) -> Result<Tls, ProviderError> {
    let start = tls_mode.start(port, 465);
    if start == TlsStart::Clear {
        return Ok(Tls::None);
    }
    let tls_params = TlsParameters::new(host.to_string()).map_err(|e| {
        ProviderError::permanent("the SMTP server hostname is not valid for TLS")
            .with_detail(e.to_string())
    })?;
    // lettre's `Required` upgrades with STARTTLS and fails when it cannot; its
    // `Opportunistic` silently stays in clear when STARTTLS is stripped, so Rail never uses
    // it. Only `off` allows a clear connection.
    Ok(match start {
        TlsStart::Implicit => Tls::Wrapper(tls_params),
        TlsStart::StartTls | TlsStart::Clear => Tls::Required(tls_params),
    })
}

/// Test connection to SMTP server using NOOP. lettre answers `Ok(false)` when the server did
/// not accept the `NOOP`: that is a failed test, like an error.
pub async fn validate_smtp_connection(transport: &SmtpTransport) -> Result<(), ProviderError> {
    validate_within(transport, SMTP_TIMEOUT).await
}

/// The connection test with its time limit. lettre's own timeout covers only the TCP
/// connection, so a server that never greets (implicit TLS, reached in clear) ends here.
pub(super) async fn validate_within(
    transport: &SmtpTransport,
    limit: Duration,
) -> Result<(), ProviderError> {
    let clear_first = transport.start != TlsStart::Implicit;
    let connected = tokio::time::timeout(limit, transport.inner.test_connection())
        .await
        .map_err(|_| {
            let error = ProviderError::transient("SMTP connection test timed out");
            match clear_first {
                true => error.with_hint(SMTP_TRY_IMPLICIT),
                false => error,
            }
        })?
        .map_err(|e| match (clear_first, e.is_response(), e.status()) {
            (true, true, _) => classify_smtp_error(&e).with_hint(SMTP_TRY_IMPLICIT),
            (false, false, None) => classify_smtp_error(&e).with_hint(SMTP_TRY_STARTTLS),
            _ => classify_smtp_error(&e),
        })?;
    if connected {
        Ok(())
    } else {
        Err(ProviderError::transient(
            "the SMTP server did not answer the connection test",
        ))
    }
}

/// How a submission failed. The difference decides whether the message may be sent again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendFailure {
    /// The server does not have the message: Rail could not connect or log in, or the
    /// server refused a command or the message with a reply of its own.
    NotSubmitted(ProviderError),
    /// The message was on its way when the connection broke or the wait ran out, so the
    /// server may have accepted it. Submitting it again could deliver it twice.
    Unconfirmed(ProviderError),
}

/// Submit an outgoing email to the SMTP server, in two steps so a failure can be placed.
/// First connect and log in (a `NOOP` on the connection the send then uses): a failure
/// there submitted nothing. Then the message: a reply from the server (4xx, 5xx) is a
/// refusal, and anything else that goes wrong from there (lettre's error does not say
/// whether it broke before or after `DATA`) leaves the outcome unknown.
pub async fn send_smtp(
    transport: &SmtpTransport,
    mail: &OutgoingMail,
) -> Result<SentReceipt, SendFailure> {
    let (envelope, raw) = message_for_smtp(mail).map_err(SendFailure::NotSubmitted)?;
    validate_smtp_connection(transport)
        .await
        .map_err(SendFailure::NotSubmitted)?;
    match tokio::time::timeout(SMTP_TIMEOUT, transport.inner.send_raw(&envelope, &raw)).await {
        Ok(Ok(_)) => Ok(SentReceipt {
            message_id: Some(mail.outgoing.message_id.clone()),
            thread_id: mail.thread.clone(),
        }),
        Ok(Err(error)) if error.status().is_some() || error.is_client() => {
            Err(SendFailure::NotSubmitted(classify_smtp_error(&error)))
        }
        Ok(Err(error)) => Err(SendFailure::Unconfirmed(classify_smtp_error(&error))),
        Err(_) => Err(SendFailure::Unconfirmed(ProviderError::transient(
            "SMTP send timed out",
        ))),
    }
}

/// The envelope and the bytes for `DATA`.
fn message_for_smtp(mail: &OutgoingMail) -> Result<(Envelope, Vec<u8>), ProviderError> {
    // SMTP delivers these bytes to every recipient, so they carry no `Bcc:` header: the Bcc
    // addresses are in the envelope only. (Gmail's API strips the header itself; the draft
    // and the Sent copy, built from the message as it is, keep it.)
    let on_the_wire = crate::provider::Outgoing {
        bcc: Vec::new(),
        ..mail.outgoing.clone()
    };
    let raw = crate::provider::gmail::mime::build(&on_the_wire)?;
    let from_addr = Address::from_str(&mail.outgoing.from).map_err(|e| {
        ProviderError::permanent("the From address is not valid").with_detail(e.to_string())
    })?;
    let to_addrs = collect_recipient_addresses(mail)?;
    if to_addrs.is_empty() {
        return Err(ProviderError::permanent(
            "cannot send mail with no recipients",
        ));
    }
    let envelope = Envelope::new(Some(from_addr), to_addrs).map_err(|e| {
        ProviderError::permanent("failed to construct the message envelope")
            .with_detail(e.to_string())
    })?;
    Ok((envelope, raw))
}

/// Parse and collect recipient addresses from `to`, `cc`, and `bcc`.
pub fn collect_recipient_addresses(mail: &OutgoingMail) -> Result<Vec<Address>, ProviderError> {
    let mut to_addrs = Vec::new();
    for mb in mail
        .outgoing
        .to
        .iter()
        .chain(&mail.outgoing.cc)
        .chain(&mail.outgoing.bcc)
    {
        let addr = Address::from_str(&mb.address).map_err(|e| {
            ProviderError::permanent("a recipient address is not valid").with_detail(e.to_string())
        })?;
        to_addrs.push(addr);
    }
    Ok(to_addrs)
}

/// Classify a Lettre `SmtpError` into Rail's `ProviderError`. Server text is detail only.
pub fn classify_smtp_error(err: &SmtpError) -> ProviderError {
    let msg = err.to_string();
    if err.is_timeout() {
        return ProviderError::transient("SMTP connection timed out");
    }
    // lettre's own words for "the server's EHLO reply lists no AUTH mechanism Rail can use":
    // no later try can log in, so the send must not stay queued.
    if err.is_client() && msg.contains("No compatible authentication mechanism") {
        return ProviderError::permanent(SMTP_NO_AUTH);
    }
    if err.is_transient() {
        return ProviderError::transient("SMTP transient error").with_detail(sanitize_detail(&msg));
    }
    if let Some(code) = err.status() {
        let num: u16 = code.into();
        if num == 535 || is_smtp_auth_failure(&msg) {
            return ProviderError::NeedsAuth {
                detail: Some(sanitize_detail(&msg)),
            };
        }
    } else if is_smtp_auth_failure(&msg) {
        return ProviderError::NeedsAuth {
            detail: Some(sanitize_detail(&msg)),
        };
    }
    if err.is_permanent() {
        return ProviderError::permanent("the SMTP server refused the message")
            .with_detail(sanitize_detail(&msg));
    }
    ProviderError::transient("SMTP network error").with_detail(sanitize_detail(&msg))
}

fn is_smtp_auth_failure(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    lower.contains("535")
        || lower.contains("authentication failed")
        || lower.contains("invalid credentials")
        || lower.contains("bad username or password")
        || lower.contains("auth failed")
}

fn sanitize_detail(msg: &str) -> String {
    let clean: String = msg
        .chars()
        .filter(|c| !c.is_control() || *c == ' ' || *c == '\t')
        .take(200)
        .collect();
    clean.trim().to_string()
}
