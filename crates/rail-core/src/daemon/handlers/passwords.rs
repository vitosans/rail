//! `account.password.set`, `account.password.check`, and `account.password.delete`.

use crate::auth::{SecretStore, open_secret_store, password_key};
use crate::config::{AccountKind, load_text_or_empty};
use crate::daemon::registry::Call;
use crate::ops::{
    AccountPasswordCheckRequest, AccountPasswordCheckResponse, AccountPasswordDeleteRequest,
    AccountPasswordDeleteResponse, AccountPasswordSetRequest, AccountPasswordSetResponse, OpError,
};

/// Passwords belong to IMAP/SMTP accounts; OAuth accounts keep tokens. `None` is the shared
/// account password, and `imap`/`smtp` name one endpoint's own password.
fn checked_service(service: Option<&str>) -> Result<Option<&str>, OpError> {
    let Some(service) = service.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if service.eq_ignore_ascii_case("imap") || service.eq_ignore_ascii_case("smtp") {
        Ok(Some(if service.eq_ignore_ascii_case("imap") {
            "imap"
        } else {
            "smtp"
        }))
    } else {
        Err(OpError::invalid_input(
            "service must be imap, smtp or omitted for the account password",
        ))
    }
}

fn require_imapsmtp(account: &crate::config::AccountConfig) -> Result<(), OpError> {
    if account.kind == AccountKind::ImapSmtp {
        Ok(())
    } else {
        Err(OpError::invalid_input(
            "passwords are only stored for IMAP/SMTP accounts; OAuth accounts use tokens",
        ))
    }
}

/// The account a password request names, its entry's key and the secret store it lives in.
struct Entry {
    account: String,
    address: String,
    key: String,
    store: std::sync::Arc<dyn SecretStore>,
}

/// Find the IMAP/SMTP account `who` names (by name or address) and the entry `service` means.
fn entry(call: &Call, who: &str, service: Option<&str>) -> Result<Entry, OpError> {
    let (_, config) = load_text_or_empty(&call.ctx.paths.config_file())?;
    let account = config
        .accounts
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(who) || a.address.eq_ignore_ascii_case(who))
        .ok_or_else(|| OpError::not_found(format!("account '{who}' not found")))?;
    require_imapsmtp(account)?;
    let key = password_key(&account.address, checked_service(service)?);
    Ok(Entry {
        account: account.name.clone(),
        address: account.address.clone(),
        key,
        store: open_secret_store(&config, &call.ctx.paths, &call.ctx.op_ids),
    })
}

/// Stores an account or service password in the secret store.
pub(super) async fn set(
    call: Call,
    request: AccountPasswordSetRequest,
) -> Result<AccountPasswordSetResponse, OpError> {
    let entry = entry(&call, &request.account, request.service.as_deref())?;
    entry.store.set_password(&entry.key, &request.password)?;
    // The account's provider holds the passwords it was built with: build it again.
    call.ctx
        .sync
        .password_changed(&call.ctx, &entry.address)
        .await;
    Ok(AccountPasswordSetResponse {
        account: entry.account,
        service: request.service,
        backend: entry.store.backend_name().to_string(),
    })
}

/// Checks whether a password exists in the secret store without revealing it. A store that
/// cannot be read is an error, not "no password".
pub(super) async fn check(
    call: Call,
    request: AccountPasswordCheckRequest,
) -> Result<AccountPasswordCheckResponse, OpError> {
    let entry = entry(&call, &request.account, request.service.as_deref())?;
    let has_password = entry.store.has_password(&entry.key)?;
    Ok(AccountPasswordCheckResponse {
        account: entry.account,
        service: request.service,
        has_password,
        backend: entry.store.backend_name().to_string(),
    })
}

/// Removes a stored password from the secret store. `deleted` says whether there was one to
/// remove; a store that cannot be read or written is an error.
pub(super) async fn delete(
    call: Call,
    request: AccountPasswordDeleteRequest,
) -> Result<AccountPasswordDeleteResponse, OpError> {
    let entry = entry(&call, &request.account, request.service.as_deref())?;
    let deleted = entry.store.has_password(&entry.key)?;
    if deleted {
        entry.store.delete_password(&entry.key)?;
        // The account's provider holds the passwords it was built with: build it again.
        call.ctx
            .sync
            .password_changed(&call.ctx, &entry.address)
            .await;
    }
    Ok(AccountPasswordDeleteResponse {
        account: entry.account,
        service: request.service,
        deleted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_services_are_only_imap_smtp_or_none() {
        assert_eq!(checked_service(None).unwrap(), None);
        assert_eq!(checked_service(Some(" ")).unwrap(), None);
        assert_eq!(checked_service(Some("IMAP")).unwrap(), Some("imap"));
        assert_eq!(checked_service(Some("smtp")).unwrap(), Some("smtp"));
        assert!(checked_service(Some("pop3")).is_err());
    }

    #[test]
    fn password_keys_never_share_an_entry_with_tokens() {
        assert_eq!(password_key("me@example.com", None), "pw:me@example.com");
        assert_eq!(
            password_key("me@example.com", Some("imap")),
            "pw:me@example.com:imap"
        );
        assert_ne!(password_key("me@example.com", None), "me@example.com");
    }
}
