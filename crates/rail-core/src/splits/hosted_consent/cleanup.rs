use std::io;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::{claim, invalid, write};
use crate::ops::splits::SplitCleanupRequest;
use crate::paths::Paths;
use crate::splits::ConfigRevision;

const LIFETIME: Duration = Duration::from_secs(120);
const FILE: &str = "split-cleanup-confirmation.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    revision: ConfigRevision,
    delete_key: bool,
    delete_data: bool,
    confirmed_at: SystemTime,
}

/// Record the items explicitly selected for deletion by the person using the TUI.
///
/// # Errors
/// Returns an error for an empty or unconfirmed selection, or if private storage is unavailable.
pub fn confirm_cleanup(paths: &Paths, request: &SplitCleanupRequest) -> io::Result<()> {
    if !request.confirm || !(request.delete_key || request.delete_data) {
        return Err(invalid());
    }
    let selection = Selection {
        revision: request.expected_revision.clone(),
        delete_key: request.delete_key,
        delete_data: request.delete_data,
        confirmed_at: SystemTime::now(),
    };
    write(&paths.runtime_dir.join(FILE), &selection)
}

pub(crate) fn take_cleanup(paths: &Paths, request: &SplitCleanupRequest) -> io::Result<bool> {
    let selection: Option<Selection> = claim(paths, &paths.runtime_dir.join(FILE))?;
    Ok(selection.is_some_and(|selected| {
        request.confirm
            && selected.revision == request.expected_revision
            && selected.delete_key == request.delete_key
            && selected.delete_data == request.delete_data
            && selected
                .confirmed_at
                .elapsed()
                .is_ok_and(|age| age <= LIFETIME)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> SplitCleanupRequest {
        SplitCleanupRequest {
            expected_revision: ConfigRevision::from_bytes(b"current"),
            delete_key: true,
            delete_data: false,
            confirm: true,
        }
    }

    #[test]
    fn cleanup_approval_is_bound_to_selection_revision_and_single_use() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        let request = request();
        let mut changed = request.clone();
        changed.delete_data = true;
        let mut stale = request.clone();
        stale.expected_revision = ConfigRevision::from_bytes(b"previous");
        assert!(!take_cleanup(&paths, &request).unwrap());
        for mismatch in [changed, stale] {
            confirm_cleanup(&paths, &request).unwrap();
            assert!(!take_cleanup(&paths, &mismatch).unwrap());
            assert!(!take_cleanup(&paths, &request).unwrap());
        }
        confirm_cleanup(&paths, &request).unwrap();
        assert!(take_cleanup(&paths, &request).unwrap());
        assert!(!take_cleanup(&paths, &request).unwrap());
    }

    #[test]
    fn expired_or_future_cleanup_approval_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        let request = request();
        let now = SystemTime::now();
        for past_or_future in [now - LIFETIME - Duration::from_secs(1), now + LIFETIME] {
            let record = Selection {
                revision: request.expected_revision.clone(),
                delete_data: false,
                delete_key: true,
                confirmed_at: past_or_future,
            };
            write(&paths.runtime_dir.join(FILE), &record).unwrap();
            assert!(!take_cleanup(&paths, &request).unwrap());
        }
    }
}
