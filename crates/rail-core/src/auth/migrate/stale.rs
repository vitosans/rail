//! What the store a move goes to already holds that the store it comes from does not. Such an
//! entry would outlive the move and win over, or add to, what was moved: an old IMAP-only
//! password in front of the new shared one, a shared password that turns SMTP on for an
//! IMAP-only account, tokens of an earlier login. Only entries of configured accounts count,
//! and only their names and kinds are ever read or reported, never a value.

use crate::auth::secrets::{SecretError, SecretStore, password_key};
use crate::config::{AccountConfig, AccountKind, Config};
use crate::error::ErrorClass;
use crate::ops::{ErrorCode, OpError, shown};

/// Which of an account's entries in a secret store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Tokens,
    SharedPassword,
    ImapPassword,
    SmtpPassword,
}

const PASSWORDS: [EntryKind; 3] = [
    EntryKind::SharedPassword,
    EntryKind::ImapPassword,
    EntryKind::SmtpPassword,
];

impl EntryKind {
    /// The kind as a confirmation or a refusal names it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Tokens => "tokens",
            Self::SharedPassword => "shared password",
            Self::ImapPassword => "IMAP password",
            Self::SmtpPassword => "SMTP password",
        }
    }

    /// The password key for `address`; `None` for tokens, which are stored by address.
    fn password_key(self, address: &str) -> Option<String> {
        match self {
            Self::Tokens => None,
            Self::SharedPassword => Some(password_key(address, None)),
            Self::ImapPassword => Some(password_key(address, Some("imap"))),
            Self::SmtpPassword => Some(password_key(address, Some("smtp"))),
        }
    }
}

/// An entry the new store holds for a configured account and the current store does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleEntry {
    pub address: String,
    pub kind: EntryKind,
}

impl StaleEntry {
    /// The entry for a person to read: the address quoted and escaped, then the kind.
    pub fn text(&self) -> String {
        format!("{} ({})", shown(&self.address), self.kind.label())
    }

    fn held_by(&self, store: &dyn SecretStore) -> Result<bool, SecretError> {
        match self.kind.password_key(&self.address) {
            Some(key) => store.has_password(&key),
            None => store.has_tokens(&self.address),
        }
    }

    fn delete_from(&self, store: &dyn SecretStore) -> Result<(), SecretError> {
        match self.kind.password_key(&self.address) {
            Some(key) => store.delete_password(&key),
            None => store.delete_tokens(&self.address),
        }
    }
}

/// `entries` as one line of text.
pub fn listed(entries: &[StaleEntry]) -> String {
    let entries: Vec<String> = entries.iter().map(StaleEntry::text).collect();
    entries.join(", ")
}

/// Every entry an account can have: its tokens and, for an IMAP/SMTP account, its passwords.
fn entries_of(account: &AccountConfig) -> impl Iterator<Item = StaleEntry> + '_ {
    let passwords: &[EntryKind] = match account.kind {
        AccountKind::ImapSmtp => &PASSWORDS,
        _ => &[],
    };
    (std::iter::once(&EntryKind::Tokens).chain(passwords)).map(|kind| StaleEntry {
        address: account.address.clone(),
        kind: *kind,
    })
}

/// The entries `new` holds for the configured accounts that `old` does not. A store that
/// cannot answer is an error: nothing is assumed about what it holds.
pub(super) fn stale_entries(
    config: &Config,
    old: &dyn SecretStore,
    new: &dyn SecretStore,
) -> Result<Vec<StaleEntry>, OpError> {
    let mut stale = Vec::new();
    for entry in config.accounts.iter().flat_map(entries_of) {
        if entry.held_by(new)? && !entry.held_by(old)? {
            stale.push(entry);
        }
    }
    Ok(stale)
}

/// The refusal of a move into a store that holds `stale`, before anything is copied.
pub(super) fn refusal(stale: &[StaleEntry]) -> OpError {
    let message = format!(
        "the new store already holds entries the current one does not: {}; nothing changed",
        listed(stale)
    );
    OpError::new(ErrorCode::Secrets, ErrorClass::Permanent, message).with_hint(
        "they would win over, or add to, what is moved. Run `rail secrets set` again with `--replace-destination` (`replace_destination` for an agent) to delete them from the new store as part of the move; the confirmation lists them. Or use `--no-migrate` to switch without moving and keep what the new store holds.",
    )
}

/// The stop when the current store holds `entry` now and did not when the move was planned.
fn gained(entry: &StaleEntry) -> OpError {
    let message = format!(
        "the current store gained {} after the move was planned, so it was not deleted from the new store",
        entry.text()
    );
    OpError::new(ErrorCode::Secrets, ErrorClass::Permanent, message)
        .with_hint("run `rail secrets set` again to plan the move from what the stores hold now.")
}

/// After the copy: delete `stale` from `new`, then check that `new` holds no entry `old` does
/// not. An entry `old` has gained since the plan is never deleted: the move stops there. Any
/// failure stops the switch before config is written or an old copy deleted.
pub(super) fn match_source(
    config: &Config,
    old: &dyn SecretStore,
    new: &dyn SecretStore,
    stale: &[StaleEntry],
) -> Result<(), OpError> {
    let not_switched = |mut error: OpError| {
        error.message = format!(
            "{}; nothing was switched and the old copies are untouched",
            error.message
        );
        error
    };
    for entry in stale {
        // The plan called this entry stale because `old` did not hold it. If `old` gained it
        // since, the copy has just put it in `new`, and deleting it there would lose it from
        // both stores once the old copies are retired.
        if entry.held_by(old).map_err(|e| not_switched(e.into()))? {
            return Err(not_switched(gained(entry)));
        }
        entry.delete_from(new).map_err(|e| not_switched(e.into()))?;
    }
    let left = stale_entries(config, old, new).map_err(not_switched)?;
    if left.is_empty() {
        return Ok(());
    }
    let message = format!(
        "the new store still holds entries the current one does not: {}",
        listed(&left)
    );
    Err(not_switched(OpError::new(
        ErrorCode::Secrets,
        ErrorClass::Permanent,
        message,
    )))
}
