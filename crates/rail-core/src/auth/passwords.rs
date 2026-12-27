//! Which stored password an IMAP/SMTP account uses for which server.

use super::secrets::{SecretError, SecretStore, password_key};
use crate::ops::Secret;

/// An account's passwords as the secret store holds them: the shared one, and the ones
/// stored for one service only.
#[derive(Clone, Default)]
pub struct AccountPasswords {
    pub shared: Option<Secret<String>>,
    pub imap: Option<Secret<String>>,
    pub smtp: Option<Secret<String>>,
}

impl AccountPasswords {
    /// Read all three entries for `address`. A store that cannot be read is an error, never
    /// "no password".
    pub fn read(store: &dyn SecretStore, address: &str) -> Result<Self, SecretError> {
        let entry = |service| store.get_password(&password_key(address, service));
        Ok(Self {
            shared: entry(None)?,
            imap: entry(Some("imap"))?,
            smtp: entry(Some("smtp"))?,
        })
    }

    /// Passwords typed just now stand in front of the stored ones: `password` is the shared
    /// one (it replaces the stored shared and IMAP-only entries), `smtp` the SMTP-only one.
    pub fn with_typed(
        self,
        password: Option<Secret<String>>,
        smtp: Option<Secret<String>>,
    ) -> Self {
        let typed_shared = password.is_some();
        Self {
            imap: if typed_shared { None } else { self.imap },
            shared: password.or(self.shared),
            smtp: smtp.or(self.smtp),
        }
    }

    /// The IMAP server's password: the IMAP-only entry, else the shared one.
    pub fn for_imap(&self) -> Option<&Secret<String>> {
        self.imap.as_ref().or(self.shared.as_ref())
    }

    /// The SMTP server's password: the SMTP-only entry, else the shared one. Never the
    /// IMAP-only entry: the SMTP server may be another company's relay.
    pub fn for_smtp(&self) -> Option<&Secret<String>> {
        self.smtp.as_ref().or(self.shared.as_ref())
    }
}

/// Never the passwords: only which entries are there.
impl std::fmt::Debug for AccountPasswords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountPasswords")
            .field("shared", &self.shared.is_some())
            .field("imap", &self.imap.is_some())
            .field("smtp", &self.smtp.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::MemorySecretStore;

    const ADDRESS: &str = "me@example.com";

    fn store(entries: &[(Option<&str>, &str)]) -> MemorySecretStore {
        let store = MemorySecretStore::default();
        for (service, password) in entries {
            store
                .set_password(&password_key(ADDRESS, *service), &Secret::new(*password))
                .unwrap();
        }
        store
    }

    fn exposed(password: Option<&Secret<String>>) -> Option<&str> {
        password.map(|p| p.expose())
    }

    /// Second review, must fix 4: a third-party relay must never be handed the password
    /// stored for the IMAP server only.
    #[test]
    fn smtp_never_gets_the_imap_only_password() {
        let only_imap =
            AccountPasswords::read(&store(&[(Some("imap"), "imap-pw")]), ADDRESS).unwrap();
        assert_eq!(exposed(only_imap.for_imap()), Some("imap-pw"));
        assert_eq!(exposed(only_imap.for_smtp()), None);
    }

    #[test]
    fn each_service_prefers_its_own_entry_and_falls_back_to_the_shared_one() {
        let all = store(&[
            (None, "shared"),
            (Some("imap"), "imap-pw"),
            (Some("smtp"), "smtp-pw"),
        ]);
        let all = AccountPasswords::read(&all, ADDRESS).unwrap();
        assert_eq!(exposed(all.for_imap()), Some("imap-pw"));
        assert_eq!(exposed(all.for_smtp()), Some("smtp-pw"));

        let mixed = store(&[(None, "shared"), (Some("imap"), "imap-pw")]);
        let mixed = AccountPasswords::read(&mixed, ADDRESS).unwrap();
        assert_eq!(
            exposed(mixed.for_smtp()),
            Some("shared"),
            "not the IMAP-only one"
        );

        let shared = AccountPasswords::read(&store(&[(None, "shared")]), ADDRESS).unwrap();
        assert_eq!(exposed(shared.for_imap()), Some("shared"));
        assert_eq!(exposed(shared.for_smtp()), Some("shared"));
    }

    #[test]
    fn a_typed_password_is_the_shared_one_and_a_typed_smtp_password_wins() {
        let stored = store(&[(Some("imap"), "old-imap"), (Some("smtp"), "old-smtp")]);
        let stored = AccountPasswords::read(&stored, ADDRESS).unwrap();

        let typed = stored.clone().with_typed(Some(Secret::new("typed")), None);
        assert_eq!(exposed(typed.for_imap()), Some("typed"));
        assert_eq!(exposed(typed.for_smtp()), Some("old-smtp"));

        let both = stored
            .clone()
            .with_typed(None, Some(Secret::new("typed-smtp")));
        assert_eq!(exposed(both.for_imap()), Some("old-imap"));
        assert_eq!(exposed(both.for_smtp()), Some("typed-smtp"));

        let only_imap = AccountPasswords::read(&store(&[(Some("imap"), "old-imap")]), ADDRESS)
            .unwrap()
            .with_typed(None, None);
        assert_eq!(exposed(only_imap.for_smtp()), None);
    }

    #[test]
    fn a_store_that_cannot_be_read_is_an_error_not_a_missing_password() {
        struct Broken;
        impl SecretStore for Broken {
            fn get_tokens(&self, _: &str) -> Result<Option<crate::auth::TokenSet>, SecretError> {
                Ok(None)
            }
            fn set_tokens(&self, _: &str, _: &crate::auth::TokenSet) -> Result<(), SecretError> {
                Ok(())
            }
            fn delete_tokens(&self, _: &str) -> Result<(), SecretError> {
                Ok(())
            }
            fn get_password(&self, _: &str) -> Result<Option<Secret<String>>, SecretError> {
                Err(SecretError::Keyring("locked".into()))
            }
            fn backend_name(&self) -> &'static str {
                "broken"
            }
        }
        assert!(AccountPasswords::read(&Broken, ADDRESS).is_err());
    }

    #[test]
    fn debug_never_prints_a_password() {
        let all = AccountPasswords::read(&store(&[(None, "hunter2")]), ADDRESS).unwrap();
        let shown = format!("{all:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}
