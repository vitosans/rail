//! A reader that closes `rail`'s stdout or stderr (`rail doctor | head`) ends it the way it
//! ends any Unix filter: by SIGPIPE, with no panic message (#292).

use std::os::unix::process::ExitStatusExt;
use std::process::{Output, Stdio};
use std::time::Duration;

use super::{StopsDaemon, finish_within, rail_cmd};

const SIGPIPE: i32 = 13;

/// A pipe nobody reads: the reader has left before `rail` starts, so nothing here is a race.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

fn run(dir: &tempfile::TempDir, args: &[&str], stdout: Stdio, stderr: Stdio) -> Output {
    let child = rail_cmd(dir)
        .args(args)
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .unwrap();
    finish_within(child, Duration::from_secs(30))
}

#[test]
fn a_closed_stdout_ends_rail_by_sigpipe_without_a_panic_message() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let out = run(&dir, &["doctor"], closed_pipe(), Stdio::piped());
    assert_eq!(out.status.signal(), Some(SIGPIPE), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("panic") && !stderr.contains("Broken pipe"),
        "{stderr}"
    );
}

/// `rail account list` without a config says how to start on stderr.
#[test]
fn a_closed_stderr_ends_rail_by_sigpipe_too() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let out = run(&dir, &["account", "list"], Stdio::piped(), closed_pipe());
    assert_eq!(out.status.signal(), Some(SIGPIPE), "{out:?}");
}

/// With a reader, the same commands end as they always did.
#[test]
fn an_open_pipe_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let out = run(&dir, &["doctor"], Stdio::piped(), Stdio::piped());
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("FAIL config"));
}
