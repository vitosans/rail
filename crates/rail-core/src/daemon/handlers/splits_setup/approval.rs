use super::{Call, Config, JevApiKey, OpError, Probe, SetupSessionId, SplitAuthStatus};
use super::{active, consent_required, expired, hosted_consent, lock, storage_failed};
use crate::splits::jev::JevErrorKind;

pub(super) async fn approve_probe(
    call: &Call,
    id: SetupSessionId,
    nonce: u64,
    config: &Config,
) -> Result<(), OpError> {
    let paths = call.ctx.paths.clone();
    let caller = call.caller.clone();
    let sessions = call.ctx.split_sessions.clone();
    let configured: Vec<_> = config.accounts.iter().map(|a| a.address.clone()).collect();
    call.ctx
        .blocking(move || {
            let mut rows = lock(&sessions.rows);
            let session = rows
                .get_mut(&id)
                .filter(|s| active(s, &caller) && s.nonce == nonce)
                .ok_or_else(expired)?;
            if let Some(approved) =
                hosted_consent::take(&paths, id).map_err(|_| storage_failed())?
            {
                session.approval = Some(approved);
            }
            let approval = session.approval.as_ref().ok_or_else(consent_required)?;
            if approval.accounts().iter().any(|address| {
                !configured
                    .iter()
                    .any(|entry| entry.eq_ignore_ascii_case(address))
            }) {
                return Err(consent_required());
            }
            Ok(())
        })
        .await
}

pub(super) async fn verify_key(
    call: &Call,
    probe: &mut Probe,
    key: &JevApiKey,
) -> Option<SplitAuthStatus> {
    let Ok(verifier) = call.ctx.split_verifier() else {
        return Some(SplitAuthStatus::Unavailable);
    };
    tokio::select! {
        biased;
        _ = probe.changed.changed() => None,
        _ = call.ctx.splits.epoch_changed(probe.epoch) => None,
        _ = tokio::time::sleep_until(probe.expires_at.into()) => None,
        result = verifier.verify(key) => Some(match result {
            Ok(()) => SplitAuthStatus::Authenticated,
            Err(error) if error.kind == JevErrorKind::AuthFailed => SplitAuthStatus::AuthFailed,
            Err(_) => SplitAuthStatus::Unavailable,
        }),
    }
}
