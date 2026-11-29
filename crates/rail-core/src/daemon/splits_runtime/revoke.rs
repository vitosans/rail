//! Remove both halves of the account grant, even if the other one is missing.

use super::{DaemonContext, ErrorCode, OpError, SplitWrite};
use crate::paths::Paths;
use crate::splits::hosted_consent;
use crate::store::StoreError;

fn grants_present(paths: &Paths) -> Result<bool, OpError> {
    let Some(store) = super::activation::split_reader(&paths.db_file())? else {
        return Ok(false);
    };
    store
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM split_accounts)
             OR EXISTS(SELECT 1 FROM split_runtime WHERE enabled=1)",
            [],
            |r| r.get(0),
        )
        .map_err(StoreError::from)
        .map_err(OpError::from)
}

struct Revocation {
    receipt: Result<(), OpError>,
    has_rows: bool,
}

fn begin(paths: &Paths) -> Result<Revocation, OpError> {
    let receipt = hosted_consent::revoke(paths)
        .map_err(|error| OpError::io(ErrorCode::Store, "revoking hosted consent", &error));
    Ok(Revocation {
        receipt,
        has_rows: grants_present(paths)?,
    })
}

async fn finish(ctx: &DaemonContext, removal: Revocation) -> Result<(), OpError> {
    if removal.has_rows {
        ctx.sync
            .writer(ctx)
            .await?
            .split_at(SplitWrite::RevokeConsent, ctx.splits.now())
            .await?;
    }
    removal.receipt
}

pub(in crate::daemon) async fn revoke(ctx: &DaemonContext) -> Result<(), OpError> {
    let paths = ctx.paths.clone();
    let removal = ctx.blocking(move || begin(&paths)).await?;
    finish(ctx, removal).await
}

/// The blocking configuration transaction keeps actor admission closed through both removals.
pub(in crate::daemon) fn revoke_locked(ctx: &DaemonContext) -> Result<(), OpError> {
    let result = begin(&ctx.paths)
        .and_then(|removal| tokio::runtime::Handle::current().block_on(finish(ctx, removal)));
    if result.is_err() {
        ctx.splits
            .disabled_checked
            .store(false, std::sync::atomic::Ordering::Release);
        ctx.splits.request_check();
    }
    result
}
