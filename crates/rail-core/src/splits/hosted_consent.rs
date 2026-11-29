//! Human approval for sending mail to the hosted classifier. The TUI and daemon share
//! the user's private filesystem. Socket clients have no operation that writes an approval.
//! Like the daemon socket, this boundary trusts processes with full access to the user's files.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use super::{CredentialRef, SetupSessionId, normalize_sender};
use crate::config::splits::SplitInboxes;
use crate::paths::{Paths, create_private_dir, replace_private_atomic};

mod cleanup;
mod transaction;
pub use cleanup::confirm_cleanup;
pub(crate) use cleanup::take_cleanup;
pub(crate) use transaction::{has_pending, prepare, settle};

/// Increment whenever the disclosed payload, recipient or data uses change.
pub const PAYLOAD_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approval {
    version: u32,
    session_id: SetupSessionId,
    accounts: Vec<String>,
}

impl Approval {
    pub(crate) fn accounts(&self) -> &[String] {
        &self.accounts
    }

    pub(crate) fn matches_accounts(&self, accounts: &[String]) -> bool {
        normalized(accounts).is_ok_and(|requested| self.accounts == requested)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    version: u32,
    approved_at: u64,
    accounts: Vec<String>,
    credential_ref: CredentialRef,
}

fn normalized(accounts: &[String]) -> io::Result<Vec<String>> {
    let mut result = accounts
        .iter()
        .map(|s| {
            normalize_sender(s)
                .map(|s| s.address)
                .map_err(|_| invalid())
        })
        .collect::<io::Result<Vec<_>>>()?;
    result.sort_unstable();
    if result.is_empty() || result.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(invalid());
    }
    Ok(result)
}

fn approval_path(paths: &Paths, session_id: SetupSessionId) -> PathBuf {
    paths
        .runtime_dir
        .join(format!("split-consent-{session_id}.json"))
}

fn grant_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join("split-hosted-consent.json")
}

/// Record the user's affirmative terminal action for this session and these accounts.
///
/// # Errors
/// Returns an error for an empty or invalid scope or when private storage is unavailable.
pub fn confirm(paths: &Paths, session_id: SetupSessionId, accounts: &[String]) -> io::Result<()> {
    let approval = Approval {
        version: PAYLOAD_VERSION,
        session_id,
        accounts: normalized(accounts)?,
    };
    write(&approval_path(paths, session_id), &approval)
}

pub(crate) fn take(paths: &Paths, id: SetupSessionId) -> io::Result<Option<Approval>> {
    let Some(approval) = claim::<Approval>(paths, &approval_path(paths, id))? else {
        return Ok(None);
    };
    if approval.session_id != id || approval.version != PAYLOAD_VERSION {
        return Ok(None);
    }
    if !approval.matches_accounts(approval.accounts()) {
        return Err(invalid());
    }
    Ok(Some(approval))
}

fn claim<T: DeserializeOwned>(paths: &Paths, original: &Path) -> io::Result<Option<T>> {
    if checked_file(original)?.is_none() {
        return Ok(None);
    }
    // Only the caller that moves the entry can consume it, even across concurrent requests.
    let claimed = paths
        .runtime_dir
        .join(format!("split-claim-{}", Uuid::new_v4()));
    match fs::rename(original, &claimed) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    }
    let approval = read(&claimed);
    fs::remove_file(claimed)?;
    approval
}

pub(crate) fn discard(paths: &Paths, id: SetupSessionId) -> io::Result<()> {
    remove(&approval_path(paths, id))
}

fn grant(approval: &Approval, credential_ref: CredentialRef) -> io::Result<Grant> {
    let approved_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    Ok(Grant {
        version: approval.version,
        approved_at,
        accounts: approval.accounts.clone(),
        credential_ref,
    })
}

#[cfg(any(test, feature = "test-gates"))]
pub(crate) fn record(
    paths: &Paths,
    approval: &Approval,
    credential_ref: CredentialRef,
) -> io::Result<()> {
    write(&grant_path(paths), &grant(approval, credential_ref)?)
}

pub(crate) fn covers(paths: &Paths, split: &SplitInboxes) -> io::Result<bool> {
    let Some(setup) = &split.setup else {
        return Ok(false);
    };
    if !split.enabled || setup.setup_version != 1 || setup.consent_version != PAYLOAD_VERSION {
        return Ok(false);
    }
    let Some(grant) = transaction::current_grant(paths)? else {
        return Ok(false);
    };
    Ok(grant.version == PAYLOAD_VERSION
        && grant.approved_at > 0
        && grant.credential_ref == setup.credential_ref
        && normalized(&split.accounts).is_ok_and(|accounts| accounts == grant.accounts))
}

pub(crate) fn revoke(paths: &Paths) -> io::Result<()> {
    remove(&grant_path(paths))
}

/// Grant the exact accounts of a positive test fixture through the normal file protocol.
///
/// # Errors
/// Returns an error for incomplete setup or when the fixture cannot store consent.
#[cfg(any(test, feature = "test-gates"))]
pub fn record_fixture_consent(paths: &Paths, split: &SplitInboxes) -> io::Result<()> {
    let setup = split.setup.as_ref().ok_or_else(invalid)?;
    let id = SetupSessionId::new();
    confirm(paths, id, &split.accounts)?;
    let approval = take(paths, id)?.ok_or_else(invalid)?;
    record(paths, &approval, setup.credential_ref)
}

fn remove(path: &Path) -> io::Result<()> {
    if checked_file(path)?.is_none() {
        return Ok(());
    }
    match fs::remove_file(path) {
        Ok(()) => File::open(path.parent().expect("consent files have a directory"))?.sync_all(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid hosted consent record")
}

fn private(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o077 == 0
}

fn check_dir(directory: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || !private(&metadata) {
        return Err(invalid());
    }
    Ok(metadata)
}

fn checked_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    use std::os::unix::fs::MetadataExt;
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let directory = check_dir(path.parent().expect("consent files have a directory"))?;
    if !metadata.is_file()
        || !private(&metadata)
        || metadata.nlink() != 1
        || metadata.uid() != directory.uid()
    {
        return Err(invalid());
    }
    Ok(Some(metadata))
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    use std::os::unix::fs::MetadataExt;
    let Some(metadata) = checked_file(path)? else {
        return Ok(None);
    };
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if metadata.dev() != opened.dev()
        || metadata.ino() != opened.ino()
        || opened.len() > MAX_RECORD_BYTES
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| invalid())
}

fn write(path: &Path, record: &impl Serialize) -> io::Result<()> {
    let parent = path.parent().expect("consent files have a directory");
    match check_dir(parent) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => create_private_dir(parent)?,
        Err(error) => return Err(error),
    }
    checked_file(path)?;
    let bytes = serde_json::to_vec(record).map_err(|_| invalid())?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(invalid());
    }
    replace_private_atomic(path, &bytes)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod transaction_tests;
