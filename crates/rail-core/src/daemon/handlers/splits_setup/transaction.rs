//! Commit the grant, settings and staged key around the config file's atomic rename.
use std::io;

use super::{Approval, Config, ConfigRevision, Credential, OpError, SetupSettings, SplitEdit};
use super::{
    config_error, conflict, hosted_consent, report_cleanup, require_key, splits, storage_failed,
};
use crate::auth::jev_key::{cleanup_key_if_unreferenced, open_jev_key_store};
use crate::config::load_text_or_empty;
use crate::config::lock::lock_config;
use crate::paths::Paths;
use crate::splits::SplitSetupRecord;

pub(super) fn save_config(
    paths: &Paths,
    credential: &Credential,
    expected: &ConfigRevision,
    settings: SetupSettings,
    approval: &Approval,
) -> Result<ConfigRevision, OpError> {
    let path = paths.config_file();
    let (text, config) = load_text_or_empty(&path)?;
    settle(paths, &config)?;
    let record = match credential {
        Credential::Staged(pending) => pending.setup_record().clone(),
        Credential::Reused(record) if config.split_inboxes.setup.as_ref() == Some(record) => {
            SplitSetupRecord {
                consent_version: hosted_consent::PAYLOAD_VERSION,
                ..record.clone()
            }
        }
        Credential::Reused(_) => return Err(conflict()),
    };
    require_key(&config, paths, &record)?;
    let approval = settings.enable.then_some(approval);
    let edit = SplitEdit::Setup {
        record: record.clone(),
        settings,
    };
    let candidate = splits::edit(&text, &path, expected, &edit).map_err(config_error)?;
    let target = ConfigRevision::from_bytes(candidate.as_bytes());
    hosted_consent::prepare(
        paths,
        approval,
        config.split_inboxes.setup.as_ref(),
        &record,
        expected,
        &target,
    )
    .map_err(|_| storage_failed())?;
    let commit = splits::commit(&path, expected, &edit);
    // A directory sync may fail after rename. The bytes on disk decide which key to retain.
    if settle(paths, &config).is_err() {
        tracing::warn!("split setup receipt needs recovery");
    }
    commit
        .or_else(|error| {
            if load_text_or_empty(&path)
                .is_ok_and(|(text, _)| ConfigRevision::from_bytes(text.as_bytes()) == target)
            {
                Ok(target)
            } else {
                Err(error)
            }
        })
        .map_err(config_error)
}

fn settle(paths: &Paths, config: &Config) -> Result<(), OpError> {
    hosted_consent::settle(paths, |record| {
        let store = open_jev_key_store(record.credential_backend, config, paths);
        cleanup_key_if_unreferenced(store.as_ref(), record.credential_ref, &paths.config_file())
            .map_err(|warning| {
                report_cleanup(Some(warning));
                io::Error::other("split credential cleanup is pending")
            })
    })
    .map_err(|_| storage_failed())
}

/// A normal disabled profile has no receipt. Take the config lock only for recovery.
pub(in crate::daemon) fn recover(paths: &Paths) -> Result<(), OpError> {
    if hosted_consent::has_pending(paths).map_err(|_| storage_failed())? {
        let path = paths.config_file();
        let _lock = lock_config(&path).map_err(|_| storage_failed())?;
        let (_, config) = load_text_or_empty(&path)?;
        settle(paths, &config)?;
    }
    Ok(())
}
