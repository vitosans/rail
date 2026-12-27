//! Whether the daemon a login unit starts will find the 1Password CLI. The unit's `PATH` is
//! short on purpose (`SYSTEM_PATH` plus the directory of `op_path`), so an `op` the shell finds
//! (Homebrew's, say) may be missing there; `rail daemon install` and `rail doctor` say so.

use std::path::{Path, PathBuf};

use rail_core::config::{Config, SecretsBackend};
use rail_core::ops::OP_REFERENCE_PREFIX;

use super::{Setup, environment, is_executable_file, shown};
use crate::cmd::account::report;

/// The program the daemon runs when `op_path` is not set.
const OP: &str = "op";

/// The daemon of a login unit needs the 1Password CLI and will not find it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MissingOp {
    /// The unit's `PATH`.
    pub unit_path: String,
    /// The configured `op_path`, when it is the one that cannot be run.
    pub op_path: Option<PathBuf>,
}

/// Whether `config` needs the 1Password CLI: it is the secrets backend, or an account's client
/// secret is an `op://` reference (a preset cannot carry one; it is copied into the account).
pub(crate) fn uses_onepassword(config: &Config) -> bool {
    config.general.secrets == SecretsBackend::OnePassword
        || config.accounts.iter().any(|account| {
            account
                .client_secret
                .as_deref()
                .is_some_and(|secret| secret.starts_with(OP_REFERENCE_PREFIX))
        })
}

/// `None` when 1Password is not in use, or the CLI the daemon will run is an executable file:
/// the configured `op_path` if set, else the first `op` in the `PATH` of `unit_environment`.
pub(crate) fn missing_op(
    unit_environment: &[(String, String)],
    config: &Config,
    is_executable: &dyn Fn(&Path) -> bool,
) -> Option<MissingOp> {
    if !uses_onepassword(config) {
        return None;
    }
    let unit_path = unit_environment
        .iter()
        .find(|(key, _)| key == "PATH")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let op_path = config.onepassword.as_ref().and_then(|o| o.op_path.clone());
    let found = match &op_path {
        // The daemon runs `op_path` and nothing else (and refuses a relative one).
        Some(path) => path.is_absolute() && is_executable(path),
        None => std::env::split_paths(&unit_path).any(|dir| is_executable(&dir.join(OP))),
    };
    (!found).then_some(MissingOp { unit_path, op_path })
}

impl MissingOp {
    /// One line, in Rail's words: what is wrong, what it means, and the fix.
    pub(crate) fn message(&self) -> String {
        let cause = match &self.op_path {
            Some(path) => format!(
                "`op_path` under [onepassword] ({}) is not an executable file",
                shown(path)
            ),
            None => format!(
                "the login unit's PATH ({}) has no 1Password CLI (`op`)",
                self.unit_path
            ),
        };
        format!(
            "{cause}, so the daemon started at login cannot read secrets from 1Password and the accounts that need them will not sync; install 1Password's own package (on macOS it puts a root-owned `op` in /usr/local/bin), or set `op_path` under [onepassword] to an `op` in a directory only you can write, then run `rail daemon install` again"
        )
    }
}

/// `missing_op` for the unit `setup` gives, the config on disk and the real file system.
pub(super) fn for_setup(setup: &Setup) -> color_eyre::Result<Option<MissingOp>> {
    let (_, config) = rail_core::config::load_text_or_empty(&setup.paths.config_file())
        .map_err(|e| report(e.into()))?;
    Ok(missing_op(
        &environment(setup)?,
        &config,
        &is_executable_file,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONEPASSWORD: &str =
        "[general]\nsecrets = \"1password\"\n\n[onepassword]\nvault = \"Rail\"\n";
    const UNIT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

    fn config(text: &str) -> Config {
        rail_core::config::parse(text, Path::new("config.toml")).unwrap()
    }

    fn unit_environment() -> Vec<(String, String)> {
        vec![
            (
                "RAIL_CONFIG_DIR".to_string(),
                "/home/me/.config/rail".to_string(),
            ),
            ("PATH".to_string(), UNIT_PATH.to_string()),
        ]
    }

    /// `missing_op` on a file system whose only executable files are `executables`.
    fn check(text: &str, executables: &[&str]) -> Option<MissingOp> {
        let is_executable = |path: &Path| executables.iter().any(|e| Path::new(e) == path);
        missing_op(&unit_environment(), &config(text), &is_executable)
    }

    #[test]
    fn the_backend_or_an_op_reference_means_1password_is_in_use() {
        assert!(uses_onepassword(&config(ONEPASSWORD)));
        let reference = "[general]\nsecrets = \"file\"\n\n[[accounts]]\nname = \"work\"\nkind = \"gmail\"\naddress = \"me@example.com\"\nclient_id = \"cid\"\nclient_secret = \"op://Rail/google/client_secret\"\n";
        assert!(uses_onepassword(&config(reference)));
        let plain = reference.replace("op://Rail/google/client_secret", "sec");
        assert!(!uses_onepassword(&config(&plain)));
        assert!(!uses_onepassword(&Config::default()));
    }

    #[test]
    fn no_op_on_the_unit_path_and_no_op_path_is_reported_with_the_path() {
        // Homebrew's op: the shell finds it, the unit does not.
        let missing = check(ONEPASSWORD, &["/opt/homebrew/bin/op"]).unwrap();
        assert_eq!(
            missing,
            MissingOp {
                unit_path: UNIT_PATH.to_string(),
                op_path: None
            }
        );
        let message = missing.message();
        assert!(message.contains(UNIT_PATH), "{message}");
        assert!(
            message.contains("cannot read secrets from 1Password"),
            "{message}"
        );
        assert!(message.contains("1Password's own package"), "{message}");
        assert!(message.contains("/usr/local/bin"), "{message}");
        assert!(message.contains("op_path"), "{message}");
        assert!(!message.contains('\n'), "{message}");
    }

    #[test]
    fn an_op_reference_with_another_backend_is_reported_too() {
        let reference = "[general]\nsecrets = \"file\"\n\n[[accounts]]\nname = \"work\"\nkind = \"gmail\"\naddress = \"me@example.com\"\nclient_id = \"cid\"\nclient_secret = \"op://Rail/google/client_secret\"\n";
        assert!(check(reference, &[]).is_some());
    }

    #[test]
    fn an_op_on_the_unit_path_is_nothing_to_report() {
        assert_eq!(check(ONEPASSWORD, &["/usr/bin/op"]), None);
        assert_eq!(check(ONEPASSWORD, &["/usr/local/bin/op"]), None);
    }

    #[test]
    fn an_op_path_that_is_an_executable_file_is_nothing_to_report() {
        let text = format!("{ONEPASSWORD}op_path = \"/home/me/bin/op\"\n");
        assert_eq!(check(&text, &["/home/me/bin/op"]), None);
    }

    /// The daemon runs `op_path` and nothing else, so an `op` on the unit's `PATH` does not help.
    #[test]
    fn an_op_path_that_is_not_an_executable_file_is_reported_by_name() {
        let text = format!("{ONEPASSWORD}op_path = \"/home/me/bin/op\"\n");
        let missing = check(&text, &["/usr/bin/op"]).unwrap();
        assert_eq!(
            missing.op_path.as_deref(),
            Some(Path::new("/home/me/bin/op"))
        );
        let message = missing.message();
        assert!(message.contains("/home/me/bin/op"), "{message}");
        assert!(
            message.contains("cannot read secrets from 1Password"),
            "{message}"
        );
        assert!(!message.contains('\n'), "{message}");

        let relative = format!("{ONEPASSWORD}op_path = \"op\"\n");
        assert!(check(&relative, &["op", "/usr/bin/op"]).is_some());
    }

    #[test]
    fn without_1password_nothing_is_reported_even_with_no_op_anywhere() {
        assert_eq!(check("[general]\nsecrets = \"file\"\n", &[]), None);
        assert_eq!(check("", &[]), None);
    }
}
