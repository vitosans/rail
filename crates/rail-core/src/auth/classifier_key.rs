//! Dedicated, redacted classifier credentials, independent of OAuth tokens.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};

use super::secrets::json_message;
use super::{OpCli, SecretError};
use crate::config::splits::{self, SetupSettings, SplitConfigError, SplitEdit};
use crate::config::{Config, SecretsBackend};
use crate::error::ErrorClass;
use crate::ops::splits::{SplitCleanupWarning, SplitCleanupWarningCode};
use crate::paths::{Paths, create_private_dir, replace_private_atomic};
use crate::splits::{ConfigRevision, CredentialRef, SplitSetupRecord};

const KEYRING_SERVICE: &str = "rail.classifier";
const MAX_KEY_FILE_BYTES: u64 = 16 * 1024;

/// Validated key bytes; diagnostics and the HTTP header are redacted by construction.
#[derive(Clone, PartialEq, Eq)]
pub struct ClassifierApiKey {
    value: String,
    authorization: HeaderValue,
}

impl ClassifierApiKey {
    pub fn new(input: impl Into<String>) -> Result<Self, SecretError> {
        let input = input.into();
        let value = input.trim();
        if !(1..=4096).contains(&value.len()) || value.chars().any(char::is_control) {
            return Err(invalid_key());
        }
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {value}")).map_err(|_| invalid_key())?;
        authorization.set_sensitive(true);
        Ok(Self {
            value: value.into(),
            authorization,
        })
    }

    /// For the selected secret-store adapter only; never place this value in diagnostics.
    pub fn expose(&self) -> &str {
        &self.value
    }

    pub fn authorization_header(&self) -> HeaderValue {
        self.authorization.clone()
    }
}

impl fmt::Debug for ClassifierApiKey {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("ClassifierApiKey(<redacted>)")
    }
}

fn invalid_key() -> SecretError {
    SecretError::Encoding("Classifier key must contain 1 through 4096 UTF-8 bytes, no embedded controls, and a valid Bearer header value".into())
}

pub trait ClassifierKeyStore: Send + Sync {
    fn get(&self, reference: &CredentialRef) -> Result<Option<ClassifierApiKey>, SecretError>;
    fn put(&self, reference: &CredentialRef, key: &ClassifierApiKey) -> Result<(), SecretError>;
    fn delete(&self, reference: &CredentialRef) -> Result<(), SecretError>;
    fn backend_name(&self) -> &'static str;
}

/// The explicit selection is authoritative. Backend failures never choose another store.
pub fn open_classifier_key_store(
    backend: SecretsBackend,
    config: &Config,
    paths: &Paths,
) -> Arc<dyn ClassifierKeyStore> {
    match backend {
        SecretsBackend::Keyring => Arc::new(KeyringClassifierKeyStore::default()),
        SecretsBackend::File => Arc::new(FileClassifierKeyStore::new(&paths.data_dir)),
        SecretsBackend::OnePassword => Arc::new(OnePasswordClassifierKeyStore::new(
            OpCli::from_config(config.onepassword.as_ref(), &paths.runtime_dir),
            config
                .onepassword
                .as_ref()
                .map_or_else(String::new, |settings| settings.vault.clone()),
        )),
    }
}

/// Fingerprint the lookup parameters without opening a keyring, reading a key, or invoking op.
#[expect(
    dead_code,
    reason = "the hosted consent record calls it; that code arrives in a later part of this stack"
)]
pub(crate) fn locator_fingerprint(
    paths: &Paths,
    setup: &SplitSetupRecord,
    onepassword: Option<&crate::config::OnePasswordConfig>,
) -> Option<String> {
    use sha2::{Digest, Sha256};

    let mut digest = Sha256::new();
    let mut field = |bytes: &[u8]| {
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    };
    field(setup.credential_backend.as_str().as_bytes());
    field(setup.credential_ref.to_string().as_bytes());
    match setup.credential_backend {
        SecretsBackend::Keyring => field(KEYRING_SERVICE.as_bytes()),
        SecretsBackend::File => {
            let path = FileClassifierKeyStore::new(&paths.data_dir).path(&setup.credential_ref);
            field(path.as_os_str().as_encoded_bytes());
        }
        SecretsBackend::OnePassword => {
            let settings = onepassword?;
            let cli = OpCli::from_config(Some(settings), &paths.runtime_dir);
            let program = cli.checked_program()?;
            field(settings.vault.as_bytes());
            field(program.as_os_str().as_encoded_bytes());
            if settings.op_path.is_none() {
                field(
                    std::env::var_os("PATH")
                        .unwrap_or_default()
                        .as_encoded_bytes(),
                );
            }
            if let Some(account) = cli.account() {
                field(b"--account");
                field(account.as_bytes());
            } else {
                field(b"environment");
                field(
                    std::env::var_os("OP_ACCOUNT")
                        .unwrap_or_default()
                        .as_encoded_bytes(),
                );
            }
        }
    }
    Some(
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

trait KeyringAccess: Send + Sync {
    fn get(&self, service: &str, reference: &str) -> Result<Option<String>, keyring::Error>;
    fn put(&self, service: &str, reference: &str, key: &str) -> Result<(), keyring::Error>;
    fn delete(&self, service: &str, reference: &str) -> Result<(), keyring::Error>;
}

struct NativeKeyring;

impl KeyringAccess for NativeKeyring {
    fn get(&self, service: &str, reference: &str) -> Result<Option<String>, keyring::Error> {
        match keyring::Entry::new(service, reference)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error),
        }
    }
    fn put(&self, service: &str, reference: &str, key: &str) -> Result<(), keyring::Error> {
        keyring::Entry::new(service, reference)?.set_password(key)
    }
    fn delete(&self, service: &str, reference: &str) -> Result<(), keyring::Error> {
        match keyring::Entry::new(service, reference)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

pub struct KeyringClassifierKeyStore {
    access: Arc<dyn KeyringAccess>,
}

impl Default for KeyringClassifierKeyStore {
    fn default() -> Self {
        Self {
            access: Arc::new(NativeKeyring),
        }
    }
}

fn keyring_error(error: keyring::Error) -> SecretError {
    match error {
        keyring::Error::NoStorageAccess(_)
        | keyring::Error::PlatformFailure(_)
        | keyring::Error::NoDefaultStore => {
            SecretError::KeyringUnavailable("Classifier credential store is unavailable".into())
        }
        _ => SecretError::Keyring("Classifier credential operation failed".into()),
    }
}

impl ClassifierKeyStore for KeyringClassifierKeyStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<ClassifierApiKey>, SecretError> {
        self.access
            .get(KEYRING_SERVICE, &reference.to_string())
            .map_err(keyring_error)?
            .map(ClassifierApiKey::new)
            .transpose()
    }
    fn put(&self, reference: &CredentialRef, key: &ClassifierApiKey) -> Result<(), SecretError> {
        self.access
            .put(KEYRING_SERVICE, &reference.to_string(), key.expose())
            .map_err(keyring_error)
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), SecretError> {
        self.access
            .delete(KEYRING_SERVICE, &reference.to_string())
            .map_err(keyring_error)
    }
    fn backend_name(&self) -> &'static str {
        "keyring"
    }
}

pub struct FileClassifierKeyStore {
    directory: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyRecord {
    version: u32,
    api_key: String,
}

impl FileClassifierKeyStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join("classifier-keys"),
        }
    }

    fn path(&self, reference: &CredentialRef) -> PathBuf {
        self.directory.join(format!("{reference}.json"))
    }

    fn directory_exists(&self) -> Result<bool, SecretError> {
        match std::fs::symlink_metadata(&self.directory) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => Err(
                corrupt(&self.directory, "expected a private regular directory"),
            ),
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(io_error(&self.directory, source)),
        }
    }
}

fn io_error(path: &Path, source: std::io::Error) -> SecretError {
    SecretError::Io {
        path: path.to_path_buf(),
        source,
    }
}
fn corrupt(path: &Path, message: &str) -> SecretError {
    SecretError::Corrupt {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

fn check_key_file(path: &Path) -> Result<bool, SecretError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(io_error(path, source)),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(corrupt(path, "expected a regular private file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.permissions().mode() & 0o077 != 0 || metadata.nlink() != 1 {
            return Err(corrupt(path, "unsafe credential file permissions or links"));
        }
    }
    Ok(true)
}

impl ClassifierKeyStore for FileClassifierKeyStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<ClassifierApiKey>, SecretError> {
        let path = self.path(reference);
        if !self.directory_exists()? || !check_key_file(&path)? {
            return Ok(None);
        }
        let file = std::fs::File::open(&path).map_err(|error| io_error(&path, error))?;
        let mut bytes = Vec::new();
        file.take(MAX_KEY_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| io_error(&path, error))?;
        if bytes.len() as u64 > MAX_KEY_FILE_BYTES {
            return Err(corrupt(&path, "credential file is too large"));
        }
        let record: KeyRecord = serde_json::from_slice(&bytes)
            .map_err(|error| corrupt(&path, &json_message(&error)))?;
        if record.version != 1 {
            return Err(corrupt(&path, "unsupported classifier credential version"));
        }
        ClassifierApiKey::new(record.api_key).map(Some)
    }
    fn put(&self, reference: &CredentialRef, key: &ClassifierApiKey) -> Result<(), SecretError> {
        self.directory_exists()?;
        let path = self.path(reference);
        check_key_file(&path)?;
        create_private_dir(&self.directory).map_err(|error| io_error(&self.directory, error))?;
        let bytes = serde_json::to_vec(&KeyRecord {
            version: 1,
            api_key: key.expose().into(),
        })
        .map_err(|error| SecretError::Encoding(json_message(&error)))?;
        replace_private_atomic(&path, &bytes).map_err(|error| io_error(&path, error))
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), SecretError> {
        let path = self.path(reference);
        if !self.directory_exists()? || !check_key_file(&path)? {
            return Ok(());
        }
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(&path, error)),
        }
    }
    fn backend_name(&self) -> &'static str {
        "file"
    }
}

pub struct OnePasswordClassifierKeyStore {
    op: OpCli,
    vault: String,
}

#[derive(Deserialize)]
struct ItemIdentity {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    tags: Vec<String>,
}
#[derive(Serialize, Deserialize)]
struct KeyField {
    id: String,
    label: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
}
#[derive(Serialize)]
struct KeyTemplate {
    category: &'static str,
    title: String,
    tags: Vec<String>,
    fields: Vec<KeyField>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum KeyFields {
    Many(Vec<KeyField>),
    One(KeyField),
}

fn parse_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, SecretError> {
    serde_json::from_slice(bytes).map_err(|error| SecretError::Encoding(json_message(&error)))
}

/// Even an upstream failure that echoes an unknown stored key must remain redacted.
fn op_error(error: SecretError) -> SecretError {
    match error {
        SecretError::OnePasswordTimeout => SecretError::OnePasswordTimeout,
        SecretError::OnePasswordLocked(_) => {
            SecretError::OnePasswordLocked("credential store unavailable".into())
        }
        error if error.class() == ErrorClass::Transient => SecretError::OnePasswordIo {
            what: "access classifier credentials with",
            message: "operation failed".into(),
        },
        _ => SecretError::OnePassword("Classifier credential operation failed".into()),
    }
}

impl OnePasswordClassifierKeyStore {
    pub fn new(op: OpCli, vault: String) -> Self {
        Self { op, vault }
    }

    fn run(
        &self,
        args: &[&str],
        stdin: Option<&[u8]>,
        redact: &[&str],
    ) -> Result<Vec<u8>, SecretError> {
        if self.vault.trim().is_empty() {
            return Err(SecretError::OnePasswordInvalid(
                "Classifier credentials require an explicitly configured 1Password vault".into(),
            ));
        }
        self.op.run(args, stdin, redact).map_err(op_error)
    }

    fn find(&self, reference: &CredentialRef) -> Result<Option<String>, SecretError> {
        let bytes = self.run(
            &[
                "item",
                "list",
                "--vault",
                &self.vault,
                "--tags",
                "rail-classifier",
                "--format",
                "json",
            ],
            None,
            &[],
        )?;
        let identities: Vec<ItemIdentity> = parse_json(&bytes)?;
        let title = format!("Rail classifier {reference}");
        let reference_tag = reference.to_string();
        let mut found = identities.into_iter().filter(|identity| {
            identity.title == title
                && identity.tags.iter().any(|tag| tag == "rail-classifier")
                && identity.tags.contains(&reference_tag)
        });
        let Some(identity) = found.next() else {
            return Ok(None);
        };
        if found.next().is_some()
            || identity.id.is_empty()
            || !identity.id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err(SecretError::OnePassword(
                "ambiguous or invalid classifier credential identity".into(),
            ));
        }
        Ok(Some(identity.id))
    }

    fn read_item(&self, id: &str) -> Result<ClassifierApiKey, SecretError> {
        let bytes = self.run(
            &[
                "item",
                "get",
                id,
                "--vault",
                &self.vault,
                "--fields",
                "label=api_key",
                "--reveal",
                "--format",
                "json",
            ],
            None,
            &[],
        )?;
        let fields = match parse_json::<KeyFields>(&bytes)? {
            KeyFields::Many(fields) => fields,
            KeyFields::One(field) => vec![field],
        };
        let mut matching = fields
            .into_iter()
            .filter(|field| field.label == "api_key" && field.kind == "CONCEALED");
        let field = matching
            .next()
            .ok_or_else(|| SecretError::Encoding("Classifier key field is missing".into()))?;
        if matching.next().is_some() {
            return Err(SecretError::Encoding(
                "duplicate classifier key fields".into(),
            ));
        }
        ClassifierApiKey::new(field.value)
    }

    fn template(
        &self,
        reference: &CredentialRef,
        key: &ClassifierApiKey,
    ) -> Result<Vec<u8>, SecretError> {
        let template = KeyTemplate {
            category: "API_CREDENTIAL",
            title: format!("Rail classifier {reference}"),
            tags: vec!["rail-classifier".into(), reference.to_string()],
            fields: vec![KeyField {
                id: "api_key".into(),
                label: "api_key".into(),
                kind: "CONCEALED".into(),
                value: key.expose().into(),
            }],
        };
        serde_json::to_vec(&template).map_err(|error| SecretError::Encoding(json_message(&error)))
    }

    fn write_item(
        &self,
        reference: &CredentialRef,
        key: &ClassifierApiKey,
    ) -> Result<String, SecretError> {
        let json = self.template(reference, key)?;
        if let Some(id) = self.find(reference)? {
            self.run(
                &[
                    "item",
                    "edit",
                    &id,
                    "--vault",
                    &self.vault,
                    "--format",
                    "json",
                ],
                Some(&json),
                &[key.expose()],
            )?;
            return Ok(id);
        }
        let bytes = self.run(
            &[
                "item",
                "create",
                "--vault",
                &self.vault,
                "--format",
                "json",
                "-",
            ],
            Some(&json),
            &[key.expose()],
        )?;
        let identity: ItemIdentity = parse_json(&bytes)?;
        if identity.id.is_empty() || !identity.id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(SecretError::OnePassword(
                "invalid classifier credential identity".into(),
            ));
        }
        Ok(identity.id)
    }
}

impl ClassifierKeyStore for OnePasswordClassifierKeyStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<ClassifierApiKey>, SecretError> {
        self.find(reference)?
            .map(|id| self.read_item(&id))
            .transpose()
    }
    fn put(&self, reference: &CredentialRef, key: &ClassifierApiKey) -> Result<(), SecretError> {
        let id = self.write_item(reference, key)?;
        if self.find(reference)?.as_ref() != Some(&id) || self.read_item(&id)? != *key {
            return Err(SecretError::OnePassword(
                "Classifier key write could not be verified".into(),
            ));
        }
        Ok(())
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), SecretError> {
        if let Some(id) = self.find(reference)? {
            self.run(&["item", "delete", &id, "--vault", &self.vault], None, &[])?;
        }
        Ok(())
    }
    fn backend_name(&self) -> &'static str {
        "1password"
    }
}

fn backend(store: &dyn ClassifierKeyStore) -> Result<SecretsBackend, SecretError> {
    match store.backend_name() {
        "keyring" => Ok(SecretsBackend::Keyring),
        "file" => Ok(SecretsBackend::File),
        "1password" => Ok(SecretsBackend::OnePassword),
        _ => Err(SecretError::Encoding(
            "unsupported classifier credential backend".into(),
        )),
    }
}

fn cleanup_warning(reference: CredentialRef) -> SplitCleanupWarning {
    SplitCleanupWarning {
        code: SplitCleanupWarningCode::CredentialCleanupFailed,
        credential_ref: reference,
    }
}

/// Caller holds the same config lock as commit. An unreadable/invalid file retains the key.
pub fn cleanup_key_if_unreferenced(
    store: &dyn ClassifierKeyStore,
    reference: CredentialRef,
    config_path: &Path,
) -> Result<(), SplitCleanupWarning> {
    let warning = cleanup_warning(reference);
    let (_, config) = crate::config::load_text_or_empty(config_path).map_err(|_| warning)?;
    let backend = backend(store).map_err(|_| warning)?;
    if config.split_inboxes.setup.as_ref().is_some_and(|setup| {
        setup.credential_ref == reference && setup.credential_backend == backend
    }) {
        return Ok(());
    }
    store.delete(&reference).map_err(|_| warning)
}

pub struct PendingClassifierKey {
    store: Arc<dyn ClassifierKeyStore>,
    record: SplitSetupRecord,
}

impl fmt::Debug for PendingClassifierKey {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("PendingClassifierKey")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("could not stage classifier credential: {source}")]
pub struct StageKeyError {
    pub source: SecretError,
    pub cleanup_warning: Option<SplitCleanupWarning>,
}

impl StageKeyError {
    pub fn class(&self) -> ErrorClass {
        self.source.class()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("could not commit split setup: {source}")]
pub struct SetupCommitError {
    pub source: SplitConfigError,
    pub cleanup_warning: Option<SplitCleanupWarning>,
}

impl SetupCommitError {
    pub fn class(&self) -> ErrorClass {
        self.source.class()
    }
}

#[derive(Debug)]
pub struct SetupCommit {
    pub revision: ConfigRevision,
    pub superseded: Option<SplitSetupRecord>,
}

impl PendingClassifierKey {
    pub fn stage(
        store: Arc<dyn ClassifierKeyStore>,
        key: &ClassifierApiKey,
    ) -> Result<Self, StageKeyError> {
        let credential_backend = backend(store.as_ref()).map_err(|source| StageKeyError {
            source,
            cleanup_warning: None,
        })?;
        let reference = CredentialRef::new();
        if store
            .get(&reference)
            .map_err(|source| StageKeyError {
                source,
                cleanup_warning: None,
            })?
            .is_some()
        {
            return Err(StageKeyError {
                source: SecretError::Encoding(
                    "Classifier credential reference already exists".into(),
                ),
                cleanup_warning: None,
            });
        }
        if let Err(source) = store.put(&reference, key) {
            let cleanup_warning = store
                .delete(&reference)
                .err()
                .map(|_| cleanup_warning(reference));
            return Err(StageKeyError {
                source,
                cleanup_warning,
            });
        }
        Ok(Self {
            store,
            record: SplitSetupRecord {
                setup_version: 1,
                credential_backend,
                credential_ref: reference,
            },
        })
    }

    pub fn reference(&self) -> CredentialRef {
        self.record.credential_ref
    }
    pub fn setup_record(&self) -> &SplitSetupRecord {
        &self.record
    }

    /// Explicit cancellation/disconnect cleanup. There is no silent, fallible Drop cleanup.
    pub fn cancel(&self, config_path: &Path) -> Result<(), SplitCleanupWarning> {
        cleanup_key_if_unreferenced(self.store.as_ref(), self.reference(), config_path)
    }

    /// Commit only after authenticated verification and consent. Caller holds config lock.
    /// A successful file write survives DB reconciliation failure. Clean `superseded` only
    /// through `cleanup_key_if_unreferenced`, using its own backend, after this returns.
    pub fn commit_config(
        &self,
        path: &Path,
        expected: &ConfigRevision,
        settings: SetupSettings,
    ) -> Result<SetupCommit, SetupCommitError> {
        let result = (|| {
            let (_, current) = crate::config::load_text_or_empty(path).map_err(|_| {
                SplitConfigError::Invalid("configuration is unreadable or invalid".into())
            })?;
            if self
                .store
                .get(&self.reference())
                .map_err(|_| {
                    SplitConfigError::Invalid("staged classifier credential is unavailable".into())
                })?
                .is_none()
            {
                return Err(SplitConfigError::Invalid(
                    "staged classifier credential is missing".into(),
                ));
            }
            let revision = splits::commit(
                path,
                expected,
                &SplitEdit::Setup {
                    record: self.record.clone(),
                    settings,
                },
            )?;
            let superseded = current
                .split_inboxes
                .setup
                .filter(|setup| *setup != self.record);
            Ok(SetupCommit {
                revision,
                superseded,
            })
        })();
        result.map_err(|source| SetupCommitError {
            source,
            cleanup_warning: self.cancel(path).err(),
        })
    }
}

#[cfg(test)]
#[path = "classifier_key_tests.rs"]
mod tests;
