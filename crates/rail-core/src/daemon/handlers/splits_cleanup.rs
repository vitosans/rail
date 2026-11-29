//! Explicit, post-disable removal. Keep the credential reference until the chosen backend
//! confirms deletion so that an interrupted cleanup can be retried.

use super::splits::config_error;
use crate::auth::jev_key::open_jev_key_store;
use crate::config::{self, Config, splits::SplitEdit};
use crate::daemon::registry::Call;
use crate::ops::splits::{SplitCleanupRequest, SplitCleanupResponse};
use crate::ops::{ErrorCode, OpError};
use crate::paths::Paths;
use crate::splits::ConfigRevision;
use crate::splits::hosted_consent;

pub(super) async fn cleanup(
    call: Call,
    request: SplitCleanupRequest,
) -> Result<SplitCleanupResponse, OpError> {
    validate_intent(&request)?;
    let approved = request.clone();
    let paths = call.ctx.paths.clone();
    let open_writer = call
        .ctx
        .blocking(move || preflight(&paths, &approved))
        .await?;
    let writer = if open_writer {
        Some(call.ctx.sync.writer(&call.ctx).await?)
    } else {
        None
    };
    call.ctx
        .write_locked(move |ctx| {
            let config = check_configuration(&ctx.paths, &request.expected_revision)?;
            if request.delete_data && writer.is_none() && database_exists(&ctx.paths)? {
                return Err(config_error(config::splits::SplitConfigError::Conflict));
            }
            ctx.split_sessions.invalidate_consent();
            hosted_consent::revoke(&ctx.paths)
                .map_err(|e| OpError::io(ErrorCode::Config, "revoking hosted consent", &e))?;
            if let Some(writer) = writer {
                writer.remove_split_storage_blocking()?;
            }
            if request.delete_key {
                delete_key(&ctx.paths, &config)?;
            }
            let change = SplitEdit::Cleanup {
                delete_key: request.delete_key,
                delete_data: request.delete_data,
            };
            let revision = config::splits::commit(
                &ctx.paths.config_file(),
                &request.expected_revision,
                &change,
            )
            .map_err(config_error)?;
            Ok(SplitCleanupResponse { revision })
        })
        .await
}

fn preflight(paths: &Paths, request: &SplitCleanupRequest) -> Result<bool, OpError> {
    check_configuration(paths, &request.expected_revision)?;
    if !hosted_consent::take_cleanup(paths, request)
        .map_err(|e| OpError::io(ErrorCode::Config, "reading cleanup confirmation", &e))?
    {
        return Err(OpError::invalid_input(
            "confirm the selected cleanup in Rail",
        ));
    }
    Ok(request.delete_data && database_exists(paths)?)
}

fn database_exists(paths: &Paths) -> Result<bool, OpError> {
    paths
        .db_file()
        .try_exists()
        .map_err(|e| OpError::io(ErrorCode::Store, "checking for stored split data", &e))
}

fn validate_intent(request: &SplitCleanupRequest) -> Result<(), OpError> {
    if request.confirm && (request.delete_key || request.delete_data) {
        Ok(())
    } else {
        Err(OpError::invalid_input(
            "select and confirm the split items to delete",
        ))
    }
}

fn check_configuration(paths: &Paths, expected: &ConfigRevision) -> Result<Config, OpError> {
    let (text, config) = config::load_text_or_empty(&paths.config_file())?;
    if ConfigRevision::from_bytes(text.as_bytes()) != *expected {
        return Err(config_error(config::splits::SplitConfigError::Conflict));
    }
    if config.split_inboxes.enabled {
        return Err(OpError::invalid_input(
            "disable hosted sorting before cleanup",
        ));
    }
    Ok(config)
}

fn delete_key(paths: &Paths, config: &Config) -> Result<(), OpError> {
    if let Some(record) = &config.split_inboxes.setup {
        let store = open_jev_key_store(record.credential_backend, config, paths);
        store.delete(&record.credential_ref)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "splits_cleanup_tests.rs"]
mod tests;
