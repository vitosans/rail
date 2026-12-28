//! Whether the daemon a login unit starts will find the 1Password CLI. The unit's `PATH` is
//! short on purpose (`SYSTEM_PATH` plus the directory of `op_path`), so an `op` the shell finds
//! (Homebrew's, say) may be missing there; `rail daemon install` and `rail doctor` say so.

use std::path::{Path, PathBuf};

use rail_core::auth::onepassword::check_op_path;
use rail_core::config::{Config, SecretsBackend};
use rail_core::ops::OP_REFERENCE_PREFIX;

use super::{Setup, environment, is_executable_file, shown};
use crate::cmd::account::report;
use crate::cmd::text::escape_field;

/// The program the daemon runs when `op_path` is not set.
const OP: &str = "op";

/// The daemon of a login unit needs the 1Password CLI and will not find it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MissingOp {
    /// The unit's `PATH`.
    pub unit_path: String,
    /// The configured `op_path`, when the daemon refuses it.
    pub op_path: Option<PathBuf>,
    /// Why the daemon refuses `op_path`.
    pub reason: Option<String>,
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

/// `None` when 1Password is not in use, or the daemon will find the CLI it runs: the configured
/// `op_path` if set, which must pass `check_op_path` (the daemon's own check; `Err` is its
/// reason), else an executable `op` in the `PATH` of `unit_environment`.
pub(crate) fn missing_op(
    unit_environment: &[(String, String)],
    config: &Config,
    is_executable: &dyn Fn(&Path) -> bool,
    check_op_path: &dyn Fn(&Path) -> Result<(), String>,
) -> Option<MissingOp> {
    if !uses_onepassword(config) {
        return None;
    }
    let unit_path = unit_environment
        .iter()
        .find(|(key, _)| key == "PATH")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    match config.onepassword.as_ref().and_then(|o| o.op_path.clone()) {
        // The daemon runs `op_path` and nothing else, and only when it passes its check.
        Some(path) => check_op_path(&path).err().map(|reason| MissingOp {
            unit_path,
            op_path: Some(path),
            reason: Some(reason),
        }),
        None => {
            let found = std::env::split_paths(&unit_path).any(|dir| is_executable(&dir.join(OP)));
            (!found).then_some(MissingOp {
                unit_path,
                op_path: None,
                reason: None,
            })
        }
    }
}

impl MissingOp {
    /// One line, in Rail's words: what is wrong, what it means, and the fix. With `op_path`
    /// set the daemon runs nothing else, so installing another `op` is no fix while it stays.
    pub(crate) fn message(&self) -> String {
        self.message_about("the daemon started at login")
    }

    /// `message` for a login unit that pins another config directory: its daemon reads
    /// another config, so the warning is about this one, not about that daemon.
    pub(crate) fn message_for_this_configuration(&self) -> String {
        self.message_about("a daemon started with this configuration")
    }

    fn message_about(&self, daemon: &str) -> String {
        let (cause, fix) = match &self.op_path {
            Some(path) => (
                format!(
                    "`op_path` under [onepassword] ({}) is refused: {}",
                    shown(path),
                    escape_field(
                        self.reason.as_deref().unwrap_or("it cannot be run"),
                        usize::MAX
                    )
                ),
                "remove `op_path` under [onepassword] when you switch to 1Password's own package (on macOS it puts a root-owned `op` in /usr/local/bin), or point it at an `op` in a directory only you can write",
            ),
            None => (
                format!(
                    "the login unit's PATH ({}) has no 1Password CLI (`op`)",
                    self.unit_path
                ),
                "install 1Password's own package (on macOS it puts a root-owned `op` in /usr/local/bin), or set `op_path` under [onepassword] to an `op` in a directory only you can write",
            ),
        };
        format!(
            "{cause}, so {daemon} cannot read secrets from 1Password and the accounts that need them will not sync; {fix}, then run `rail daemon install` again"
        )
    }
}

/// What `rail daemon install` says on macOS when 1Password is in use: the daemon launchd
/// starts may be refused the 1Password app's data (macOS never asks for it, and a new `rail`
/// binary is new to macOS), with the two ways out. `None` elsewhere.
pub(crate) fn login_block_warning(config: &Config, macos: bool) -> Option<&'static str> {
    (macos && uses_onepassword(config)).then_some(
        "macOS can keep the daemon started at login from the 1Password app's data after an install or upgrade of Rail (each new `rail` binary is new to macOS, which does not ask), and the accounts that need 1Password then stop syncing; if `rail doctor` reports that, run `rail daemon uninstall` and start Rail from a terminal, or give the `rail` binary Full Disk Access in System Settings > Privacy & Security and restart the daemon",
    )
}

/// `login_block_warning` for the config on disk and the platform Rail was built for.
pub(super) fn login_block_warning_for(setup: &Setup) -> color_eyre::Result<Option<&'static str>> {
    let (_, config) = rail_core::config::load_text_or_empty(&setup.paths.config_file())
        .map_err(|e| report(e.into()))?;
    Ok(login_block_warning(&config, cfg!(target_os = "macos")))
}

/// `missing_op` for the unit `setup` gives, the config on disk, the real file system and the
/// daemon's check of `op_path` for the installing user.
pub(super) fn for_setup(setup: &Setup) -> color_eyre::Result<Option<MissingOp>> {
    let (_, config) = rail_core::config::load_text_or_empty(&setup.paths.config_file())
        .map_err(|e| report(e.into()))?;
    Ok(missing_op(
        &environment(setup)?,
        &config,
        &is_executable_file,
        &|path| check_op_path(path, setup.uid).map(drop),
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

    /// `missing_op` on a file system whose only executable files are `executables`, with a
    /// daemon that accepts no `op_path`.
    fn check(text: &str, executables: &[&str]) -> Option<MissingOp> {
        check_with(text, executables, Err("it is refused".to_string()))
    }

    /// The same, with the daemon's verdict on a configured `op_path`.
    fn check_with(
        text: &str,
        executables: &[&str],
        verdict: Result<(), String>,
    ) -> Option<MissingOp> {
        let is_executable = |path: &Path| executables.iter().any(|e| Path::new(e) == path);
        missing_op(&unit_environment(), &config(text), &is_executable, &|_| {
            verdict.clone()
        })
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
                op_path: None,
                reason: None
            }
        );
        let message = missing.message();
        assert!(message.contains(UNIT_PATH), "{message}");
        assert!(
            message.contains("cannot read secrets from 1Password"),
            "{message}"
        );
        assert!(
            message.contains("install 1Password's own package"),
            "{message}"
        );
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

    /// The daemon's own check decides, not whether the file can be run.
    #[test]
    fn an_op_path_the_daemon_accepts_is_nothing_to_report() {
        let text = format!("{ONEPASSWORD}op_path = \"/home/me/bin/op\"\n");
        assert_eq!(check_with(&text, &[], Ok(())), None);
    }

    /// Issue #201: Homebrew's `op` is an executable file, and the daemon refuses it because a
    /// directory above it is group-writable. An `op` on the unit's `PATH` does not help: the
    /// daemon runs `op_path` and nothing else.
    #[test]
    fn an_op_path_the_daemon_refuses_is_reported_with_the_reason() {
        let text = format!("{ONEPASSWORD}op_path = \"/opt/homebrew/bin/op\"\n");
        let reason = "the directory /opt/homebrew/Caskroom is writable by group or others";
        let missing = check_with(
            &text,
            &["/opt/homebrew/bin/op", "/usr/bin/op"],
            Err(reason.to_string()),
        )
        .unwrap();
        assert_eq!(
            missing.op_path.as_deref(),
            Some(Path::new("/opt/homebrew/bin/op"))
        );
        assert_eq!(missing.reason.as_deref(), Some(reason));
        let message = missing.message();
        assert!(message.contains("/opt/homebrew/bin/op"), "{message}");
        assert!(message.contains("is refused"), "{message}");
        assert!(message.contains(reason), "{message}");
        assert!(
            message.contains("cannot read secrets from 1Password"),
            "{message}"
        );
        // Installing 1Password's package is not enough: the daemon keeps running `op_path`.
        assert!(
            message.contains(
                "remove `op_path` under [onepassword] when you switch to 1Password's own package"
            ),
            "{message}"
        );
        assert!(
            message.contains("or point it at an `op` in a directory only you can write"),
            "{message}"
        );
        assert!(
            !message.contains("install 1Password's own package"),
            "{message}"
        );
        assert!(
            message.ends_with("then run `rail daemon install` again"),
            "{message}"
        );
        assert!(!message.contains('\n'), "{message}");
    }

    /// The reason is the system's words in part (an error from the file system, a path).
    #[test]
    fn a_reason_with_a_control_character_is_shown_escaped() {
        let text = format!("{ONEPASSWORD}op_path = \"/home/me/bin/op\"\n");
        let missing = check_with(&text, &[], Err("the directory /a\nb is bad".to_string()));
        let message = missing.unwrap().message();
        assert!(message.contains("/a\\nb"), "{message}");
        assert!(!message.contains('\n'), "{message}");
    }

    /// Issue #324: on macOS the login daemon may be kept from 1Password; install says so.
    #[test]
    fn on_macos_with_1password_install_warns_of_the_block_and_both_ways_out() {
        let warning = login_block_warning(&config(ONEPASSWORD), true).unwrap();
        assert!(warning.contains("macOS"), "{warning}");
        assert!(warning.contains("install or upgrade"), "{warning}");
        assert!(warning.contains("rail daemon uninstall"), "{warning}");
        assert!(warning.contains("Full Disk Access"), "{warning}");
        assert!(!warning.contains('\n'), "{warning}");
        let reference = "[general]\nsecrets = \"file\"\n\n[[accounts]]\nname = \"work\"\nkind = \"gmail\"\naddress = \"me@example.com\"\nclient_id = \"cid\"\nclient_secret = \"op://Rail/google/client_secret\"\n";
        assert!(login_block_warning(&config(reference), true).is_some());
    }

    #[test]
    fn off_macos_or_without_1password_install_does_not_warn_of_the_block() {
        assert_eq!(login_block_warning(&config(ONEPASSWORD), false), None);
        let file = config("[general]\nsecrets = \"file\"\n");
        assert_eq!(login_block_warning(&file, true), None);
    }

    #[test]
    fn without_1password_nothing_is_reported_even_with_no_op_anywhere() {
        assert_eq!(check("[general]\nsecrets = \"file\"\n", &[]), None);
        assert_eq!(check("", &[]), None);
    }
}
