//! The `rail doctor` checks over config, store, secrets and accounts. The daemon runs them for
//! the `status` operation; the binary renders the report. Never panics on a broken setup and
//! never reads a token value beyond whether it exists.

use crate::auth::{ItemIdCache, SecretStore, open_secret_store};
use crate::config::{self, AccountKind, Config, Layout, SecretsBackend};
use crate::ops::{AccountStatus, DoctorReport, OpError, Untrusted};
use crate::paths::Paths;
use crate::store::{AccountRow, Store};

/// Collect the report. Opening the store creates it if absent, so a first run leaves an empty
/// database behind. With the 1Password backend the probe runs `op whoami`.
pub fn gather(paths: &Paths, ids: &ItemIdCache) -> DoctorReport {
    let (loaded, config_error) = match config::load(&paths.config_file()) {
        Ok(config) => (Some(config), None),
        Err(e) => (None, Some(OpError::from(e))),
    };
    let fallback = Config::default();
    let config = loaded.as_ref().unwrap_or(&fallback);
    let backend = config.general.secrets;
    let secrets = open_secret_store(config, paths, ids);
    let mut report = DoctorReport {
        config_path: paths.config_file(),
        config_accounts: loaded.as_ref().map(|c| c.accounts.len()),
        config_error,
        db_path: paths.db_file(),
        db_size_bytes: None,
        schema_version: None,
        store_error: None,
        secrets_backend: secrets.backend_name().to_string(),
        secrets_file: matches!(backend, SecretsBackend::File).then(|| paths.secrets_file()),
        secrets_error: None,
        secrets_checked: false,
        accounts: Vec::new(),
        layout_note: None,
        label_note: None,
        theme: config.general.theme.clone(),
    };
    report.layout_note = match config.general.layout {
        Layout::Auto => None,
        Layout::Split => Some(layout_note("split")),
        Layout::Stack => Some(layout_note("stack")),
    };
    report.label_note = label_note(config);
    let rows = check_store(&mut report);
    if let Some(config) = &loaded {
        check_accounts(&mut report, config, secrets.as_ref(), &rows);
        check_secrets(&mut report, secrets.as_ref());
    }
    report
}

fn layout_note(value: &str) -> String {
    format!("general.layout = \"{value}\" acts as \"auto\" in this version of Rail")
}

/// `two accounts share the label "X"` for the first account whose label (its name when unset or
/// blank) another account before it already shows, ignoring case.
fn label_note(config: &Config) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    config.accounts.iter().find_map(|account| {
        let shown = account
            .label
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(&account.name);
        (!seen.insert(shown.to_lowercase()))
            .then(|| format!("two accounts share the label \"{shown}\""))
    })
}

/// Open the store, recording schema version, size and any failure.
fn check_store(report: &mut DoctorReport) -> Vec<AccountRow> {
    let store = match Store::open(&report.db_path) {
        Ok(store) => store,
        Err(e) => {
            report.store_error = Some(e.to_string().into());
            return Vec::new();
        }
    };
    report.db_size_bytes = std::fs::metadata(&report.db_path).ok().map(|m| m.len());
    match store.schema_version() {
        Ok(v) => report.schema_version = Some(v),
        Err(e) => report.store_error = Some(format!("reading schema version: {e}").into()),
    }
    match store.list_accounts() {
        Ok(rows) => rows,
        Err(e) => {
            report
                .store_error
                .get_or_insert_with(|| format!("listing accounts: {e}").into());
            Vec::new()
        }
    }
}

fn check_accounts(
    report: &mut DoctorReport,
    config: &Config,
    secrets: &dyn SecretStore,
    rows: &[AccountRow],
) {
    for account in &config.accounts {
        let (has_tokens, token_error) = match account.kind {
            AccountKind::ImapSmtp => {
                match secrets.has_password(&crate::auth::password_key(&account.address, None)) {
                    Ok(true) => (true, None),
                    Ok(false) => match secrets
                        .has_password(&crate::auth::password_key(&account.address, Some("imap")))
                    {
                        Ok(true) => (true, None),
                        Ok(false) => (false, None),
                        Err(e) => (false, Some(Untrusted::new(e.to_string()))),
                    },
                    Err(e) => (false, Some(Untrusted::new(e.to_string()))),
                }
            }
            _ => match secrets.has_tokens(&account.address) {
                Ok(present) => (present, None),
                Err(e) => (false, Some(Untrusted::new(e.to_string()))),
            },
        };
        if let Some(err) = &token_error {
            report.secrets_error.get_or_insert_with(|| err.clone());
        }
        let last_sync_at = rows
            .iter()
            .find(|r| r.address.eq_ignore_ascii_case(&account.address))
            .and_then(|r| r.last_sync_at);
        report.accounts.push(AccountStatus {
            name: account.name.clone(),
            kind: account.kind,
            address: account.address.clone(),
            has_tokens,
            token_error,
            last_sync_at,
            ai_send: account.ai_send(),
        });
    }
}

/// Probe secret store access once, so a missing Secret Service shows up even with no accounts.
fn check_secrets(report: &mut DoctorReport, secrets: &dyn SecretStore) {
    report.secrets_checked = true;
    if let Err(e) = secrets.probe() {
        report
            .secrets_error
            .get_or_insert_with(|| e.to_string().into());
    }
}

#[cfg(test)]
#[path = "doctor_tests.rs"]
mod tests;
