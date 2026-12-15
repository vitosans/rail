//! Exact routing sender/domain subjects. Never strip dots, plus tags, or subdomains.

use super::RoutingSender;
use mail_parser::{Address, MessageParser};

/// A bounded, sanitized reason; no part of the rejected header is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("invalid routing sender")]
    Invalid,
    #[error("routing sender must contain exactly one mailbox")]
    Multiple,
}

impl AddressError {
    #[must_use]
    pub const fn class(self) -> crate::error::ErrorClass {
        crate::error::ErrorClass::Permanent
    }
}

/// Parse one From mailbox, retaining local-part punctuation and normalizing IDNA domains.
///
/// # Errors
/// Rejects invalid, grouped, multiple, or overlong addresses and control characters.
pub fn normalize_sender(raw: &str) -> Result<RoutingSender, AddressError> {
    if raw.len() > 16 * 1024 || raw.chars().any(char::is_control) {
        return Err(AddressError::Invalid);
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AddressError::Invalid);
    }
    if raw.matches('<').count() != raw.matches('>').count() {
        return Err(AddressError::Invalid);
    }
    let header = format!("From: {raw}\r\n\r\n");
    let parsed = MessageParser::default()
        .parse(header.as_bytes())
        .ok_or(AddressError::Invalid)?;
    let Some(Address::List(addresses)) = parsed.from() else {
        return Err(AddressError::Invalid);
    };
    if addresses.len() != 1 {
        return Err(AddressError::Multiple);
    }
    let address = addresses[0]
        .address
        .as_deref()
        .ok_or(AddressError::Invalid)?;
    normalize_mailbox(address)
}

pub(crate) fn normalize_mailbox(address: &str) -> Result<RoutingSender, AddressError> {
    let (local, domain) = address.rsplit_once('@').ok_or(AddressError::Invalid)?;
    if local.is_empty() || local.contains('@') || domain.is_empty() {
        return Err(AddressError::Invalid);
    }
    let quoted = local.starts_with('"') && local.ends_with('"') && local.len() >= 2;
    if !quoted
        && (local.starts_with('.')
            || local.ends_with('.')
            || local.contains("..")
            || local.chars().any(|character| {
                !(character.is_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(character))
            }))
    {
        return Err(AddressError::Invalid);
    }
    let domain = normalize_domain(domain)?;
    let address = format!("{}@{domain}", local.to_lowercase());
    if address.len() > 320 {
        return Err(AddressError::Invalid);
    }
    Ok(RoutingSender { address, domain })
}

fn normalize_domain(domain: &str) -> Result<String, AddressError> {
    if domain
        .chars()
        .any(|character| character.is_whitespace() || "/%:@[]\\".contains(character))
    {
        return Err(AddressError::Invalid);
    }
    let url::Host::Domain(domain) = url::Host::parse(domain).map_err(|_| AddressError::Invalid)?
    else {
        return Err(AddressError::Invalid);
    };
    let domain = domain.to_ascii_lowercase();
    if domain.len() > 253
        || domain.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err(AddressError::Invalid);
    }
    Ok(domain)
}
