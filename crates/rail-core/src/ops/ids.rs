//! The one rule for a provider's id that arrives in a request: `body.fetch`,
//! `attachment.save`, `attachment.open` and `attachment.image` all check a message id here,
//! and the attachment operations a part id. Every other operation names mail by the store's
//! own integer ids.
//!
//! The rule is a bound and a ban, not a shape, because the three providers' ids share none:
//! Gmail's are hex, Graph's are URL-safe base64 that may end `=`, and an IMAP one is
//! `mailbox:uidvalidity:uid`, with whatever the server lets a mailbox be called (spaces, `&`,
//! `.`, `/`). What an id may be *used* for is each provider's own gate to decide, after this
//! one: `gmail::safe_id` and `graph::graph_id` before an id enters a URL path, and
//! `ImapMessageId::parse` with `imap_smtp::client::quoted` before one enters a command. An
//! id is never a file name or a command-line argument, it is bound in SQL, and a log line
//! escapes it.

use super::error::OpError;

/// The longest message id Rail passes on, in bytes: a Graph id is at most 512
/// (`graph::MAX_GRAPH_ID_BYTES`), and an IMAP one is its mailbox's name and 22 more.
pub const MAX_MESSAGE_ID_BYTES: usize = 1024;

/// A message id's rule: 1 to `MAX_MESSAGE_ID_BYTES` bytes, with no control and no format
/// character, so an unbounded or invisible id never reaches SQLite, a log or a provider.
///
/// # Errors
/// `InvalidInput`/`Permanent`, never quoting the id.
pub(super) fn checked_message_id(value: &str) -> Result<(), OpError> {
    checked_id(value, "a message id", 1, MAX_MESSAGE_ID_BYTES)
}

/// `least` to `most` bytes, with no control and no format character. `what` names the field;
/// the value is never quoted.
pub(super) fn checked_id(
    value: &str,
    what: &str,
    least: usize,
    most: usize,
) -> Result<(), OpError> {
    let plain = !value
        .chars()
        .any(|c| c.is_control() || crate::config::is_format_char(c));
    if value.len() < least || value.len() > most || !plain {
        return Err(OpError::invalid_input(format!(
            "{what}: {least} to {most} bytes, with no control or format characters"
        )));
    }
    Ok(())
}
