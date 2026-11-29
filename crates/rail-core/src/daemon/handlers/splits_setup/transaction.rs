//! Commit the grant, settings and staged key around the config file's atomic rename.
use std::io;

use super::{Approval, Config, ConfigRevision, Credential, OpError, SetupSettings, SplitEdit};
use super::{
    config_error, conflict, hosted_consent, report_cleanup, require_key, splits, storage_failed,
};
use crate::auth::jev_key::{cleanup_key_if_unreferenced, open_jev_key_store};
use crate::config::load_text_or_empty;
use crate::config::lock::lock_config;
use crate::daemon::DaemonContext;
use crate::paths::Paths;
use crate::store::splits::SplitWrite;
use crate::sync::writer::WriterHandle;

pub(super) fn save_config(
    ctx: &DaemonContext,
    credential: &Credential,
    expected: &ConfigRevision,
    settings: SetupSettings,
    approval: &Approval,
) -> Result<ConfigRevision, OpError> {
    let paths = &ctx.paths;
    let path = paths.config_file();
    let (text, config) = load_text_or_empty(&path)?;
    let writer = tokio::runtime::Handle::current().block_on(ctx.sync.writer(ctx))?;
    settle(paths, &config, &writer)?;
    let record = match credential {
        Credential::Staged(pending) => pending.setup_record().clone(),
        Credential::Reused(record) if config.split_inboxes.setup.as_ref() == Some(record) => {
            record.clone()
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
        |write| persist(&writer, write),
    )
    .map_err(|_| storage_failed())?;
    let commit = splits::commit(&path, expected, &edit);
    // A directory sync may fail after rename. The bytes on disk decide which key to retain.
    if settle(paths, &config, &writer).is_err() {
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

fn persist(writer: &WriterHandle, write: SplitWrite) -> io::Result<()> {
    writer.split_blocking(write).map_err(io::Error::other)
}

fn settle(paths: &Paths, config: &Config, writer: &WriterHandle) -> Result<(), OpError> {
    hosted_consent::settle(
        paths,
        |write| persist(writer, write),
        |record| {
            let store = open_jev_key_store(record.credential_backend, config, paths);
            cleanup_key_if_unreferenced(store.as_ref(), record.credential_ref, &paths.config_file())
                .map_err(|warning| {
                    report_cleanup(Some(warning));
                    io::Error::other("split credential cleanup is pending")
                })
        },
    )
    .map_err(|_| storage_failed())
}

/// A normal disabled profile has no receipt. Take the config lock only for recovery.
pub(in crate::daemon) async fn recover(ctx: &DaemonContext) -> Result<(), OpError> {
    let paths = ctx.paths.clone();
    let pending = ctx
        .blocking(move || hosted_consent::has_pending(&paths).map_err(|_| storage_failed()))
        .await?;
    if !pending {
        return Ok(());
    }
    let writer = ctx.sync.writer(ctx).await?;
    let paths = ctx.paths.clone();
    ctx.blocking(move || {
        let path = paths.config_file();
        let _lock = lock_config(&path).map_err(|_| storage_failed())?;
        let (_, config) = load_text_or_empty(&path)?;
        settle(&paths, &config, &writer)
    })
    .await
}
