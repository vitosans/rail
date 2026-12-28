//! The install and uninstall steps against a fake service manager: every command is recorded,
//! none is run.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::ExitCode;
use std::time::Duration;

use super::flow::{
    check_started, install_with, put_in_place, remove, require_manager, write_unit_file,
};
use super::runner::{Outcome, Runner};
use super::*;

const PROBE: &str = "systemctl --user show --property=Version";
const ENABLE: &str = "systemctl --user enable --now rail.service";
const STATUS: &str = "systemctl --user --no-pager status rail.service";
const MAIN_PID: &str = "systemctl --user show --property=MainPID --value rail.service";

/// Records each command and answers with `answers` (success with no output otherwise);
/// `None` stands for a program that cannot be run.
#[derive(Default)]
struct Fake {
    ran: RefCell<Vec<String>>,
    answers: Vec<(&'static str, Option<Outcome>)>,
}

impl Fake {
    fn with(answers: Vec<(&'static str, Option<Outcome>)>) -> Self {
        Self {
            answers,
            ..Self::default()
        }
    }

    fn ran(self) -> Vec<String> {
        self.ran.into_inner()
    }
}

fn fails(stderr: &str) -> Option<Outcome> {
    Some(Outcome {
        ok: false,
        stdout: String::new(),
        stderr: stderr.into(),
    })
}

fn prints(stdout: &str) -> Option<Outcome> {
    Some(Outcome {
        ok: true,
        stdout: stdout.into(),
        stderr: String::new(),
    })
}

impl Runner for Fake {
    fn run(&self, command: &Cmd) -> std::io::Result<Outcome> {
        let shown = command.join(" ");
        self.ran.borrow_mut().push(shown.clone());
        match self.answers.iter().find(|(c, _)| *c == shown) {
            None => Ok(Outcome::success()),
            Some((_, Some(outcome))) => Ok(outcome.clone()),
            Some((_, None)) => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        }
    }
}

fn systemd_unit(root: &Path) -> Unit {
    let setup = Setup {
        exe: "/opt/rail/rail".into(),
        paths: Paths::all_in(&root.join("rail")),
        op_dir: None,
        home: root.join("home"),
        config_home: root.join("xdg"),
        uid: 1000,
    };
    systemd::unit(&setup).unwrap()
}

fn code(code: ExitCode) -> String {
    format!("{code:?}")
}

#[test]
fn putting_the_unit_in_place_twice_writes_one_file_and_enables_it_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let fake = Fake::default();
    put_in_place(&unit, &fake).unwrap();
    assert_eq!(std::fs::read_to_string(&unit.path).unwrap(), unit.text);
    put_in_place(&unit, &fake).unwrap();
    assert_eq!(std::fs::read_to_string(&unit.path).unwrap(), unit.text);
    assert_eq!(
        fake.ran(),
        [
            "systemctl --user daemon-reload",
            ENABLE,
            "systemctl --user daemon-reload",
            ENABLE
        ]
    );
}

#[test]
fn the_unit_is_0644_and_an_existing_directory_keeps_its_mode() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let units_dir = unit.path.parent().unwrap();
    std::fs::create_dir_all(units_dir).unwrap();
    std::fs::set_permissions(units_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    write_unit_file(&unit.path, &unit.text).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(units_dir), 0o755);
    assert_eq!(mode(&unit.path), 0o644);
    assert_eq!(
        std::fs::read_dir(units_dir).unwrap().count(),
        1,
        "no temp file left"
    );
}

#[test]
fn without_a_user_manager_nothing_is_installed_and_systemctl_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let fake = Fake::with(vec![(
        PROBE,
        fails("Failed to connect to bus: No medium found"),
    )]);
    let error = require_manager(&unit, &fake).err().unwrap().to_string();
    assert!(error.contains("nothing was installed"), "{error}");
    assert!(error.contains("no user service manager answers"), "{error}");
    assert!(
        error
            .contains("from outside Rail (the provider or the system): \"Failed to connect to bus"),
        "{error}"
    );
    assert!(!unit.path.exists());
}

#[test]
fn a_missing_systemctl_is_not_called_a_missing_user_manager() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let fake = Fake::with(vec![(PROBE, None)]);
    let error = require_manager(&unit, &fake).err().unwrap().to_string();
    assert!(error.contains("cannot be run here"), "{error}");
    assert!(error.contains("could not run `systemctl"), "{error}");
    assert!(
        !error.contains("no user service manager answers"),
        "{error}"
    );
}

#[test]
fn a_new_unit_that_cannot_be_enabled_is_removed_again() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let fake = Fake::with(vec![(ENABLE, fails("Unit rail.service has a bad setting"))]);
    let error = format!("{:?}", put_in_place(&unit, &fake).err().unwrap());
    assert!(error.contains("enable --now"), "{error}");
    assert!(
        error.contains("Unit rail.service has a bad setting"),
        "{error}"
    );
    assert!(!unit.path.exists());
    assert_eq!(
        fake.ran(),
        [
            "systemctl --user daemon-reload",
            ENABLE,
            "systemctl --user disable --now rail.service",
            "systemctl --user daemon-reload",
        ]
    );
}

#[test]
fn a_failed_reinstall_puts_the_previous_unit_back() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let old = unit.text.replace("/opt/rail/rail", "/old/rail");
    write_unit_file(&unit.path, &old).unwrap();
    let fake = Fake::with(vec![(ENABLE, fails("no"))]);
    assert!(put_in_place(&unit, &fake).is_err());
    assert_eq!(std::fs::read_to_string(&unit.path).unwrap(), old);
    assert_eq!(
        fake.ran(),
        [
            "systemctl --user daemon-reload",
            ENABLE,
            "systemctl --user daemon-reload"
        ],
        "the previous unit is not disabled"
    );
}

#[test]
fn removing_without_a_user_manager_still_removes_the_file_and_its_enable_link() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    put_in_place(&unit, &Fake::default()).unwrap();
    let marker = unit.enabled_marker.clone().unwrap();
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&unit.path, &marker).unwrap();
    let fake = Fake::with(vec![(PROBE, fails("Failed to connect to bus"))]);
    remove(&unit, &fake).unwrap();
    assert!(!unit.path.exists());
    assert!(std::fs::symlink_metadata(&marker).is_err());
    assert_eq!(fake.ran(), [PROBE]);
}

#[test]
fn a_failed_disable_is_reported_and_the_unit_still_removed() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    put_in_place(&unit, &Fake::default()).unwrap();
    let disable = "systemctl --user disable --now rail.service";
    let fake = Fake::with(vec![(disable, fails("Access denied"))]);
    remove(&unit, &fake).unwrap();
    assert!(!unit.path.exists());
    assert_eq!(
        fake.ran(),
        [PROBE, disable, "systemctl --user daemon-reload"]
    );
}

#[tokio::test]
async fn a_unit_whose_daemon_never_answers_is_reported_with_its_state() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let paths = Paths::all_in(dir.path());
    let fake = Fake::with(vec![(STATUS, prints("Active: failed (Result: exit-code)"))]);
    let exit = install_with(&paths, &unit, &fake, Some(Duration::from_millis(300)))
        .await
        .unwrap();
    assert_eq!(code(exit), code(ExitCode::from(1)));
    assert!(unit.path.exists(), "the unit stays installed");
    assert_eq!(
        fake.ran(),
        [PROBE, "systemctl --user daemon-reload", ENABLE, STATUS]
    );
}

#[tokio::test]
async fn the_unit_is_running_when_its_own_daemon_answers() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let paths = Paths::all_in(dir.path());
    let _daemon = crate::tui::test_util::daemon_ctx(&paths, None).await;
    let own = std::process::id().to_string();
    let fake = Fake::with(vec![(MAIN_PID, prints(&own))]);
    let exit = check_started(&paths, &unit, &fake, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(code(exit), code(ExitCode::SUCCESS));
    assert_eq!(fake.ran(), [MAIN_PID]);
}

#[tokio::test]
async fn a_daemon_another_command_started_in_between_is_not_taken_for_the_units() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let paths = Paths::all_in(dir.path());
    let _daemon = crate::tui::test_util::daemon_ctx(&paths, None).await;
    let fake = Fake::with(vec![(MAIN_PID, prints("0"))]);
    let exit = check_started(&paths, &unit, &fake, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(code(exit), code(ExitCode::from(1)));
}

#[test]
fn autostart_tells_missing_enabled_and_stale_units_apart() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    assert!(matches!(autostart(&unit), Autostart::NotInstalled));
    put_in_place(&unit, &Fake::default()).unwrap();
    assert!(matches!(
        autostart(&unit),
        Autostart::Installed {
            enabled: false,
            current: true,
            ..
        }
    ));
    let marker = unit.enabled_marker.clone().unwrap();
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&unit.path, &marker).unwrap();
    assert!(matches!(
        autostart(&unit),
        Autostart::Installed {
            enabled: true,
            current: true,
            ..
        }
    ));
    let moved = unit.text.replace("/opt/rail/rail", "/old/place/rail");
    std::fs::write(&unit.path, moved).unwrap();
    assert!(matches!(
        autostart(&unit),
        Autostart::Installed { current: false, .. }
    ));
}

fn refused_op_path() -> Option<op_check::MissingOp> {
    Some(op_check::MissingOp {
        unit_path: "/usr/bin:/bin".to_string(),
        op_path: Some("/opt/homebrew/bin/op".into()),
        reason: Some("the directory /opt/homebrew is writable by group or others".to_string()),
    })
}

/// Issue #297: an installed unit that pins another `RAIL_CONFIG_DIR` starts a daemon that
/// reads another config, so a refused `op_path` in this one is not about that daemon.
#[test]
fn a_refused_op_path_beside_a_unit_of_another_config_dir_is_about_this_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    let other = systemd_unit(&dir.path().join("other"));
    std::fs::create_dir_all(unit.path.parent().unwrap()).unwrap();
    std::fs::write(&unit.path, &other.text).unwrap();
    let state = autostart(&unit);
    assert!(matches!(state, Autostart::Installed { current: false, .. }));

    let row = op_row(&unit, &state, refused_op_path());
    assert!(row.starts_with("\nwarn login    `op_path`"), "{row}");
    assert!(
        row.contains("so a daemon started with this configuration cannot read secrets"),
        "{row}"
    );
    assert!(!row.contains("the daemon started at login"), "{row}");
}

/// A unit that differs in something else (here the binary) still starts a daemon with this
/// config, and so does a current one.
#[test]
fn a_refused_op_path_beside_a_unit_of_this_config_dir_is_about_the_login_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let unit = systemd_unit(dir.path());
    put_in_place(&unit, &Fake::default()).unwrap();
    for text in [
        unit.text.clone(),
        unit.text.replace("/opt/rail/rail", "/old/place/rail"),
    ] {
        std::fs::write(&unit.path, text).unwrap();
        let row = op_row(&unit, &autostart(&unit), refused_op_path());
        assert!(
            row.contains("so the daemon started at login cannot read secrets"),
            "{row}"
        );
    }
    assert_eq!(
        op_row(&unit, &Autostart::NotInstalled, refused_op_path()),
        ""
    );
}

#[test]
fn the_pinned_config_dir_is_read_from_a_systemd_unit_and_a_launchd_agent() {
    let dir = tempfile::tempdir().unwrap();
    let setup = |root: &str| Setup {
        exe: "/opt/rail/rail".into(),
        paths: Paths::all_in(&dir.path().join(root)),
        op_dir: None,
        home: dir.path().join("home"),
        config_home: dir.path().join("xdg"),
        uid: 1000,
    };
    for unit in [systemd::unit, launchd::unit] {
        let (one, two) = (unit(&setup("one")).unwrap(), unit(&setup("two")).unwrap());
        let pinned = pinned_config_dir(&one.text).unwrap();
        assert!(pinned.contains("one"), "{pinned}");
        assert!(!pinned.contains("RAIL_DATA_DIR"), "{pinned}");
        assert_ne!(pinned_config_dir(&two.text), Some(pinned));
    }
    assert_eq!(
        pinned_config_dir("[Service]\nExecStart=/opt/rail/rail\n"),
        None
    );
}

#[test]
fn the_doctor_line_for_a_config_that_does_not_load_is_one_line() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), "[general\nbroken = ").unwrap();
    let line = autostart_line(&paths);
    assert!(line.starts_with("skip login    cannot tell: "), "{line}");
    assert!(!line.contains('\n'), "{line}");
}

#[test]
fn a_path_with_a_control_character_is_refused_and_shown_escaped() {
    let error = text_of(Path::new("/a\nb")).err().unwrap().to_string();
    assert!(error.contains("/a\\nb"), "{error}");
    assert!(!error.contains('\n'), "{error}");
}

/// The launchd domain (`gui/<uid>`) is the running user's: the uid comes from the process, not
/// from the owner of `HOME`. Here `HOME` is `/`, owned by root, as a `sudo -E` or a shared home
/// would give.
#[test]
fn the_uid_is_the_running_users_not_the_owner_of_home() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let setup = setup_in(&paths, "/".into(), "/.config".into()).unwrap();
    let mine = std::fs::metadata(dir.path()).unwrap().uid();
    assert_eq!(
        setup.uid, mine,
        "the test's own files are the running user's"
    );
    assert_eq!(setup.uid, rustix::process::getuid().as_raw());
}

/// A stand-in for an installed `rail`: `<root>/Cellar/rail/<version>/bin/rail`, executable.
/// Returns its canonical path.
fn versioned_binary(root: &Path, version: &str) -> PathBuf {
    let bin = root.join("Cellar/rail").join(version).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("rail");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::canonicalize(exe).unwrap()
}

/// A directory `<root>/<name>` whose `rail` is a symlink to `target`.
fn dir_linking_to(root: &Path, name: &str, target: &Path) -> PathBuf {
    let dir = std::fs::canonicalize(root).unwrap().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(target, dir.join("rail")).unwrap();
    dir
}

fn path_of(dirs: &[&Path]) -> std::ffi::OsString {
    std::env::join_paths(dirs).unwrap()
}

/// Homebrew and Nix profiles: `rail` on `PATH` is a symlink into a versioned directory that an
/// upgrade removes. The unit records the symlink, so it still runs after the upgrade.
#[test]
fn a_symlink_on_path_into_a_versioned_directory_is_what_the_unit_records() {
    let dir = tempfile::tempdir().unwrap();
    let canonical = versioned_binary(dir.path(), "0.11.0");
    let bin = dir_linking_to(dir.path(), "bin", &canonical);
    let path = path_of(&[Path::new("/nonexistent/bin"), &bin]);

    let recorded = exe_to_record(&canonical, Some(&path), current_uid());

    let stable = bin.join("rail");
    assert_eq!(recorded, stable);
    let setup = Setup {
        exe: recorded,
        paths: Paths::all_in(&dir.path().join("rail")),
        op_dir: None,
        home: dir.path().join("home"),
        config_home: dir.path().join("xdg"),
        uid: 1000,
    };
    let stable = stable.to_str().unwrap();
    let canonical = canonical.to_str().unwrap();
    for unit in [
        systemd::unit(&setup).unwrap(),
        launchd::unit(&setup).unwrap(),
    ] {
        assert!(unit.text.contains(stable), "{}", unit.text);
        assert!(!unit.text.contains(canonical), "{}", unit.text);
    }
}

/// After an upgrade through the same symlink the unit a newer binary would write is the one
/// already installed, so `rail doctor` reads it as current.
#[test]
fn a_unit_installed_through_a_symlink_is_current_after_an_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let old = versioned_binary(dir.path(), "0.11.0");
    let bin = dir_linking_to(dir.path(), "bin", &old);
    let path = path_of(&[&bin]);
    let unit_for = |exe: PathBuf| {
        systemd::unit(&Setup {
            exe,
            paths: Paths::all_in(&dir.path().join("rail")),
            op_dir: None,
            home: dir.path().join("home"),
            config_home: dir.path().join("xdg"),
            uid: 1000,
        })
        .unwrap()
    };
    let installed = unit_for(exe_to_record(&old, Some(&path), current_uid()));
    std::fs::create_dir_all(installed.path.parent().unwrap()).unwrap();
    std::fs::write(&installed.path, &installed.text).unwrap();

    let new = versioned_binary(dir.path(), "0.12.0");
    std::fs::remove_file(bin.join("rail")).unwrap();
    std::os::unix::fs::symlink(&new, bin.join("rail")).unwrap();
    std::fs::remove_dir_all(dir.path().join("Cellar/rail/0.11.0")).unwrap();
    let upgraded = unit_for(exe_to_record(&new, Some(&path), current_uid()));

    assert!(matches!(
        autostart(&upgraded),
        Autostart::Installed { current: true, .. }
    ));
}

#[test]
fn the_first_rail_on_path_being_another_binary_records_the_canonical_path() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    let other = versioned_binary(dir.path(), "0.11.0");
    let first = dir_linking_to(dir.path(), "first", &other);
    let second = dir_linking_to(dir.path(), "second", &running);
    let path = path_of(&[&first, &second]);

    assert_eq!(exe_to_record(&running, Some(&path), current_uid()), running);
}

#[test]
fn no_rail_on_path_records_the_canonical_path() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();

    assert_eq!(exe_to_record(&running, None, current_uid()), running);
    assert_eq!(
        exe_to_record(&running, Some(OsStr::new("")), current_uid()),
        running
    );
    assert_eq!(
        exe_to_record(&running, Some(&path_of(&[&empty])), current_uid()),
        running
    );
}

/// A relative entry is never recorded, even when its `rail` is the running binary: the unit
/// would run it from another working directory.
#[test]
fn a_relative_path_entry_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    // Relative to the test's working directory, where no `rail` is; `.` and the empty entry
    // (which a shell reads as `.`) are the usual cases.
    let relative = path_of(&[Path::new("."), Path::new(""), Path::new("bin")]);
    assert_eq!(
        exe_to_record(&running, Some(&relative), current_uid()),
        running
    );

    let bin = dir_linking_to(dir.path(), "bin", &running);
    let then_absolute = path_of(&[Path::new("."), Path::new("bin"), &bin]);
    assert_eq!(
        exe_to_record(&running, Some(&then_absolute), current_uid()),
        bin.join("rail")
    );
}

#[test]
fn a_rail_on_path_that_cannot_run_or_is_dangling_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("rail"), "notes").unwrap();
    std::fs::set_permissions(plain.join("rail"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let folder = root.join("folder");
    std::fs::create_dir_all(folder.join("rail")).unwrap();
    let dangling = dir_linking_to(dir.path(), "dangling", &root.join("gone/rail"));
    let bin = dir_linking_to(dir.path(), "bin", &running);
    let path = path_of(&[&plain, &folder, &dangling, &bin]);

    assert_eq!(
        exe_to_record(&running, Some(&path), current_uid()),
        bin.join("rail")
    );
}

/// Issue #297: an execute bit for someone else is not enough. The owner of a 0611 file cannot
/// run it, so the shell passes it over, and so does the unit.
#[test]
fn a_rail_on_path_the_installing_user_cannot_execute_is_skipped() {
    if current_uid() == 0 {
        return; // root may execute a file with any execute bit
    }
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let others = root.join("others");
    std::fs::create_dir_all(&others).unwrap();
    std::fs::write(others.join("rail"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(others.join("rail"), std::fs::Permissions::from_mode(0o611)).unwrap();
    let bin = dir_linking_to(dir.path(), "bin", &running);
    let path = path_of(&[&others, &bin]);

    assert!(!is_executable_file(&others.join("rail")));
    assert_eq!(
        exe_to_record(&running, Some(&path), current_uid()),
        bin.join("rail")
    );
}

/// A `PATH` entry that cannot go into a unit must not make install fail where the canonical
/// path would have worked: a control character is refused by both units.
#[test]
fn a_path_entry_no_unit_can_hold_gives_way_to_the_canonical_path() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    let bin = dir_linking_to(dir.path(), "new\nline", &running);
    let path = path_of(&[&bin]);

    assert_eq!(exe_to_record(&running, Some(&path), current_uid()), running);
}

/// systemd refuses quotes, backslashes and glob characters in a program path; launchd does not.
#[test]
fn a_path_entry_systemd_refuses_gives_way_to_the_canonical_path_on_linux() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    for name in [
        "my [bin]",
        "it's",
        "star*",
        "what?",
        "back\\slash",
        "quo\"te",
    ] {
        let bin = dir_linking_to(dir.path(), name, &running);
        let path = path_of(&[&bin]);
        let expected = if cfg!(target_os = "macos") {
            bin.join("rail")
        } else {
            running.clone()
        };
        assert_eq!(
            exe_to_record(&running, Some(&path), current_uid()),
            expected,
            "{name}"
        );
    }
}

/// When neither path fits, the canonical one is still what is recorded, and the unit refuses it
/// with the error it always gave.
#[test]
fn a_canonical_path_no_unit_can_hold_is_still_recorded_and_refused_by_the_unit() {
    let dir = tempfile::tempdir().unwrap();
    let odd = dir.path().join("new\nline");
    let running = versioned_binary(&odd, "0.12.0");
    let bin = dir_linking_to(dir.path(), "bin", &running);
    let path = path_of(&[&bin]);

    // The symlink fits, so it is recorded: the unit then never names the odd directory.
    assert_eq!(
        exe_to_record(&running, Some(&path), current_uid()),
        bin.join("rail")
    );
    assert_eq!(exe_to_record(&running, None, current_uid()), running);
    assert!(text_of(&running).is_err());
}

/// A `rail` on `PATH` in a directory other people can write is not recorded: they could point
/// it at their own program later, and the unit runs what it names at every login.
#[test]
fn a_path_entry_others_can_redirect_gives_way_to_the_canonical_path() {
    let dir = tempfile::tempdir().unwrap();
    let running = versioned_binary(dir.path(), "0.12.0");
    let bin = dir_linking_to(dir.path(), "bin", &running);
    let path = path_of(&[&bin]);
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        exe_to_record(&running, Some(&path), current_uid()),
        bin.join("rail")
    );

    // The binary is below the system temp directory, which is sticky where others can write
    // it: that lets no one redirect the binary, so it covers none of these.
    for mode in [0o775, 0o707, 0o777] {
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            exe_to_record(&running, Some(&path), current_uid()),
            running,
            "{mode:o}"
        );
    }
}

/// A group-writable directory above the binary covers a shared `bin` only when the group's
/// other members can get to it: not below a home closed to them.
#[test]
fn a_group_writable_directory_in_a_closed_home_does_not_cover_a_shared_path_entry() {
    // Below `/tmp`, and 0755: everyone can traverse every directory above `home`.
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let mode = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(dir.path(), 0o755);
    let home = dir.path().join("home");
    let running = versioned_binary(&home, "0.12.0");
    mode(&home.join("Cellar"), 0o775);
    let shared = dir_linking_to(dir.path(), "shared", &running);
    mode(&shared, 0o775);
    let path = path_of(&[&shared]);

    mode(&home, 0o700);
    assert_eq!(exe_to_record(&running, Some(&path), current_uid()), running);
    mode(&home, 0o755);
    assert_eq!(
        exe_to_record(&running, Some(&path), current_uid()),
        shared.join("rail")
    );
}
