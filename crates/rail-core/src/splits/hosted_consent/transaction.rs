//! The config rename is the commit point. A pending receipt protects both keys and
//! grants until the revision on disk tells recovery which side of the rename won.

use std::{fs, io};

use serde::{Deserialize, Serialize};

use super::{Approval, Grant, grant, grant_path, invalid, read, remove, write};
use crate::paths::Paths;
use crate::splits::{ConfigRevision, SplitSetupRecord};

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

/// Hold the config write lock, validate the candidate settings and settle any prior
/// transaction before recording the new one. No configuration or key is changed here.
pub(crate) fn prepare(
    paths: &Paths,
    approval: Option<&Approval>,
    previous: Option<&SplitSetupRecord>,
    next: &SplitSetupRecord,
    expected: &ConfigRevision,
    target: &ConfigRevision,
) -> io::Result<()> {
    if config_revision(paths)? != *expected {
        return Err(invalid());
    }
    let path = grant_path(paths);
    let before = match read::<Receipt>(&path)? {
        Some(Receipt::Stable(grant)) => Some(grant),
        Some(Receipt::Pending(_)) => return Err(invalid()),
        None => None,
    };
    let after = approval
        .map(|a| grant(a, next.credential_ref))
        .transpose()?;
    let pending = Pending {
        expected: expected.clone(),
        target: target.clone(),
        before,
        after,
        previous: previous.cloned(),
        next: next.clone(),
    };
    write(&path, &pending)
}

/// Hold the config write lock through credential cleanup and receipt replacement.
/// Repeated recovery is safe when cleanup already ran and the final write failed.
pub(crate) fn settle(
    paths: &Paths,
    cleanup: impl FnOnce(&SplitSetupRecord) -> io::Result<()>,
) -> io::Result<()> {
    let path = grant_path(paths);
    let Some(Receipt::Pending(update)) = read::<Receipt>(&path)? else {
        return Ok(());
    };
    let (selected, unused_key) = update
        .select(&config_revision(paths)?)
        .ok_or_else(invalid)?;
    if let Some(key) = unused_key {
        cleanup(&key)?;
    }
    match selected {
        Some(grant) => write(&path, &grant),
        None => remove(&path),
    }
}
