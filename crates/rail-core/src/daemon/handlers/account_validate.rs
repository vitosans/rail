//! `account.validate`: test IMAP and SMTP connectivity and credentials.

use crate::auth::{AccountPasswords, open_secret_store};
use crate::config::load_text_or_empty;
use crate::config::model::TlsMode;
use crate::daemon::registry::Call;
use crate::error::ErrorClass;
use crate::ops::{AccountValidateRequest, AccountValidateResponse, ErrorCode, OpError, Secret};
use crate::provider::imap_smtp::client::connect_and_login_imap;
use crate::provider::imap_smtp::folders::discover_folders;
use crate::provider::imap_smtp::smtp::{build_smtp_transport, validate_smtp_connection};

/// What to do when only an IMAP-only password is stored: it is never sent to the SMTP server.
const SMTP_PASSWORD_HINT: &str = "the password stored for IMAP only is never sent to the SMTP server; store one for both with `rail secrets password <account>`, or one for SMTP with `rail secrets password <account> --service smtp`";

/// Validates IMAP and SMTP connections and credentials.
pub(super) async fn validate(
    call: Call,
    request: AccountValidateRequest,
) -> Result<AccountValidateResponse, OpError> {
    let (imap, smtp) = resolve_params(&call, &request).await?;

    let (mut session, caps) = connect_and_login_imap(
        &imap.host,
        imap.port,
        imap.tls,
        &imap.username,
        &imap.password,
    )
    .await?;
    let discovered = discover_folders(&mut session, None).await?;

    let transport = build_smtp_transport(
        &smtp.host,
        Some(smtp.port),
        smtp.tls,
        Some(&smtp.username),
        Some(&smtp.password),
    )?;
    validate_smtp_connection(&transport).await?;

    Ok(AccountValidateResponse {
        imap_ok: true,
        smtp_ok: true,
        imap_capabilities: capability_names(&caps),
        special_use_mailboxes: (discovered.folders.iter())
            .map(|f| format!("{}:{}", f.name, f.kind.as_str()))
            .collect(),
        warnings: tls_warnings(imap.tls, smtp.tls),
    })
}

/// The capabilities Rail's behaviour depends on, by their IMAP names.
fn capability_names(caps: &crate::provider::imap_smtp::client::ImapCapabilities) -> Vec<String> {
    [
        (caps.move_support, "MOVE"),
        (caps.uidplus_support, "UIDPLUS"),
        (caps.idle_support, "IDLE"),
    ]
    .into_iter()
    .filter(|(supported, _)| *supported)
    .map(|(_, name)| name.to_string())
    .collect()
}

/// One loud line per server whose TLS is off.
fn tls_warnings(imap: TlsMode, smtp: TlsMode) -> Vec<String> {
    [("IMAP", imap), ("SMTP", smtp)]
        .into_iter()
        .filter(|(_, tls)| *tls == TlsMode::Off)
        .map(|(what, _)| {
            format!(
                "{what} TLS is off: your password and mail travel in clear text. Use required or opportunistic."
            )
        })
        .collect()
}

struct EndpointParams {
    host: String,
    port: u16,
    tls: TlsMode,
    username: String,
    password: Secret<String>,
}

async fn resolve_params(
    call: &Call,
    req: &AccountValidateRequest,
) -> Result<(EndpointParams, EndpointParams), OpError> {
    if let Some(ref account_name) = req.account {
        resolve_from_account(call, account_name, req).await
    } else {
        resolve_from_inline(req)
    }
}

async fn resolve_from_account(
    call: &Call,
    account_name: &str,
    req: &AccountValidateRequest,
) -> Result<(EndpointParams, EndpointParams), OpError> {
    let config_path = call.ctx.paths.config_file();
    let (_, config) = load_text_or_empty(&config_path)?;
    let account = config
        .accounts
        .iter()
        .find(|a| {
            a.name.eq_ignore_ascii_case(account_name)
                || a.address.eq_ignore_ascii_case(account_name)
        })
        .ok_or_else(|| OpError::not_found(format!("account '{account_name}' not found")))?;

    let store = open_secret_store(&config, &call.ctx.paths, &call.ctx.op_ids);

    let passwords = AccountPasswords::read(store.as_ref(), &account.address)?
        .with_typed(req.password.clone(), req.smtp_password.clone());
    let missing = |message: &str| OpError::new(ErrorCode::Auth, ErrorClass::Permanent, message);
    let imap_pass = (passwords.for_imap().cloned())
        .ok_or_else(|| missing("IMAP password not found in secret store"))?;
    let smtp_pass = passwords.for_smtp().cloned().ok_or_else(|| {
        missing("SMTP password not found in secret store").with_hint(SMTP_PASSWORD_HINT)
    })?;

    let imap = EndpointParams {
        host: account.imap_host.clone().unwrap_or_default(),
        port: account.imap_port(),
        tls: account.imap_tls(),
        username: account.imap_user().to_string(),
        password: imap_pass,
    };

    let smtp = EndpointParams {
        host: account.smtp_host.clone().unwrap_or_default(),
        port: account.smtp_port(),
        tls: account.smtp_tls(),
        username: account.smtp_user().to_string(),
        password: smtp_pass,
    };

    Ok((imap, smtp))
}

fn resolve_from_inline(
    req: &AccountValidateRequest,
) -> Result<(EndpointParams, EndpointParams), OpError> {
    let imap_host = req
        .imap_host
        .clone()
        .ok_or_else(|| OpError::invalid_input("missing imap_host"))?;
    let imap_user = req
        .username
        .clone()
        .ok_or_else(|| OpError::invalid_input("missing username"))?;
    let imap_pass = req
        .password
        .clone()
        .ok_or_else(|| OpError::invalid_input("missing password"))?;

    let smtp_host = req
        .smtp_host
        .clone()
        .ok_or_else(|| OpError::invalid_input("missing smtp_host"))?;
    let smtp_user = req
        .smtp_username
        .clone()
        .unwrap_or_else(|| imap_user.clone());
    let smtp_pass = req
        .smtp_password
        .clone()
        .unwrap_or_else(|| imap_pass.clone());

    let imap = EndpointParams {
        host: imap_host,
        port: req.imap_port.unwrap_or(993),
        tls: req.imap_tls.unwrap_or(TlsMode::Required),
        username: imap_user,
        password: imap_pass,
    };

    let smtp = EndpointParams {
        host: smtp_host,
        port: req.smtp_port.unwrap_or(465),
        tls: req.smtp_tls.unwrap_or(TlsMode::Required),
        username: smtp_user,
        password: smtp_pass,
    };

    Ok((imap, smtp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::imap_smtp::client::ImapCapabilities;

    #[test]
    fn capabilities_are_named_in_a_fixed_order_and_only_when_present() {
        let all = ImapCapabilities {
            move_support: true,
            uidplus_support: true,
            idle_support: true,
            starttls_support: true,
        };
        assert_eq!(capability_names(&all), ["MOVE", "UIDPLUS", "IDLE"]);
        let only_idle = ImapCapabilities {
            idle_support: true,
            ..Default::default()
        };
        assert_eq!(capability_names(&only_idle), ["IDLE"]);
    }

    #[test]
    fn each_server_without_tls_gets_its_own_warning() {
        assert!(tls_warnings(TlsMode::Required, TlsMode::Opportunistic).is_empty());
        let both = tls_warnings(TlsMode::Off, TlsMode::Off);
        assert_eq!(both.len(), 2);
        assert!(both[0].starts_with("IMAP TLS is off: your password and mail travel in clear"));
        assert!(both[1].starts_with("SMTP TLS is off"));
    }
}
