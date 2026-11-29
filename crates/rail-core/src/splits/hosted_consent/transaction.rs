//! The config rename is the commit point. A pending receipt protects both keys and
//! grants until the revision on disk tells recovery which side of the rename won.

use std::{fs, io};

use serde::{Deserialize, Serialize};

use super::{Approval, Grant, grant, grant_path, invalid, read, remove, write};
use crate::paths::Paths;
use crate::splits::{ConfigRevision, SplitSetupRecord};
use crate::store::splits::SplitWrite;

#[derive(Deserialize)]
#[serde(untagged)]
enum Receipt {
    Stable(Grant),
    Pending(Box<Pending>),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    expected: ConfigRevision,
    target: ConfigRevision,
    before: Option<Grant>,
    after: Option<Grant>,
    previous: Option<SplitSetupRecord>,
    next: SplitSetupRecord,
}

impl Pending {
    fn select(
        self,
        revision: &ConfigRevision,
    ) -> Option<(Option<Grant>, Option<SplitSetupRecord>)> {
        let same_key = self.previous.as_ref().is_some_and(|old| {
            old.credential_ref == self.next.credential_ref
                && old.credential_backend == self.next.credential_backend
        });
        // When setup reuses identical settings, publishing the affirmative receipt
        // is the commit. There is no config change to await in that case.
        if revision == &self.target {
            Some((self.after, self.previous.filter(|_| !same_key)))
        } else if revision == &self.expected {
            Some((self.before, (!same_key).then_some(self.next)))
        } else {
            None
        }
    }
}

fn config_revision(paths: &Paths) -> io::Result<ConfigRevision> {
    match fs::read(paths.config_file()) {
        Ok(bytes) => Ok(ConfigRevision::from_bytes(&bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(ConfigRevision::from_bytes(&[]))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn has_pending(paths: &Paths) -> io::Result<bool> {
    Ok(matches!(
        read::<Receipt>(&grant_path(paths))?,
        Some(Receipt::Pending(_))
    ))
}

pub(super) fn current_grant(paths: &Paths) -> io::Result<Option<Grant>> {
    match read::<Receipt>(&grant_path(paths))? {
        Some(Receipt::Pending(update)) => {
            let revision = config_revision(paths)?;
            Ok(update.select(&revision).and_then(|(grant, _)| grant))
        }
        Some(Receipt::Stable(grant)) => Ok(Some(grant)),
        None => Ok(None),
    }
}

/// Hold the config write lock. Journal both sides before the per-account writer
/// transaction, so a process stop before the config rename can restore the old grant.
pub(crate) fn prepare(
    paths: &Paths,
    approval: Option<&Approval>,
    previous: Option<&SplitSetupRecord>,
    next: &SplitSetupRecord,
    expected: &ConfigRevision,
    target: &ConfigRevision,
    persist: impl FnOnce(SplitWrite) -> io::Result<()>,
) -> io::Result<()> {
    if config_revision(paths)? != *expected {
        return Err(invalid());
    }
    let path = grant_path(paths);
    let original = match read::<Receipt>(&path)? {
        Some(Receipt::Stable(grant)) => Some(grant),
        Some(Receipt::Pending(_)) => return Err(invalid()),
        None => None,
    };
    // A stale file alone must never grant database access during a rollback.
    let before = match &original {
        Some(grant) if grant.recorded(paths)? => Some(grant.clone()),
        _ => None,
    };
    let after = approval
        .map(|approval| grant(paths, approval, next))
        .transpose()?;
    let pending = Pending {
        expected: expected.clone(),
        target: target.clone(),
        before,
        after,
        previous: previous.cloned(),
        next: next.clone(),
    };
    write(&path, &pending)?;
    let candidate = command(pending.after.as_ref());
    if let Err(error) = persist(candidate) {
        // A failed SQLite transaction leaves the old rows intact.
        publish(paths, original.as_ref())?;
        return Err(error);
    }
    Ok(())
}

fn command(grant: Option<&Grant>) -> SplitWrite {
    grant.map_or(SplitWrite::RevokeConsent, Grant::write)
}

fn publish(paths: &Paths, grant: Option<&Grant>) -> io::Result<()> {
    let path = grant_path(paths);
    match grant {
        Some(grant) => write(&path, grant),
        None => remove(&path),
    }
}

/// Hold the config write lock until the matching database rows, key and receipt
/// are settled. If any of those steps fails, a later recovery can retry it.
pub(crate) fn settle(
    paths: &Paths,
    persist: impl FnOnce(SplitWrite) -> io::Result<()>,
    cleanup: impl FnOnce(&SplitSetupRecord) -> io::Result<()>,
) -> io::Result<()> {
    let path = grant_path(paths);
    let Some(Receipt::Pending(update)) = read::<Receipt>(&path)? else {
        return Ok(());
    };
    let (selected, unused_key) = update
        .select(&config_revision(paths)?)
        .ok_or_else(invalid)?;
    if !matches!(selected.as_ref(), Some(grant) if grant.recorded(paths)?) {
        persist(command(selected.as_ref()))?;
    }
    if let Some(key) = unused_key {
        cleanup(&key)?;
    }
    publish(paths, selected.as_ref())
}
