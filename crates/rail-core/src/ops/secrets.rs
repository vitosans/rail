//! `secrets.configure`: choose where tokens live and optionally move them.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::yes;
use crate::config::SecretsBackend;

/// There is deliberately no field for the `op` binary: which program Rail runs is chosen only
/// by the user, by hand, in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecretsConfigureRequest {
    /// `keyring`, `file` or `1password`.
    pub backend: SecretsBackend,
    /// 1Password only: the vault Rail keeps its items in. Required unless config already has one.
    #[serde(default)]
    pub vault: Option<String>,
    /// 1Password only: the account, when several are signed in.
    #[serde(default)]
    pub op_account: Option<String>,
    /// Copy every account's tokens to the new backend, check they read back, then delete the
    /// old copies. A failure part way leaves the old copies and the config as they were.
    #[serde(default = "yes")]
    pub migrate: bool,
    /// With `migrate`: also delete, from the new backend, every entry (tokens or a password)
    /// it already holds for a configured account that the current backend does not. Without
    /// it a move into a backend that holds such entries is refused, because they would win
    /// over, or add to, what is moved. The confirmation lists what is deleted.
    #[serde(default)]
    pub replace_destination: bool,
    /// Set only by a trusted front end after the user confirmed the change (see
    /// `auth::migrate::describe_switch` for the text to show). The daemon refuses any request
    /// that changes the backend, vault or account without it. Never offered to an agent.
    #[serde(default)]
    pub confirm: bool,
    /// The `plan` digest from the daemon's `NotConfirmed` refusal, which carried the text the
    /// person confirmed. A confirmed change without it, or with a stale one, is refused.
    #[serde(default)]
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecretsConfigureResponse {
    /// False when the settings were already in place and nothing was written.
    #[serde(default)]
    pub changed: bool,
    pub backend: SecretsBackend,
    pub previous: SecretsBackend,
    /// Addresses whose tokens were copied to the new backend.
    pub moved: Vec<String>,
    /// Addresses whose old copy could not be deleted after the move, or was not (moving to
    /// another store was not asked for).
    pub old_copies_kept: Vec<String>,
    /// Addresses whose tokens were already in the new store: the old and new settings name the
    /// same 1Password item, so nothing was moved or deleted.
    #[serde(default)]
    pub already_in_place: Vec<String>,
    pub config_path: PathBuf,
}
