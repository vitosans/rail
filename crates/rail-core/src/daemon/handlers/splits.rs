//! Local split operations. Config edits use byte CAS; routing uses the existing writer.

use std::collections::HashSet;
use std::sync::Arc;

use crate::config::splits::{SplitConfigError, SplitEdit};
use crate::config::{self, Config};
use crate::daemon::context::DaemonContext;
use crate::daemon::registry::Call;
use crate::daemon::splits_runtime::{apply_state, feature_state, public_status, read_config};
use crate::ops::splits::*;
use crate::ops::{ErrorCode, OpError};
use crate::splits::{ConfigRevision, ThreadRef};
use crate::store::Store;
use crate::store::splits::{self as repository, SplitWrite, SplitWriteOutcome};

mod teach_bulk;
pub(super) use teach_bulk::{teach_bulk_apply, teach_bulk_read, teach_bulk_undo};

pub(super) async fn list(
    call: Call,
    request: SplitListRequest,
) -> Result<SplitListResponse, OpError> {
    call.ctx.splits.subscribe(&call.caller);
    let result = list_snapshot(&call.ctx, request.clone()).await;
    // A save can supersede this read between config loading and the SQLite snapshot.
    // Refresh once. A second conflict remains visible, and edits never enter this retry.
    if result.as_ref().is_err_and(snapshot_conflict) {
        drop(call.ctx.splits.editing.lock().await);
        return list_snapshot(&call.ctx, request).await;
    }
    result
}

fn snapshot_conflict(error: &OpError) -> bool {
    error.code == ErrorCode::InvalidInput
        && error
            .detail
            .as_ref()
            .is_some_and(|detail| detail.get() == "conflict")
}

async fn list_snapshot(
    ctx: &DaemonContext,
    request: SplitListRequest,
) -> Result<SplitListResponse, OpError> {
    // A competing reconcile owns the update. The matching revisions below decide
    // whether we can already answer with a complete snapshot.
    if let Err(error) = ctx.splits.reconcile(ctx).await
        && !snapshot_conflict(&error)
    {
        return Err(error);
    }
    let (config, revision) = read_config(ctx).await?;
    let now = ctx.splits.now();
    let pause = ctx.splits.pause_reason().await;
    let inactive = ctx.splits.inactive_reason(ctx, &config).await?;
    if !config.split_inboxes.enabled || inactive.is_some() {
        return inactive_list(ctx, config, revision, request, inactive).await;
    }
    let hosted_accounts = ctx.splits.hosted_accounts();
    read(ctx, move |store| {
        let tx = store
            .conn()
            .unchecked_transaction()
            .map_err(crate::store::StoreError::from)?;
        let configured = configured_ids(store, &config)?;
        let accounts = checked_scope(request.accounts, configured)?;
        let state = repository::dispatch_status(&tx, now)?;
        if state.runtime.revision != revision {
            return Err(conflict());
        }
        let counts = repository::view::counts(&tx, &accounts)?;
        let service_status = public_status(&state, pause);
        Ok(SplitListResponse {
            hosted_accounts,
            revision,
            view_revision: state.runtime.view_revision,
            rules_revision: state.runtime.rules_revision,
            feature_state: feature_state(&state, &service_status),
            definitions: config.split_inboxes.splits,
            counts,
            service_status,
        })
    })
    .await
}

async fn inactive_list(
    ctx: &DaemonContext,
    config: Config,
    revision: ConfigRevision,
    request: SplitListRequest,
    reason: Option<SplitPauseReason>,
) -> Result<SplitListResponse, OpError> {
    let empty = config.accounts.is_empty() || request.accounts.as_deref() == Some(&[]);
    if let Some(ids) = request.accounts.filter(|ids| !ids.is_empty()) {
        validate_inactive_scope(ctx, &config, ids).await?;
    }
    let split = config.split_inboxes;
    let feature_state = match (split.enabled, reason) {
        (false, _) => SplitFeatureState::Disabled,
        (true, Some(SplitPauseReason::SetupRequired)) => SplitFeatureState::SetupRequired,
        _ => SplitFeatureState::Paused,
    };
    Ok(SplitListResponse {
        revision,
        view_revision: Default::default(),
        rules_revision: Default::default(),
        feature_state,
        hosted_accounts: Vec::new(),
        counts: SplitCounts {
            unsorted: empty.then_some(0),
            splits: split
                .splits
                .iter()
                .map(|s| (s.id, empty.then_some(0)))
                .collect(),
        },
        definitions: split.splits,
        service_status: SplitServiceStatus {
            pause_reason: reason,
            model: crate::config::splits::DEFAULT_MODEL.to_owned(),
            pending_count: 0,
            error_count: 0,
            requests_started_today: 0,
            daily_request_limit: split.daily_request_limit,
            next_retry_at: None,
            budget_reset_at: 0,
        },
    })
}

async fn validate_inactive_scope(
    ctx: &DaemonContext,
    config: &Config,
    requested: Vec<i64>,
) -> Result<(), OpError> {
    let addresses: Vec<_> = config
        .accounts
        .iter()
        .map(|a| a.address.to_ascii_lowercase())
        .collect();
    let db = ctx.paths.db_file();
    ctx.blocking(move || {
        let exists = db
            .try_exists()
            .map_err(|e| OpError::io(ErrorCode::Store, "checking the mail store", &e))?;
        let ids = if exists && !addresses.is_empty() {
            Store::open_reader(&db)?
                .account_ids(&addresses)?
                .into_iter()
                .flatten()
                .collect()
        } else {
            Vec::new()
        };
        checked_scope(Some(requested), ids).map(|_| ())
    })
    .await
}

pub(super) async fn enable(
    call: Call,
    request: SplitEnableRequest,
) -> Result<SplitEnableResponse, OpError> {
    if request.enabled {
        let (_, revision) = read_config(&call.ctx).await?;
        if revision != request.expected_revision {
            return Err(conflict());
        }
        return Ok(SplitEnableResponse {
            revision,
            state: SplitApplyState::SetupRequired,
        });
    }
    let revision = call
        .ctx
        .write_locked(move |ctx| {
            let (text, _) = config::load_text_or_empty(&ctx.paths.config_file())?;
            let revision = ConfigRevision::from_bytes(text.as_bytes());
            if revision != request.expected_revision {
                return Err(conflict());
            }
            // Revoke even when already disabled, including a retry after a partial write.
            ctx.split_sessions.invalidate_consent();
            let revoked = crate::splits::hosted_consent::revoke(&ctx.paths)
                .map_err(|error| OpError::io(ErrorCode::Store, "revoking hosted consent", &error));
            let disabled = config::splits::commit(
                &ctx.paths.config_file(),
                &revision,
                &SplitEdit::SetEnabled(false),
            )
            .map_err(config_error);
            revoked.and(disabled)
        })
        .await?;
    Ok(SplitEnableResponse {
        revision,
        state: mutation_state(&call.ctx).await,
    })
}

pub(super) async fn put(call: Call, request: SplitPutRequest) -> Result<SplitPutResponse, OpError> {
    let definition = request.definition.clone();
    let revision = edit(
        &call.ctx,
        request.expected_revision,
        SplitEdit::Put {
            create: request.create,
            definition: request.definition,
        },
    )
    .await?;
    Ok(SplitPutResponse {
        revision,
        definition,
        state: mutation_state(&call.ctx).await,
    })
}

pub(super) async fn delete(
    call: Call,
    request: SplitDeleteRequest,
) -> Result<SplitDeleteResponse, OpError> {
    let revision = edit(
        &call.ctx,
        request.expected_revision,
        SplitEdit::Delete(request.split_id),
    )
    .await?;
    Ok(SplitDeleteResponse {
        revision,
        state: mutation_state(&call.ctx).await,
    })
}

pub(super) async fn reorder(
    call: Call,
    request: SplitReorderRequest,
) -> Result<SplitReorderResponse, OpError> {
    let revision = edit(
        &call.ctx,
        request.expected_revision,
        SplitEdit::Reorder(request.split_ids),
    )
    .await?;
    Ok(SplitReorderResponse {
        revision,
        state: mutation_state(&call.ctx).await,
    })
}

async fn edit(
    ctx: &Arc<DaemonContext>,
    expected: ConfigRevision,
    change: SplitEdit,
) -> Result<ConfigRevision, OpError> {
    ctx.write_locked(move |ctx| {
        config::splits::commit(&ctx.paths.config_file(), &expected, &change).map_err(config_error)
    })
    .await
}

pub(super) async fn route(
    call: Call,
    request: SplitRouteRequest,
) -> Result<SplitRouteResponse, OpError> {
    let (_edit, config, _) = active_config(&call.ctx).await?;
    validate_threads(&call.ctx, config, request.threads.clone()).await?;
    match write(&call.ctx, SplitWrite::Route { request }).await? {
        SplitWriteOutcome::Routed(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

pub(super) async fn preview(
    call: Call,
    request: SplitRoutePreviewRequest,
) -> Result<SplitRoutePreviewResponse, OpError> {
    let (_edit, config, _) = active_config(&call.ctx).await?;
    validate_threads(&call.ctx, config, request.threads.clone()).await?;
    read(&call.ctx, move |store| {
        repository::preview_route(store.conn(), &request).map_err(OpError::from)
    })
    .await
}

pub(super) async fn rules_list(
    call: Call,
    request: SplitRulesListRequest,
) -> Result<SplitRulesListResponse, OpError> {
    let (_edit, config, _) = active_config(&call.ctx).await?;
    validate_threads(&call.ctx, config, vec![request.thread.clone()]).await?;
    read(&call.ctx, move |store| {
        repository::rules_list_with_versions(
            store.conn(),
            &request.thread,
            request.include_question_versions,
        )
        .map_err(OpError::from)
    })
    .await
}

async fn active_config(
    ctx: &DaemonContext,
) -> Result<(tokio::sync::MutexGuard<'_, ()>, Config, ConfigRevision), OpError> {
    ctx.splits.reconcile(ctx).await?;
    let edit = ctx.splits.editing.lock().await;
    let (config, revision) = read_config(ctx).await?;
    if !config.split_inboxes.enabled || ctx.splits.inactive_reason(ctx, &config).await?.is_some() {
        return Err(repository::SplitStoreError::NotReady.into());
    }
    Ok((edit, config, revision))
}

/// Keep public configuration edits serialized with the selected read or write.
/// The store checks the exact conversation and rebuild again in its transaction.
async fn lock_teach<'a>(
    ctx: &'a Arc<DaemonContext>,
    revision: &ConfigRevision,
    threads: &[&ThreadRef],
) -> Result<
    (
        tokio::sync::MutexGuard<'a, ()>,
        tokio::sync::MutexGuard<'a, ()>,
    ),
    OpError,
> {
    let (edit, config, current) = active_config(ctx).await?;
    if &current != revision {
        return Err(conflict());
    }
    let splits = &config.split_inboxes;
    if !threads.iter().all(|thread| {
        splits
            .accounts
            .iter()
            .any(|address| address.eq_ignore_ascii_case(&thread.account_address))
    }) {
        return Err(
            OpError::not_found("account does not participate in split inboxes")
                .with_detail("not_found"),
        );
    }
    Ok((edit, ctx.splits.teach_permit(revision).await?))
}

pub(super) async fn teach_read(
    call: Call,
    request: SplitTeachReadRequest,
) -> Result<SplitTeachReadResponse, OpError> {
    let _edit = lock_teach(&call.ctx, &request.expected_revision, &[&request.thread]).await?;
    read(&call.ctx, move |store| {
        repository::teach_read(store.conn(), &request).map_err(OpError::from)
    })
    .await
}

pub(super) async fn teach_apply(
    call: Call,
    request: SplitTeachApplyRequest,
) -> Result<SplitRouteResponse, OpError> {
    match teach_write(call.ctx, SplitWrite::TeachApply { request }).await? {
        SplitWriteOutcome::Routed(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

pub(super) async fn teach_feedback(
    call: Call,
    request: SplitTeachFeedbackRequest,
) -> Result<SplitRouteResponse, OpError> {
    let admission = {
        let _permit = lock_teach(&call.ctx, &request.expected_revision, &[&request.thread]).await?;
        let check = request.clone();
        read(&call.ctx, move |store| {
            repository::prepare_feedback(store.conn(), &check).map_err(OpError::from)
        })
        .await?
    };
    match teach_write(
        call.ctx,
        SplitWrite::TeachFeedback {
            request,
            admission: Box::new(admission),
        },
    )
    .await?
    {
        SplitWriteOutcome::Routed(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

pub(super) async fn teach_undo(
    call: Call,
    request: SplitTeachUndoRequest,
) -> Result<SplitUndoResponse, OpError> {
    match teach_write(call.ctx, SplitWrite::TeachUndo { request }).await? {
        SplitWriteOutcome::Undone(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

async fn teach_write(
    ctx: Arc<DaemonContext>,
    command: SplitWrite,
) -> Result<SplitWriteOutcome, OpError> {
    // The single writer can commit an enqueued command after its RPC disconnects.
    // Keep both the config edit and actor suspension serialized through that commit.
    tokio::spawn(async move {
        let (revision, threads) = teach_write_targets(&command)?;
        let _guards = lock_teach(&ctx, revision, &threads).await?;
        #[cfg(test)]
        ctx.splits.before_teach_write.pass().await;
        write(&ctx, command).await
    })
    .await
    .map_err(|_| OpError::internal("selected correction task stopped"))?
}

fn teach_write_targets(
    command: &SplitWrite,
) -> Result<(&ConfigRevision, Vec<&ThreadRef>), OpError> {
    match command {
        SplitWrite::TeachApply { request } => {
            Ok((&request.expected_revision, vec![&request.thread]))
        }
        SplitWrite::TeachFeedback { request, .. } => {
            Ok((&request.expected_revision, vec![&request.thread]))
        }
        SplitWrite::TeachUndo { request } => {
            Ok((&request.expected_revision, vec![&request.thread]))
        }
        SplitWrite::TeachBulkApply { request, .. } => Ok((
            &request.expected_revision,
            request.items.iter().map(|item| &item.thread).collect(),
        )),
        SplitWrite::TeachBulkUndo { request, .. } => {
            Ok((&request.expected_revision, request.threads.iter().collect()))
        }
        _ => Err(unexpected()),
    }
}

pub(super) async fn reset(
    call: Call,
    request: SplitRulesResetRequest,
) -> Result<SplitRulesResetResponse, OpError> {
    let (_edit, config, _) = active_config(&call.ctx).await?;
    validate_threads(&call.ctx, config, vec![request.thread.clone()]).await?;
    match write(&call.ctx, SplitWrite::Reset { request }).await? {
        SplitWriteOutcome::Reset(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

pub(super) async fn undo(
    call: Call,
    request: SplitUndoRequest,
) -> Result<SplitUndoResponse, OpError> {
    let (_edit, ..) = active_config(&call.ctx).await?;
    match write(
        &call.ctx,
        SplitWrite::Undo {
            token: request.undo_token,
        },
    )
    .await?
    {
        SplitWriteOutcome::Undone(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

pub(super) async fn retry(
    call: Call,
    request: SplitRetryRequest,
) -> Result<SplitRetryResponse, OpError> {
    let (_edit, config, _) = active_config(&call.ctx).await?;
    validate_threads(
        &call.ctx,
        config,
        request.thread.clone().into_iter().collect(),
    )
    .await?;
    let result = write(
        &call.ctx,
        SplitWrite::Retry {
            thread: request.thread,
        },
    )
    .await?;
    let SplitWriteOutcome::Retried(queued) = result else {
        return Err(unexpected());
    };
    let now = call.ctx.splits.now();
    let local = call.ctx.splits.pause_reason().await;
    let paused_reason = read(&call.ctx, move |store| {
        Ok(public_status(&repository::dispatch_status(store.conn(), now)?, local).pause_reason)
    })
    .await?;
    Ok(SplitRetryResponse {
        queued,
        paused_reason,
    })
}

async fn write(ctx: &DaemonContext, command: SplitWrite) -> Result<SplitWriteOutcome, OpError> {
    let writer = ctx.sync.writer(ctx).await?;
    let notifies_on_commit = command.notifies_on_commit();
    let result = writer.split_at(command, ctx.splits.now()).await?;
    if !notifies_on_commit {
        if let Err(error) = ctx.splits.wake().await {
            tracing::warn!(code = ?error.code, "split edit committed but the scheduler could not wake");
        }
        ctx.splits.publish(ctx.paths.db_file()).await;
    }
    Ok(result)
}

async fn validate_threads(
    ctx: &DaemonContext,
    config: Config,
    threads: Vec<ThreadRef>,
) -> Result<(), OpError> {
    read(ctx, move |store| {
        let ids: HashSet<_> = configured_ids(store, &config)?.into_iter().collect();
        if threads
            .iter()
            .any(|thread| !ids.contains(&thread.account_id))
        {
            return Err(
                OpError::not_found("split account is not configured").with_detail("not_found")
            );
        }
        Ok(())
    })
    .await
}

fn configured_ids(store: &Store, config: &Config) -> Result<Vec<i64>, OpError> {
    let addresses: Vec<_> = config
        .accounts
        .iter()
        .map(|account| account.address.to_ascii_lowercase())
        .collect();
    store
        .account_ids(&addresses)?
        .into_iter()
        .map(|id| {
            id.ok_or_else(|| {
                OpError::new(
                    ErrorCode::Store,
                    crate::error::ErrorClass::Transient,
                    "split accounts are reconciling",
                )
                .with_detail("storage_failed")
            })
        })
        .collect()
}

fn checked_scope(requested: Option<Vec<i64>>, configured: Vec<i64>) -> Result<Vec<i64>, OpError> {
    let Some(mut requested) = requested else {
        return Ok(configured);
    };
    if requested.iter().any(|id| !configured.contains(id)) {
        return Err(OpError::not_found("split account is not configured").with_detail("not_found"));
    }
    requested.sort_unstable();
    requested.dedup();
    Ok(requested)
}

async fn read<T: Send + 'static>(
    ctx: &DaemonContext,
    work: impl FnOnce(&Store) -> Result<T, OpError> + Send + 'static,
) -> Result<T, OpError> {
    let db = ctx.paths.db_file();
    ctx.blocking(move || {
        let store = Store::open_reader(&db)?;
        work(&store)
    })
    .await
}

pub(crate) async fn mutation_state(ctx: &DaemonContext) -> SplitApplyState {
    let now = ctx.splits.now();
    let pause = ctx.splits.pause_reason().await;
    let Ok((config, revision)) = read_config(ctx).await else {
        return SplitApplyState::SavedPendingReconcile;
    };
    if pause == Some(SplitPauseReason::StorageFailed) {
        return SplitApplyState::SavedPendingReconcile;
    }
    if !config.split_inboxes.enabled {
        return SplitApplyState::Applied;
    }
    match ctx.splits.inactive_reason(ctx, &config).await {
        Ok(None) => {}
        Ok(Some(SplitPauseReason::SetupRequired)) => return SplitApplyState::SetupRequired,
        Ok(Some(_)) => return SplitApplyState::RepairRequired,
        Err(_) => return SplitApplyState::SavedPendingReconcile,
    }
    read(ctx, move |store| {
        let state = repository::dispatch_status(store.conn(), now)?;
        if state.runtime.revision != revision {
            return Ok(SplitApplyState::SavedPendingReconcile);
        }
        Ok(apply_state(&state, pause))
    })
    .await
    .unwrap_or(SplitApplyState::SavedPendingReconcile)
}

pub(crate) fn config_error(error: SplitConfigError) -> OpError {
    let class = error.class();
    let detail = match error {
        SplitConfigError::Conflict => "conflict",
        SplitConfigError::NotFound => "not_found",
        SplitConfigError::Activation(_) => "setup_required",
        SplitConfigError::Invalid(_) | SplitConfigError::Parse { .. } => "invalid_definition",
        SplitConfigError::Io(_) => "storage_failed",
    };
    OpError::new(
        ErrorCode::InvalidInput,
        class,
        "split configuration could not be applied",
    )
    .with_detail(detail)
}

fn conflict() -> OpError {
    OpError::invalid_input("split configuration changed; reload before editing")
        .with_detail("conflict")
}

fn unexpected() -> OpError {
    OpError::internal("unexpected split writer response")
}
