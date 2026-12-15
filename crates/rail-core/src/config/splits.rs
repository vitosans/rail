//! Split inbox configuration and optimistic, comment-preserving edits.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use super::{AccountConfig, Config, ConfigError};
use crate::error::ErrorClass;
use crate::ops::splits::SplitPauseReason;
use crate::paths::{create_private_dir, replace_private_atomic};
use crate::splits::{ConfigRevision, SplitDefinition, SplitId, SplitSetupRecord, normalize_sender};

pub const MAX_SPLITS: usize = 20;
/// Explicitly disables the local daily cap. An omitted setting keeps the finite default.
pub const UNLIMITED_DAILY_REQUESTS: u32 = 0;

/// The `[split_inboxes]` section of `config.toml`. The absent TOML section has these
/// defaults without any write on load.
///
/// This is configuration only and never grants consent. `enabled` and `accounts` say what
/// the user selected. An account sends mail content only after the daemon records consent for
/// it, from the disclosure step that the daemon drives itself in a setup session.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SplitInboxes {
    pub enabled: bool,
    pub accounts: Vec<String>,
    pub daily_request_limit: u32,
    pub setup: Option<SplitSetupRecord>,
    pub splits: Vec<SplitDefinition>,
}

impl Default for SplitInboxes {
    fn default() -> Self {
        Self {
            enabled: false,
            accounts: Vec::new(),
            daily_request_limit: 100,
            setup: None,
            splits: Vec::new(),
        }
    }
}

/// Serde errors can contain private values or arbitrary field names. Report only the
/// path formed by indices and known configuration keys.
pub(super) fn deserialize_settings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SplitInboxes, D::Error> {
    serde_path_to_error::deserialize(deserializer).map_err(|error| {
        use serde_path_to_error::Segment;
        let mut path = String::from("split_inboxes");
        for segment in error.path() {
            match segment {
                Segment::Seq { index } => path.push_str(&format!("[{index}]")),
                Segment::Map { key } if known_key(key) => {
                    path.push('.');
                    path.push_str(key);
                }
                _ => break,
            }
        }
        serde::de::Error::custom(format!("invalid configuration at {path}"))
    })
}

fn known_key(key: &str) -> bool {
    matches!(
        key,
        "enabled"
            | "accounts"
            | "daily_request_limit"
            | "setup"
            | "splits"
            | "setup_version"
            | "credential_backend"
            | "credential_ref"
            | "id"
            | "name"
            | "question"
            | "filter"
            | "hide_empty"
            | "remove_from_unsorted"
    )
}

impl fmt::Debug for SplitInboxes {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("SplitInboxes")
            .field("enabled", &self.enabled)
            .field("account_count", &self.accounts.len())
            .field("split_count", &self.splits.len())
            .field("setup", &self.setup)
            .field("daily_request_limit", &self.daily_request_limit)
            .finish_non_exhaustive()
    }
}

impl SplitInboxes {
    /// Structural checks only: unknown setup versions remain readable for repair.
    pub fn validate(&self, configured: &[AccountConfig]) -> Result<(), String> {
        validate_request_limit(self.daily_request_limit)?;
        validate_accounts(&self.accounts, configured)?;
        if self.splits.len() > MAX_SPLITS {
            return Err("split_inboxes.splits: at most 20 definitions".into());
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for (index, definition) in self.splits.iter().enumerate() {
            validate_definition(definition)
                .map_err(|reason| format!("split_inboxes.splits[{index}].{reason}"))?;
            if !ids.insert(definition.id) {
                return Err(format!(
                    "split_inboxes.splits[{index}].id: duplicate identifier"
                ));
            }
            if !names.insert(definition.name.to_lowercase()) {
                return Err(format!(
                    "split_inboxes.splits[{index}].name: duplicate name"
                ));
            }
        }
        Ok(())
    }

    /// Check the credential locator format and account selection. The daemon owns consent.
    pub fn validate_setup_settings(&self) -> Result<(), SplitPauseReason> {
        let setup = self.setup.as_ref().ok_or(SplitPauseReason::SetupRequired)?;
        if setup.setup_version != 1 {
            return Err(SplitPauseReason::UnsupportedSetup);
        }
        if self.accounts.is_empty() {
            return Err(SplitPauseReason::InvalidConfig);
        }
        Ok(())
    }
}

pub fn validate_request_limit(limit: u32) -> Result<(), String> {
    if limit > 10_000 {
        return Err(
            "split_inboxes.daily_request_limit: use 0 for unlimited or 1 through 10000".into(),
        );
    }
    Ok(())
}

/// Validate the shared domain definition without echoing any user text.
pub fn validate_definition(definition: &SplitDefinition) -> Result<(), String> {
    let count = definition.name.chars().count();
    if !(1..=40).contains(&count) || definition.name.chars().any(char::is_control) {
        return Err("name: expected 1 through 40 characters without controls".into());
    }
    if definition.question.trim().len() > 2_000 {
        return Err("question: expected at most 2000 UTF-8 bytes".into());
    }
    if definition.is_filter_only() {
        if !valid_local_filter(&definition.filter) {
            return Err(
                "question: enter a question or a local filter with recognized conditions".into(),
            );
        }
    } else if definition.filter.len() > 1_024
        || crate::store::filter::parse(&definition.filter).truncated
    {
        return Err("filter: exceeds the Rail filter limits".into());
    }
    Ok(())
}

/// Whether a local rule can decide membership without a semantic question. Unknown
/// operators become search words in ordinary Rail filters, so reject them in this mode.
#[must_use]
pub fn valid_local_filter(expression: &str) -> bool {
    let filter = crate::store::filter::parse_local(expression);
    expression.len() <= 1_024
        && !filter.truncated
        && filter.words.is_empty()
        && filter.has_condition()
}

/// Return canonical addresses that identify exactly one configured mail account.
pub(crate) fn selectable_accounts(configured: &[AccountConfig]) -> HashSet<String> {
    let mut unique = HashMap::new();
    for account in configured {
        if let Ok(sender) = normalize_sender(&account.address) {
            unique
                .entry(sender.address)
                .and_modify(|single| *single = false)
                .or_insert(true);
        }
    }
    unique
        .into_iter()
        .filter_map(|(address, single)| single.then_some(address))
        .collect()
}

fn validate_accounts(accounts: &[String], configured: &[AccountConfig]) -> Result<(), String> {
    if accounts.is_empty() {
        return Ok(());
    }
    let available = selectable_accounts(configured);
    let mut seen = HashSet::new();
    for (index, address) in accounts.iter().enumerate() {
        let normalized = normalize_sender(address)
            .map_err(|_| format!("split_inboxes.accounts[{index}]: invalid address"))?;
        if *address != normalized.address || !available.contains(address) || !seen.insert(address) {
            return Err(format!(
                "split_inboxes.accounts[{index}]: expected a unique normalized configured address"
            ));
        }
    }
    Ok(())
}

/// Remove an account from the split selection when its mail account is removed.
pub(super) fn remove_account(doc: &mut DocumentMut, address: &str) {
    let Ok(normalized) = normalize_sender(address) else {
        return;
    };
    if let Some(accounts) = doc
        .get_mut("split_inboxes")
        .and_then(Item::as_table_like_mut)
        .and_then(|table| table.get_mut("accounts"))
        .and_then(Item::as_array_mut)
    {
        accounts.retain(|value| value.as_str() != Some(normalized.address.as_str()));
    }
}

/// Nonsecret settings for the selected accounts.
#[derive(Clone)]
pub struct SetupSettings {
    pub accounts: Vec<String>,
    pub daily_request_limit: u32,
    pub enable: bool,
}

impl fmt::Debug for SetupSettings {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("SetupSettings")
            .field("account_count", &self.accounts.len())
            .field("daily_request_limit", &self.daily_request_limit)
            .field("enable", &self.enable)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub enum SplitEdit {
    /// Turns the feature on or off in `config.toml`. `SetEnabled(true)` never grants
    /// consent: the daemon records consent only from its own disclosure step in a setup
    /// session.
    SetEnabled(bool),
    Cleanup {
        delete_key: bool,
        delete_data: bool,
    },
    Put {
        create: bool,
        definition: SplitDefinition,
    },
    Delete(SplitId),
    Reorder(Vec<SplitId>),
    Setup {
        record: SplitSetupRecord,
        settings: SetupSettings,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SplitConfigError {
    #[error("split configuration changed; reload before applying this edit")]
    Conflict,
    #[error("split definition was not found")]
    NotFound,
    #[error("{0}")]
    Invalid(String),
    #[error("{message} at line {line}, column {col}")]
    Parse {
        line: usize,
        col: usize,
        message: String,
    },
    #[error("split setup settings are incomplete or unsupported: {0:?}")]
    Activation(SplitPauseReason),
    #[error("split configuration I/O failed: {0}")]
    Io(#[from] std::io::Error),
}

impl SplitConfigError {
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::Io(_) => ErrorClass::Transient,
            _ => ErrorClass::Permanent,
        }
    }
}

fn checked(text: &str, path: &Path) -> Result<Config, SplitConfigError> {
    super::parse(text, path).map_err(|error| match error {
        ConfigError::Parse {
            line, col, message, ..
        } => SplitConfigError::Parse {
            line,
            col,
            // Split deserialization already redacts its diagnostic. Other TOML errors
            // can quote private data, and never belong in an edit response.
            message: if message.starts_with("invalid configuration at split_inboxes") {
                message
            } else {
                "configuration has invalid TOML".into()
            },
        },
        ConfigError::Invalid { message, .. } if message.starts_with("split_inboxes.") => {
            SplitConfigError::Invalid(message)
        }
        ConfigError::Io { source, .. } => SplitConfigError::Io(source),
        _ => SplitConfigError::Invalid("configuration is invalid".into()),
    })
}

/// Build an edit against the complete file revision without any filesystem mutation.
pub fn edit(
    text: &str,
    path: &Path,
    expected: &ConfigRevision,
    change: &SplitEdit,
) -> Result<String, SplitConfigError> {
    if ConfigRevision::from_bytes(text.as_bytes()) != *expected {
        return Err(SplitConfigError::Conflict);
    }
    let current = checked(text, path)?;
    if let SplitEdit::SetEnabled(enabled) = change {
        if *enabled {
            current
                .split_inboxes
                .validate_setup_settings()
                .map_err(SplitConfigError::Activation)?;
        }
        if current.split_inboxes.enabled == *enabled {
            return Ok(text.into());
        }
    }
    let mut document: DocumentMut = text
        .parse()
        .map_err(|_| SplitConfigError::Invalid("configuration is invalid".into()))?;
    if let SplitEdit::Cleanup { .. } = change {
        if current.split_inboxes.enabled {
            return Err(invalid("disable hosted sorting before cleanup"));
        }
        if !document.contains_key("split_inboxes") {
            return Ok(text.into());
        }
    }
    let section = document
        .entry("split_inboxes")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| invalid("expected a split_inboxes table"))?;
    apply_edit(section, &current.split_inboxes, change)?;
    if matches!(change, SplitEdit::Cleanup { .. }) && section.is_empty() {
        document.remove("split_inboxes");
    }
    let out = document.to_string();
    checked(&out, path)?;
    Ok(out)
}

fn apply_edit(
    table: &mut dyn TableLike,
    current: &SplitInboxes,
    change: &SplitEdit,
) -> Result<(), SplitConfigError> {
    match change {
        SplitEdit::SetEnabled(enabled) => set_value(table, "enabled", Value::from(*enabled)),
        SplitEdit::Cleanup {
            delete_key,
            delete_data,
        } => {
            if *delete_data {
                for field in ["enabled", "accounts", "daily_request_limit", "splits"] {
                    table.remove(field);
                }
            }
            if *delete_key {
                table.remove("setup");
            }
        }
        SplitEdit::Put { create, definition } => {
            put_definition(table, current, *create, definition)?
        }
        SplitEdit::Delete(id) => {
            let index = current
                .splits
                .iter()
                .position(|definition| definition.id == *id)
                .ok_or(SplitConfigError::NotFound)?;
            definitions(table)?.remove(index);
        }
        SplitEdit::Reorder(ids) => reorder(table, current, ids)?,
        SplitEdit::Setup { record, settings } => put_setup(table, current, record, settings)?,
    }
    Ok(())
}

fn invalid(message: &str) -> SplitConfigError {
    SplitConfigError::Invalid(format!("split_inboxes: {message}"))
}

fn definitions(table: &mut dyn TableLike) -> Result<DefinitionTables<'_>, SplitConfigError> {
    let item = table
        .entry("splits")
        .or_insert_with(|| Item::Value(Value::Array(Array::new())));
    match item {
        Item::ArrayOfTables(tables) => Ok(DefinitionTables::Tables(tables)),
        Item::Value(Value::Array(array)) => Ok(DefinitionTables::Inline(array)),
        _ => Err(invalid("splits must use an array of tables")),
    }
}

/// Edit both valid TOML array forms without converting away their comments or quoting.
enum DefinitionTables<'a> {
    Tables(&'a mut ArrayOfTables),
    Inline(&'a mut Array),
}

impl DefinitionTables<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Tables(tables) => tables.len(),
            Self::Inline(array) => array.len(),
        }
    }

    fn push(&mut self) {
        match self {
            Self::Tables(tables) => tables.push(Table::new()),
            Self::Inline(array) => array.push(Value::InlineTable(InlineTable::new())),
        }
    }

    fn get_mut(&mut self, index: usize) -> Result<&mut dyn TableLike, SplitConfigError> {
        let table = match self {
            Self::Tables(tables) => tables
                .get_mut(index)
                .map(|table| table as &mut dyn TableLike),
            Self::Inline(array) => array
                .get_mut(index)
                .and_then(Value::as_inline_table_mut)
                .map(|table| table as &mut dyn TableLike),
        };
        table.ok_or(SplitConfigError::NotFound)
    }

    fn remove(&mut self, index: usize) {
        match self {
            Self::Tables(tables) => {
                tables.remove(index);
            }
            Self::Inline(array) => {
                array.remove(index);
            }
        }
    }

    fn reorder(&mut self, indices: &[usize]) -> Result<(), SplitConfigError> {
        match self {
            Self::Tables(tables) => {
                let positions: Vec<_> = tables.iter().map(Table::position).collect();
                let mut ordered = ArrayOfTables::new();
                for (slot, index) in indices.iter().enumerate() {
                    let mut entry = tables
                        .get(*index)
                        .ok_or(SplitConfigError::NotFound)?
                        .clone();
                    entry.set_position(positions[slot]);
                    ordered.push(entry);
                }
                **tables = ordered;
            }
            Self::Inline(array) => {
                let original: Vec<_> = array.iter().cloned().collect();
                for (slot, index) in indices.iter().enumerate() {
                    let entry = original
                        .get(*index)
                        .ok_or(SplitConfigError::NotFound)?
                        .clone();
                    array.replace_formatted(slot, entry);
                }
            }
        }
        Ok(())
    }
}

fn put_definition(
    table: &mut dyn TableLike,
    current: &SplitInboxes,
    create: bool,
    definition: &SplitDefinition,
) -> Result<(), SplitConfigError> {
    validate_definition(definition).map_err(SplitConfigError::Invalid)?;
    let index = current
        .splits
        .iter()
        .position(|item| item.id == definition.id);
    match (create, index) {
        (true, Some(_)) => return Err(SplitConfigError::Conflict),
        (false, None) => return Err(SplitConfigError::NotFound),
        _ => {}
    }
    let mut items = definitions(table)?;
    let index = index.unwrap_or_else(|| {
        items.push();
        items.len() - 1
    });
    let entry = items.get_mut(index)?;
    for (key, value) in [
        ("id", definition.id.to_string()),
        ("name", definition.name.clone()),
        ("question", definition.question.trim().into()),
        ("filter", definition.filter.clone()),
    ] {
        set_value(entry, key, Value::from(value));
    }
    for (key, value) in [
        ("enabled", definition.enabled),
        ("hide_empty", definition.hide_empty),
        ("remove_from_unsorted", definition.remove_from_unsorted),
    ] {
        set_value(entry, key, Value::from(value));
    }
    Ok(())
}

fn reorder(
    table: &mut dyn TableLike,
    current: &SplitInboxes,
    ids: &[SplitId],
) -> Result<(), SplitConfigError> {
    let wanted: HashSet<_> = ids.iter().copied().collect();
    let existing: HashSet<_> = current
        .splits
        .iter()
        .map(|definition| definition.id)
        .collect();
    if ids.len() != current.splits.len() || wanted.len() != ids.len() || wanted != existing {
        return Err(invalid(
            "split order must be an exact identifier permutation",
        ));
    }
    if current
        .splits
        .iter()
        .map(|definition| definition.id)
        .eq(ids.iter().copied())
    {
        return Ok(());
    }
    let indices: Result<Vec<_>, _> = ids
        .iter()
        .map(|id| {
            current
                .splits
                .iter()
                .position(|definition| definition.id == *id)
                .ok_or(SplitConfigError::NotFound)
        })
        .collect();
    definitions(table)?.reorder(&indices?)
}

fn put_setup(
    table: &mut dyn TableLike,
    current: &SplitInboxes,
    record: &SplitSetupRecord,
    settings: &SetupSettings,
) -> Result<(), SplitConfigError> {
    if record.setup_version != 1
        || current
            .setup
            .as_ref()
            .is_some_and(|setup| setup.setup_version != 1)
    {
        return Err(SplitConfigError::Activation(
            SplitPauseReason::UnsupportedSetup,
        ));
    }
    validate_request_limit(settings.daily_request_limit).map_err(SplitConfigError::Invalid)?;
    if settings.enable && settings.accounts.is_empty() {
        return Err(invalid("enable requires a selected account"));
    }
    let mut accounts = Array::new();
    for address in &settings.accounts {
        accounts.push(address.as_str());
    }
    set_value(table, "accounts", Value::Array(accounts));
    set_value(
        table,
        "daily_request_limit",
        Value::from(i64::from(settings.daily_request_limit)),
    );
    set_value(table, "enabled", Value::from(settings.enable));
    put_setup_record(table, record)
}

fn put_setup_record(
    table: &mut dyn TableLike,
    record: &SplitSetupRecord,
) -> Result<(), SplitConfigError> {
    let setup = table
        .entry("setup")
        .or_insert_with(|| Item::Value(Value::InlineTable(InlineTable::new())))
        .as_table_like_mut()
        .ok_or_else(|| invalid("setup must be a table"))?;
    set_value(
        setup,
        "setup_version",
        Value::from(i64::from(record.setup_version)),
    );
    set_value(
        setup,
        "credential_backend",
        Value::from(record.credential_backend.as_str()),
    );
    set_value(
        setup,
        "credential_ref",
        Value::from(record.credential_ref.to_string()),
    );
    Ok(())
}

/// Keep original quoting and numeric spelling when the semantic value did not change.
fn set_value(table: &mut dyn TableLike, key: &str, mut next: Value) {
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        let same = match &next {
            Value::String(_) => old.as_str() == next.as_str(),
            Value::Integer(_) => old.as_integer() == next.as_integer(),
            Value::Float(_) => old.as_float() == next.as_float(),
            Value::Boolean(_) => old.as_bool() == next.as_bool(),
            Value::Array(array) => old.as_array().is_some_and(|old| {
                old.iter()
                    .map(Value::as_str)
                    .eq(array.iter().map(Value::as_str))
            }),
            _ => false,
        };
        if same {
            return;
        }
        *next.decor_mut() = old.decor().clone();
    }
    table.insert(key, Item::Value(next));
}

/// Replace under the caller's existing daemon/config lock. The DB is deliberately separate.
/// On any error after replacement the caller must reread authority, never roll back blindly.
pub fn commit(
    path: &Path,
    expected: &ConfigRevision,
    change: &SplitEdit,
) -> Result<ConfigRevision, SplitConfigError> {
    let target = resolve_target(path)?;
    let text = match std::fs::read_to_string(&target) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let out = edit(&text, &target, expected, change)?;
    if out != text {
        if let Some(parent) = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty() && !parent.is_dir())
        {
            create_private_dir(parent)?;
        }
        replace_private_atomic(&target, out.as_bytes())?;
    }
    Ok(ConfigRevision::from_bytes(out.as_bytes()))
}

fn resolve_target(path: &Path) -> Result<PathBuf, SplitConfigError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Ok(std::fs::canonicalize(path)?),
        Ok(_) => Ok(path.to_path_buf()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
#[path = "splits_tests.rs"]
mod tests;
