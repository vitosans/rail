use super::*;

/// Check the entire group before reading subjects or preparing training evidence.
/// Capture the control epoch under the permit. Slow reads run without either lock.
async fn admit_selection<'a>(
    ctx: &Arc<DaemonContext>,
    revision: &ConfigRevision,
    threads: impl ExactSizeIterator<Item = &'a ThreadRef>,
) -> Result<u64, OpError> {
    if !(2..=MAX_TEACH_BULK_THREADS).contains(&threads.len()) {
        return Err(OpError::invalid_input(format!(
            "select between 2 and {MAX_TEACH_BULK_THREADS} conversations"
        )));
    }
    let threads: Vec<_> = threads.collect();
    let mut seen = HashSet::with_capacity(threads.len());
    if threads.iter().any(|thread| !seen.insert(thread.thread_id)) {
        return Err(OpError::invalid_input("a conversation was selected twice"));
    }
    let _permit = lock_teach(ctx, revision, &threads).await?;
    Ok(ctx.splits.control_epoch())
}

pub(in crate::daemon::handlers) async fn teach_bulk_read(
    call: Call,
    request: SplitTeachBulkReadRequest,
) -> Result<SplitTeachBulkReadResponse, OpError> {
    let admitted = admit_selection(
        &call.ctx,
        &request.expected_revision,
        request.threads.iter(),
    )
    .await?;
    let preview = read(&call.ctx, move |store| {
        repository::teach_bulk_read(store.conn(), &request).map_err(OpError::from)
    })
    .await?;
    #[cfg(test)]
    call.ctx.splits.before_bulk_read_return.pass().await;
    let current = admit_selection(
        &call.ctx,
        &preview.revision,
        preview.rows.iter().map(|row| &row.thread),
    )
    .await?;
    if current != admitted {
        return Err(conflict());
    }
    Ok(preview)
}

pub(in crate::daemon::handlers) async fn teach_bulk_apply(
    call: Call,
    request: SplitTeachBulkApplyRequest,
) -> Result<SplitRouteResponse, OpError> {
    admit_selection(
        &call.ctx,
        &request.expected_revision,
        request.items.iter().map(|item| &item.thread),
    )
    .await?;
    let command = read(&call.ctx, move |store| {
        let admission = repository::prepare_bulk_feedback(store.conn(), &request)?;
        Ok(SplitWrite::TeachBulkApply {
            request,
            admission: Box::new(admission),
        })
    })
    .await?;
    match teach_write(call.ctx, command).await? {
        SplitWriteOutcome::Routed(response) => Ok(response),
        _ => Err(unexpected()),
    }
}

pub(in crate::daemon::handlers) async fn teach_bulk_undo(
    call: Call,
    request: SplitTeachBulkUndoRequest,
) -> Result<SplitUndoResponse, OpError> {
    admit_selection(
        &call.ctx,
        &request.expected_revision,
        request.threads.iter(),
    )
    .await?;
    let command = read(&call.ctx, move |store| {
        let admission = repository::prepare_bulk_undo(store.conn(), &request)?;
        Ok(SplitWrite::TeachBulkUndo {
            request,
            admission: Box::new(admission),
        })
    })
    .await?;
    match teach_write(call.ctx, command).await? {
        SplitWriteOutcome::Undone(response) => Ok(response),
        _ => Err(unexpected()),
    }
}
