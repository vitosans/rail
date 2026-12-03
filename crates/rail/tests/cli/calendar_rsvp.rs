//! `rail calendar queue | undo | retry` in the real binary, against a daemon whose account has
//! its calendar on and nothing queued: the empty note, a zone with no IANA name, a row the queue
//! does not hold, and an account the config does not name.

use super::{StopsDaemon, WORK_FILE_BACKEND, bounded, rail_cmd, stdout_of, write_config};

const ZONE: &str = "America/Los_Angeles";
/// A zone given as a POSIX rule, which has no IANA name to send to the daemon.
const POSIX_RULE: &str = "XST8XDT,M3.2.0,M11.1.0";
/// What Rail says when the system zone has no IANA name.
const NO_IANA_NAME: &str =
    "the system time zone has no IANA name; set TZ to one, such as TZ=America/Los_Angeles";

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn queue_with_nothing_waiting_says_so_on_stderr_and_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).env("TZ", ZONE).args(["calendar", "queue"]));
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert_eq!(stderr_of(&out), "No calendar changes are waiting.\n");
}

#[test]
fn queue_in_a_zone_with_no_iana_name_fails_with_the_tz_advice() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(
        rail_cmd(&dir)
            .env("TZ", POSIX_RULE)
            .args(["calendar", "queue"]),
    );
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains(NO_IANA_NAME),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn retry_of_a_row_not_queued_fails_and_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "retry", "r99"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("no queued change r99"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn undo_of_a_row_not_queued_fails_and_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "undo", "r99"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("no queued change r99"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn undo_of_a_negative_number_says_it_is_not_a_row() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "undo", "-3"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("not a queued change: -3"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn queue_for_an_account_not_in_the_config_fails_with_the_daemons_words() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out =
        bounded(
            rail_cmd(&dir)
                .env("TZ", ZONE)
                .args(["calendar", "queue", "--account", "nobody"]),
        );
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("no account named or addressed \"nobody\""),
        "{}",
        stderr_of(&out)
    );
}
