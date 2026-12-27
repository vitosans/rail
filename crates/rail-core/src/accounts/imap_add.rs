//! Adding an IMAP/SMTP account from a front end (the setup wizard, `rail account add
//! imapsmtp`). The config entry and the store row are written before the password, because
//! the password operation resolves the account by name and refuses one that is not there.
//! If a password then cannot be stored, both are taken back, so the person is not left with
//! half an account and a retry does not meet a duplicate name.

use std::path::PathBuf;

use crate::auth::{ItemIdCache, open_secret_store, password_key};
use crate::config::lock::lock_config;
use crate::config::{self, AccountConfig, load_text_or_empty};
use crate::daemon::Connector;
use crate::ops::op::{AccountPasswordDelete, AccountPasswordSet};
use crate::ops::{
    AccountPasswordDeleteRequest, AccountPasswordSetRequest, OpError, Secret, write_config_text,
};
use crate::paths::Paths;
use crate::store::Store;

/// What was written for a new account before its password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedImapAccount {
    pub name: String,
    pub config_path: PathBuf,
    pub store_path: PathBuf,
    /// The store row this add inserted. `None` when the address already had one: a removed
    /// account keeps its row and its mail, and that row is not this add's to take back.
    created_row: Option<i64>,
}

/// A finished add: where the account went and which secret backend holds its password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedImapAccount {
    pub saved: SavedImapAccount,
    pub backend: String,
}

fn internal(error: impl std::fmt::Display) -> OpError {
    OpError::internal("could not finish adding the account").with_detail(error.to_string())
}

/// Remove every password entry the address still has. A new account starts with none: an
/// address can hold entries from an account removed earlier (a removal that could not reach
/// the secret store), and the daemon would start syncing the new account with them the
/// moment its config entry appears, sending an old password to the servers it now names.
fn clear_stale_passwords(
    config: &config::Config,
    paths: &Paths,
    address: &str,
) -> Result<(), OpError> {
    let store = open_secret_store(config, paths, &ItemIdCache::default());
    for service in [None, Some("imap"), Some("smtp")] {
        store.delete_password(&password_key(address, service))?;
    }
    Ok(())
}

/// Write the account's config entry and its store row, under the config lock. Before the
/// entry is written, any password still stored for the address is removed; if that fails,
/// nothing is written.
pub fn save(paths: &Paths, account: &AccountConfig) -> Result<SavedImapAccount, OpError> {
    let config_path = paths.config_file();
    let store_path = paths.db_file();
    let _lock = lock_config(&config_path).map_err(internal)?;
    let (text, parsed) = load_text_or_empty(&config_path)?;
    let new_text = config::append_account(&text, &config_path, account)?;
    clear_stale_passwords(&parsed, paths, &account.address)?;
    // Looked up before the row is written: only a row that was not there is this add's to
    // take back. The daemon may insert the row itself once the entry is written, and that
    // row would then pass for an older one.
    let store = Store::open(&store_path)?;
    let before = store.account_id_for_address(&account.address)?;
    write_config_text(&config_path, &new_text)?;
    let id = match store.upsert_account(account) {
        Ok(id) => id,
        Err(error) => {
            // Still under the lock: put the file back as it was, or the entry would stay
            // with no password and nothing to take it back.
            if let Err(undo) = write_config_text(&config_path, &text) {
                tracing::warn!(code = ?undo.code, "could not take a new account's config entry back");
            }
            return Err(error.into());
        }
    };
    Ok(SavedImapAccount {
        name: account.name.clone(),
        config_path,
        store_path,
        created_row: before.is_none().then_some(id),
    })
}

/// Take back what `save` wrote: the config entry, and the store row if `save` inserted it
/// (by id; never by name, which is not unique in the store). An entry that is already gone
/// is fine. The entry goes first and the row second: the daemon's writer reads the file in the
/// transaction that writes a row (`Store::sync_account_rows`), so it either commits before
/// this delete or sees the entry gone. Keep that order.
pub fn take_back(saved: &SavedImapAccount) -> Result<(), OpError> {
    let _lock = lock_config(&saved.config_path).map_err(internal)?;
    let (text, parsed) = load_text_or_empty(&saved.config_path)?;
    if parsed.accounts.iter().any(|a| a.name == saved.name) {
        let new_text = config::remove_account(&text, &saved.config_path, &saved.name)?;
        write_config_text(&saved.config_path, &new_text)?;
    }
    if let Some(id) = saved.created_row {
        Store::open(&saved.store_path)?.remove_new_account(id)?;
    }
    Ok(())
}

/// `error`, which stopped the add, as the person should read it. When the half-added account
/// could not be taken back either, the hint gives the exact command that removes it.
fn not_added(error: OpError, taken_back: Result<(), OpError>, name: &str) -> OpError {
    match taken_back {
        Ok(()) => error,
        Err(cleanup) => {
            let hint = format!(
                "the account was written without its password and could not be removed ({}); run `rail account remove {name}`, then add it again",
                cleanup.message
            );
            error.with_hint(hint)
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OpError> + Send + 'static,
) -> Result<T, OpError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|e| Err(internal(e)))
}

async fn set_password(
    daemon: &Connector,
    account: &str,
    service: Option<&str>,
    password: Secret<String>,
) -> Result<String, OpError> {
    let request = AccountPasswordSetRequest {
        account: account.to_string(),
        password,
        service: service.map(str::to_string),
    };
    let set = daemon.call::<AccountPasswordSet>(&request).await?;
    Ok(set.backend)
}

/// Store what was typed. The SMTP password goes first: the daemon starts syncing the
/// account as soon as it has an IMAP password, and a provider built then holds the passwords
/// of that moment. Stored the other way round, it would hold the shared password for SMTP too
/// and could send it to the SMTP server, which may be another company's relay.
async fn store_passwords(
    daemon: &Connector,
    account: &str,
    password: Secret<String>,
    smtp_password: Option<Secret<String>>,
) -> Result<String, OpError> {
    if let Some(smtp) = smtp_password {
        set_password(daemon, account, Some("smtp"), smtp).await?;
    }
    set_password(daemon, account, None, password).await
}

/// Remove whatever passwords the failed add stored, while the account is still in config
/// for the operation to find. Best effort: an entry left behind is under the account's own
/// `pw:` key and the next add overwrites it.
async fn forget_passwords(daemon: &Connector, account: &str) {
    for service in [None, Some("imap"), Some("smtp")] {
        let request = AccountPasswordDeleteRequest {
            account: account.to_string(),
            service: service.map(str::to_string),
        };
        if let Err(error) = daemon.call::<AccountPasswordDelete>(&request).await {
            tracing::warn!(code = ?error.code, "could not remove a password of an account that was not added");
        }
    }
}

/// Add `account` with its password (and its SMTP-only password, if it has one). On any
/// failure after the account was written, it is taken back and the failure returned.
pub async fn add_imap_account(
    daemon: &Connector,
    account: AccountConfig,
    password: Secret<String>,
    smtp_password: Option<Secret<String>>,
) -> Result<AddedImapAccount, OpError> {
    let paths = daemon.paths().clone();
    let saved = blocking(move || save(&paths, &account)).await?;
    store_or_take_back(daemon, saved, password, smtp_password).await
}

/// The second half of an add: store the passwords of the account `save` wrote, or take the
/// account back.
async fn store_or_take_back(
    daemon: &Connector,
    saved: SavedImapAccount,
    password: Secret<String>,
    smtp_password: Option<Secret<String>>,
) -> Result<AddedImapAccount, OpError> {
    match store_passwords(daemon, &saved.name, password, smtp_password).await {
        Ok(backend) => Ok(AddedImapAccount { saved, backend }),
        Err(error) => {
            forget_passwords(daemon, &saved.name).await;
            let undo = saved.clone();
            let taken_back = blocking(move || take_back(&undo)).await;
            Err(not_added(error, taken_back, &saved.name))
        }
    }
}

#[cfg(test)]
#[path = "imap_add_tests.rs"]
mod tests;
