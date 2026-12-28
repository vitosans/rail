//! `rail daemon install|uninstall` in a temporary home; systemctl and launchctl are never run:
//! the commands that would run are logged to a file instead.

use super::{StopsDaemon, WORK_FILE_BACKEND, rail_cmd, stdout_of, write_config};

/// What the log holds before the commands of each step on Linux: the check that a user
/// service manager answers.
const PROBE: &str = "systemctl --user show --property=Version\n";

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn cmd(&self, args: &[&str]) -> std::process::Output {
        rail_cmd(&self.dir)
            .env("HOME", self.dir.path().join("home"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("xdg"))
            .env("RAIL_TEST_SERVICE_LOG", self.log())
            .args(args)
            .output()
            .unwrap()
    }

    fn log(&self) -> std::path::PathBuf {
        self.dir.path().join("service.log")
    }

    fn logged(&self) -> String {
        std::fs::read_to_string(self.log()).unwrap_or_default()
    }

    fn unit(&self) -> std::path::PathBuf {
        if cfg!(target_os = "macos") {
            self.dir
                .path()
                .join("home/Library/LaunchAgents/io.github.vitosans.rail.plist")
        } else {
            self.dir.path().join("xdg/systemd/user/rail.service")
        }
    }
}

#[test]
fn install_writes_the_unit_and_enables_it_without_touching_the_real_service_manager() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let out = home.cmd(&["daemon", "install"]);
    assert!(out.status.success(), "{out:?}");
    let text = std::fs::read_to_string(home.unit()).unwrap();
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_rail")).unwrap();
    assert!(text.contains(&exe.display().to_string()), "{text}");
    assert!(
        text.contains(&home.dir.path().join("config").display().to_string()),
        "{text}"
    );
    let stdout = stdout_of(&out);
    assert!(stdout.contains("Wrote "), "{stdout}");
    assert!(stdout.contains("starts at login"), "{stdout}");
    if cfg!(target_os = "linux") {
        assert_eq!(
            home.logged(),
            format!(
                "{PROBE}systemctl --user daemon-reload\nsystemctl --user enable --now rail.service\n"
            )
        );
    }
    let again = home.cmd(&["daemon", "install"]);
    assert!(again.status.success(), "{again:?}");
    assert!(
        stdout_of(&again).contains("already up to date"),
        "{again:?}"
    );
    assert_eq!(std::fs::read_to_string(home.unit()).unwrap(), text);
}

/// 1Password is the backend and the `op` the daemon would run is not there: install says so,
/// and still installs. (`op_path` names the missing file so that the test does not depend on
/// whether this machine has an `op` in a system directory.)
#[test]
fn install_warns_when_the_units_daemon_will_not_find_the_1password_cli() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let op = home.dir.path().join("nowhere/op");
    write_config(&home.dir, &onepassword_config(&op));
    let out = home.cmd(&["daemon", "install"]);
    assert!(out.status.success(), "{out:?}");
    assert!(home.unit().exists(), "the unit is still written");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("warning: "), "{stderr}");
    assert!(stderr.contains(&op.display().to_string()), "{stderr}");
    assert!(
        stderr.contains("cannot read secrets from 1Password"),
        "{stderr}"
    );
    assert!(stderr.contains("1Password's own package"), "{stderr}");
}

#[test]
fn install_does_not_warn_when_op_path_is_an_executable_file_or_1password_is_not_in_use() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let op = home.dir.path().join("op");
    std::fs::write(&op, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o700)).unwrap();
    write_config(&home.dir, &onepassword_config(&op));
    let out = home.cmd(&["daemon", "install"]);
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("cannot read secrets from 1Password"),
        "{stderr}"
    );
    // Issue #324: on macOS, and only there, 1Password in use brings the login-block warning.
    assert_eq!(
        stderr.contains("Full Disk Access"),
        cfg!(target_os = "macos"),
        "{stderr}"
    );

    write_config(&home.dir, WORK_FILE_BACKEND);
    let out = home.cmd(&["daemon", "install"]);
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("1Password"), "{stderr}");
}

/// Issue #201: an `op` that runs, in a directory the group can write to (as Homebrew's is). The
/// daemon refuses that `op_path`, so install warns and gives the daemon's reason.
#[test]
fn install_warns_when_the_daemon_would_refuse_op_path() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let shared = home.dir.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o775)).unwrap();
    let op = shared.join("op");
    std::fs::write(&op, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o700)).unwrap();
    write_config(&home.dir, &onepassword_config(&op));
    let out = home.cmd(&["daemon", "install"]);
    assert!(out.status.success(), "{out:?}");
    assert!(home.unit().exists(), "the unit is still written");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("warning: "), "{stderr}");
    assert!(stderr.contains(&op.display().to_string()), "{stderr}");
    assert!(stderr.contains("is refused"), "{stderr}");
    assert!(
        stderr.contains("is writable by group or others"),
        "{stderr}"
    );
}

fn onepassword_config(op: &std::path::Path) -> String {
    format!(
        "[general]\nsecrets = \"1password\"\n\n[onepassword]\nvault = \"Rail\"\nop_path = \"{}\"\n",
        op.display()
    )
}

#[test]
fn install_stops_a_daemon_that_is_already_running() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let _daemon = StopsDaemon(&home.dir);
    write_config(&home.dir, WORK_FILE_BACKEND);
    let started = rail_cmd(&home.dir)
        .env_remove("RAIL_TEST_IDLE_WITH_ACCOUNTS")
        .args(["account", "list"])
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let out = home.cmd(&["daemon", "install"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout_of(&out).contains("Stopped the running rail daemon"),
        "{out:?}"
    );
    let status = home.cmd(&["daemon", "status"]);
    assert_eq!(
        status.status.code(),
        Some(1),
        "only the unit's daemon may run now: {status:?}"
    );
}

#[test]
fn uninstall_removes_the_unit_and_is_idempotent() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let nothing = home.cmd(&["daemon", "uninstall"]);
    assert!(nothing.status.success(), "{nothing:?}");
    assert!(stdout_of(&nothing).contains("not installed"), "{nothing:?}");
    assert!(
        stdout_of(&nothing).contains("nothing to remove"),
        "{nothing:?}"
    );
    assert!(home.cmd(&["daemon", "install"]).status.success());
    std::fs::remove_file(home.log()).unwrap();
    let out = home.cmd(&["daemon", "uninstall"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!home.unit().exists());
    assert!(stdout_of(&out).contains("Removed "), "{out:?}");
    if cfg!(target_os = "linux") {
        assert_eq!(
            home.logged(),
            format!(
                "{PROBE}systemctl --user disable --now rail.service\nsystemctl --user daemon-reload\n"
            )
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_says_whether_the_login_unit_is_installed_and_enabled() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let _daemon = StopsDaemon(&home.dir);
    write_config(&home.dir, "[general]\nsecrets = \"file\"\n");
    let before = stdout_of(&home.cmd(&["doctor"]));
    assert!(
        before.contains("skip login    not installed; `rail daemon install`"),
        "{before}"
    );
    assert!(home.cmd(&["daemon", "install"]).status.success());
    let installed = stdout_of(&home.cmd(&["doctor"]));
    assert!(
        installed.contains("warn login    rail.service is installed but not enabled"),
        "{installed}"
    );
    let wants = home
        .dir
        .path()
        .join("xdg/systemd/user/default.target.wants");
    std::fs::create_dir_all(&wants).unwrap();
    std::os::unix::fs::symlink(home.unit(), wants.join("rail.service")).unwrap();
    let enabled = stdout_of(&home.cmd(&["doctor"]));
    assert!(
        enabled.contains("ok   login    rail.service is installed and enabled"),
        "{enabled}"
    );
    let text = std::fs::read_to_string(home.unit()).unwrap();
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_rail")).unwrap();
    assert!(!enabled.contains("1Password CLI"), "{enabled}");
    let moved = text.replace(&exe.display().to_string(), "/old/place/rail");
    std::fs::write(home.unit(), moved).unwrap();
    let stale = stdout_of(&home.cmd(&["doctor"]));
    // Not "does not run this binary": a unit that names it by another path differs only in
    // spelling.
    assert!(
        stale.contains(&format!(
            "warn login    rail.service differs from the unit this install would write (it would run {}",
            exe.display()
        )),
        "{stale}"
    );
    assert!(!stale.contains("does not run this rail binary"), "{stale}");
    assert!(
        stale.contains("run `rail daemon install` to update"),
        "{stale}"
    );
}

/// The same condition `rail daemon install` warns about, on a line beside the login row.
#[cfg(target_os = "linux")]
#[test]
fn doctor_says_when_the_installed_units_daemon_will_not_find_the_1password_cli() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let _daemon = StopsDaemon(&home.dir);
    let op = home.dir.path().join("nowhere/op");
    write_config(&home.dir, &onepassword_config(&op));
    let before = stdout_of(&home.cmd(&["doctor"]));
    assert!(before.contains("skip login    not installed"), "{before}");
    assert!(!before.contains("warn login"), "{before}");
    assert!(home.cmd(&["daemon", "install"]).status.success());
    let installed = stdout_of(&home.cmd(&["doctor"]));
    assert!(
        installed.contains("warn login    rail.service is installed but not enabled"),
        "{installed}"
    );
    let row = installed
        .lines()
        .find(|line| line.contains("cannot read secrets from 1Password"))
        .unwrap_or_else(|| panic!("{installed}"));
    assert!(row.starts_with("warn login    "), "{row}");
    assert!(row.contains(&op.display().to_string()), "{row}");
}

/// Secrets in a file, one account's client secret in 1Password, and an `op_path` the daemon
/// refuses added after the install: the unit is no longer current (its `PATH` would change),
/// and nothing else in doctor reports the refusal, so the row shows all the same.
#[cfg(target_os = "linux")]
#[test]
fn doctor_shows_a_refused_op_path_beside_a_unit_that_is_not_current() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("home")).unwrap();
    let _daemon = StopsDaemon(&home.dir);
    let config = "[general]\nsecrets = \"file\"\n\n[[accounts]]\nname = \"work\"\nkind = \"gmail\"\naddress = \"me@example.com\"\nclient_id = \"cid\"\nclient_secret = \"op://Rail/google/client_secret\"\n";
    write_config(&home.dir, config);
    assert!(home.cmd(&["daemon", "install"]).status.success());
    let op = home.dir.path().join("nowhere/op");
    write_config(
        &home.dir,
        &format!(
            "{config}\n[onepassword]\nvault = \"Rail\"\nop_path = \"{}\"\n",
            op.display()
        ),
    );

    let doctor = stdout_of(&home.cmd(&["doctor"]));

    assert!(
        doctor
            .contains("warn login    rail.service differs from the unit this install would write"),
        "{doctor}"
    );
    let row = doctor
        .lines()
        .find(|line| line.contains("cannot read secrets from 1Password"))
        .unwrap_or_else(|| panic!("{doctor}"));
    assert!(row.starts_with("warn login    `op_path`"), "{row}");
    assert!(row.contains(&op.display().to_string()), "{row}");
    assert!(row.contains("is refused"), "{row}");
}
