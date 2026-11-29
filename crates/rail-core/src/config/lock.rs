//! The lock every read, edit and replace of `config.toml` holds. It is a file lock, so the
//! daemon and any number of TUIs exclude each other, not only threads in one process.

use std::fs::File;
use std::path::{Path, PathBuf};

use crate::paths::create_private_dir;

/// Held while `config.toml` is read, edited and replaced; dropping it releases the lock.
#[derive(Debug)]
pub struct ConfigLock {
    file: File,
    #[cfg(unix)]
    owner_pid: u32,
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        // A fork shares the lock until exec or close. Only the acquiring process
        // ends the critical section, even if another descriptor is still open.
        #[cfg(unix)]
        if self.owner_pid != std::process::id() {
            return;
        }
        if let Err(error) = fs4::FileExt::unlock(&self.file) {
            tracing::warn!(%error, "could not release the configuration lock");
        }
    }
}

/// `config.lock` beside `config` as named, not where a symlink points: every writer names the
/// same path, so they all agree on the lock.
pub fn lock_path(config: &Path) -> PathBuf {
    config.with_file_name("config.lock")
}

/// Wait for the lock beside `config`. A missing directory is created private and the lock file
/// owner-only; an existing directory is left as it is.
pub fn lock_config(config: &Path) -> std::io::Result<ConfigLock> {
    let path = lock_path(config);
    if let Some(dir) = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty() && !d.is_dir())
    {
        create_private_dir(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;
    fs4::FileExt::lock(&file)?;
    Ok(ConfigLock {
        file,
        #[cfg(unix)]
        owner_pid: std::process::id(),
    })
}

#[cfg(all(unix, test))]
#[test]
fn dropping_the_guard_unlocks_even_while_a_descriptor_copy_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let held = lock_config(&path).unwrap();
    let inherited = held.file.try_clone().unwrap();
    let contender = File::options()
        .read(true)
        .write(true)
        .open(lock_path(&path))
        .unwrap();
    assert!(matches!(
        fs4::FileExt::try_lock(&contender),
        Err(fs4::TryLockError::WouldBlock)
    ));
    drop(held);
    fs4::FileExt::try_lock(&contender).expect("the guard owns the lock's lifetime");
    drop(inherited);
}
