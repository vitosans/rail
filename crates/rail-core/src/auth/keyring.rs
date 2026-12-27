//! The OS keyring: the Keychain on macOS, the Secret Service on Linux and the BSDs.
//!
//! `keyring-core` holds the entry type and the errors; this module installs the platform's
//! credential store once and builds entries from it, as the `keyring` crate's `v1` module did.

use std::sync::LazyLock;

pub(super) use keyring_core::{Entry, Error};

/// The outcome of installing the platform's store, done once on the first entry.
static DEFAULT_STORE: LazyLock<Result<(), Error>> = LazyLock::new(install_default_store);

/// The entry for `user` under `service` in the platform's credential store.
///
/// [`Error::NoDefaultStore`] means the store could not be set up (no Secret Service on the
/// session bus, for example).
pub(super) fn entry(service: &str, user: &str) -> Result<Entry, Error> {
    if DEFAULT_STORE.is_err() {
        return Err(Error::NoDefaultStore);
    }
    new_entry(service, user)
}

fn install_default_store() -> Result<(), Error> {
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    ))]
    let store = zbus_secret_service_keyring_store::Store::new()?;
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    {
        keyring_core::set_default_store(store);
        Ok(())
    }
    #[cfg(not(all(unix, not(any(target_os = "ios", target_os = "android")))))]
    Err(Error::Invalid(
        "platform".to_string(),
        "must be macOS or a non-iOS, non-Android *nix variant".to_string(),
    ))
}

/// The content type the Secret Service store declares for a password. Version 1 of the store
/// declared this for every secret; version 2 would declare `text/plain`. Rail keeps the old
/// one so an item reads the same whichever Rail release wrote it last.
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
const PASSWORD_CONTENT_TYPE: &str = "application/octet-stream";

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
fn new_entry(service: &str, user: &str) -> Result<Entry, Error> {
    let modifiers =
        std::collections::HashMap::from([("password-content-type", PASSWORD_CONTENT_TYPE)]);
    Entry::new_with_modifiers(service, user, &modifiers)
}

#[cfg(not(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
)))]
fn new_entry(service: &str, user: &str) -> Result<Entry, Error> {
    Entry::new(service, user)
}
