//! Local preferences for a previously configured, disabled split inbox.

use super::{
    Arc, Call, ConfigRevision, Credential, DaemonContext, OpError, SetupSettings, SplitApplyState,
    SplitEdit, SplitSetupCommitRequest, SplitSetupCommitResponse, Work, active, clean_credential,
    conflict, discard_approval, expired, hosted_consent, lock, report_cleanup, splits,
    storage_failed,
};

pub(super) async fn try_commit(
    call: &Call,
    request: &SplitSetupCommitRequest,
) -> Result<Option<SplitSetupCommitResponse>, OpError> {
    let Some((work, staged)) = take_session(call, request)? else {
        return Ok(None);
    };
    let ctx = call.ctx.clone();
    let request = request.clone();
    tokio::spawn(async move {
        let _work = work;
        #[cfg(any(test, feature = "test-gates"))]
        ctx.save_gate.pass().await;
        let id = request.session_id;
        let result = ctx.write_locked(move |ctx| persist(ctx, request)).await;
        report_cleanup(clean_credential(&ctx, staged).await);
        let discarded = discard_approval(&ctx, id).await;
        let revision = result?;
        discarded?;
        Ok(Some(SplitSetupCommitResponse {
            revision,
            state: SplitApplyState::Applied,
        }))
    })
    .await
    .map_err(|_| storage_failed())?
}

fn take_session(
    call: &Call,
    request: &SplitSetupCommitRequest,
) -> Result<Option<(Work, Option<Credential>)>, OpError> {
    let sessions = &call.ctx.split_sessions;
    let mut rows = lock(&sessions.rows);
    sessions.accepting()?;
    let session = rows
        .get_mut(&request.session_id)
        .filter(|s| active(s, &call.caller))
        .ok_or_else(expired)?;
    if !session.offline_settings {
        return Ok(None);
    }
    if session.revision != request.expected_revision {
        return Err(conflict());
    }
    session.saving = true;
    session.ready = false;
    session.approval = None;
    session.changed.send_replace(session.nonce);
    sessions.pending.send_modify(|count| *count += 1);
    let work = Work {
        sessions: Arc::clone(sessions),
        saving: Some(request.session_id),
    };
    Ok(Some((work, session.credential.take())))
}

fn persist(
    ctx: &DaemonContext,
    request: SplitSetupCommitRequest,
) -> Result<ConfigRevision, OpError> {
    let path = ctx.paths.config_file();
    let (_, config) = crate::config::load_text_or_empty(&path).map_err(|_| storage_failed())?;
    if config.split_inboxes.enabled {
        return Err(conflict());
    }
    let record = config.split_inboxes.setup.ok_or_else(conflict)?;
    let edit = SplitEdit::Setup {
        record,
        settings: SetupSettings {
            accounts: request.accounts,
            daily_request_limit: request.daily_request_limit,
            enable: false,
        },
    };
    let revision =
        splits::commit(&path, &request.expected_revision, &edit).map_err(super::config_error)?;
    // An approval in another session can outlive a local edit that kept the same revision.
    ctx.split_sessions.invalidate_consent();
    hosted_consent::revoke(&ctx.paths).map_err(|_| storage_failed())?;
    Ok(revision)
}
