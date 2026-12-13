//! Bounded CLI child capture and cleanup, shared by normal and failure paths.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// How long `rail daemon stop` may run before the guard kills it: 5 s more than the stop
/// itself waits for the daemon to exit, so a slow but healthy stop never fails a test.
const DAEMON_STOP_LIMIT: Duration =
    Duration::from_secs(rail_core::daemon::DAEMON_EXIT_TIMEOUT.as_secs() + 5);

/// How long a killed child may take to be reaped.
const KILL_WAIT: Duration = Duration::from_secs(2);

/// Runs `rail daemon stop` for `dir` when dropped, so a test that starts a daemon ends it,
/// even when the test fails half way. A stop that fails fails the test (see `run_cleanup`).
pub(super) struct StopsDaemon<'a>(pub(super) &'a tempfile::TempDir);

impl Drop for StopsDaemon<'_> {
    fn drop(&mut self) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rail"));
        super::isolated_env(&mut command, self.0);
        command.args(["daemon", "stop"]);
        run_cleanup(command, DAEMON_STOP_LIMIT);
    }
}

/// Runs a cleanup `command` for at most `limit`. A cleanup that cannot start, cannot be
/// waited on, outruns `limit` or exits with an error fails the test. While a test is already
/// failing it only writes the reason to stderr: a second panic during unwinding would abort
/// the whole test binary.
fn run_cleanup(mut command: Command, limit: Duration) {
    let name = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|part| part.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    let ended = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start: {error}"))
        .and_then(|child| end_within(child, limit))
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(format!("exited with {status}"))
            }
        });
    if let Err(failure) = ended {
        report(&format!("cleanup `{name}` failed: {failure}"));
    }
}

/// Fails the test with `failure`, or only writes it to stderr while a test is already
/// failing: a second panic during unwinding would abort the whole test binary.
fn report(failure: &str) {
    if std::thread::panicking() {
        // Stderr is the only place left to report to; a failed write has nowhere to go.
        let _ = writeln!(std::io::stderr(), "{failure}");
    } else {
        panic!("{failure}");
    }
}

/// Waits up to `limit` for `child` to exit. Past `limit`, or when it cannot be waited on,
/// the child is killed and the reason comes back.
fn end_within(mut child: Child, limit: Duration) -> Result<ExitStatus, String> {
    let ended = wait_within(&mut child, limit);
    if ended.is_err() {
        drop(KillsChild(Some(child)));
    }
    ended
}

fn wait_within(child: &mut Child, limit: Duration) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => return Err(format!("did not exit within {limit:?}")),
            Err(error) => return Err(format!("could not be waited on: {error}")),
        }
    }
}

/// The most a test keeps of one child stream: more output fails the test, so a runaway child
/// cannot fill memory.
const MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

/// Capture both pipes while the child runs and kill it if the deadline expires.
pub(super) fn finish_within(child: Child, limit: Duration) -> Output {
    let mut running = KillsChild(Some(child));
    let child = running.0.as_mut().unwrap();
    drop(child.stdin.take());
    let mut stdout_pipe = nonblocking(child.stdout.take());
    let mut stderr_pipe = nonblocking(child.stderr.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let deadline = Instant::now() + limit;
    loop {
        let status = child.try_wait().unwrap();
        let read_stdout = read_chunk(&mut stdout_pipe, &mut stdout);
        let read_stderr = read_chunk(&mut stderr_pipe, &mut stderr);
        if !read_stdout && !read_stderr {
            // A descendant may still hold a pipe open after the direct child exits.
            if let Some(status) = status {
                running.0.take();
                return Output {
                    status,
                    stdout,
                    stderr,
                };
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            Instant::now() < deadline,
            "child capture exceeded {limit:?}"
        );
    }
}

fn nonblocking<P: AsFd>(pipe: Option<P>) -> Option<P> {
    if let Some(pipe) = &pipe {
        rustix::io::ioctl_fionbio(pipe, true).expect("nonblocking child capture");
    }
    pipe
}

fn read_chunk(pipe: &mut Option<impl Read>, output: &mut Vec<u8>) -> bool {
    let Some(reader) = pipe else { return false };
    let mut chunk = [0; 8192];
    match reader.read(&mut chunk) {
        Ok(0) => {
            *pipe = None;
            false
        }
        Ok(count) => {
            assert!(
                output.len() + count <= MAX_CAPTURE_BYTES,
                "child output exceeded {MAX_CAPTURE_BYTES} bytes"
            );
            output.extend_from_slice(&chunk[..count]);
            true
        }
        Err(error) if error.kind() == ErrorKind::WouldBlock => false,
        Err(error) if error.kind() == ErrorKind::Interrupted => true,
        Err(error) => panic!("child capture failed: {error}"),
    }
}

#[test]
fn captures_both_streams_larger_than_pipe_capacity() {
    let child = Command::new("sh")
        .args([
            "-c",
            r#"emit() { printf '%s' "$1"; dd if=/dev/zero bs=65536 count=32 2>/dev/null; }
               emit O & emit E >&2; wait; exit 17"#,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = finish_within(child, Duration::from_secs(30));
    assert_eq!(out.status.code(), Some(17));
    for (stream, marker) in [(out.stdout, b'O'), (out.stderr, b'E')] {
        assert_eq!(stream.len(), 1 + 65536 * 32);
        assert_eq!(stream[0], marker);
        assert!(stream[1..].iter().all(|&byte| byte == 0));
    }
}

#[test]
fn capture_fails_once_a_stream_passes_the_output_limit() {
    let child = Command::new("head")
        .args(["-c", &(MAX_CAPTURE_BYTES + 1).to_string(), "/dev/zero"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Not `expect_err`: on failure it would print all 8 MiB of the captured output.
    let Err(failure) = std::panic::catch_unwind(|| finish_within(child, Duration::from_secs(30)))
    else {
        panic!("a stream over the limit fails the capture");
    };
    let message = panic_text(&*failure);
    assert!(message.starts_with("child output exceeded"), "{message}");
}

/// The message of a caught panic.
fn panic_text(failure: &(dyn std::any::Any + Send)) -> &str {
    failure
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| failure.downcast_ref::<&str>().copied())
        .unwrap_or_default()
}

/// A cleanup that never ends by itself: `sleep 30`.
fn endless() -> Command {
    let mut command = Command::new("sleep");
    command.arg("30");
    command
}

#[test]
fn ending_a_child_past_its_limit_kills_it_and_says_so() {
    let child = endless().spawn().unwrap();
    let pid = child.id().to_string();
    let started = Instant::now();

    let ended = end_within(child, Duration::from_millis(200));

    let waited = started.elapsed();
    assert!(waited < Duration::from_secs(10), "waited {waited:?}");
    assert_eq!(ended, Err("did not exit within 200ms".to_owned()));
    let probe = Command::new("kill")
        .args(["-0", &pid])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!probe.success(), "the child is gone");
}

#[test]
fn a_cleanup_past_its_limit_fails_the_test() {
    let cleanup =
        std::panic::AssertUnwindSafe(|| run_cleanup(endless(), Duration::from_millis(200)));
    let Err(failure) = std::panic::catch_unwind(cleanup) else {
        panic!("a cleanup past its limit fails the test");
    };
    let message = panic_text(&*failure);
    assert!(
        message.ends_with("failed: did not exit within 200ms"),
        "{message}"
    );
}

#[test]
fn a_cleanup_that_exits_with_an_error_fails_the_test() {
    let mut failing = Command::new("sh");
    failing.args(["-c", "exit 3"]);
    let cleanup = std::panic::AssertUnwindSafe(|| run_cleanup(failing, Duration::from_secs(10)));
    let Err(failure) = std::panic::catch_unwind(cleanup) else {
        panic!("a cleanup that exits with an error fails the test");
    };
    let message = panic_text(&*failure);
    assert!(
        message.ends_with("failed: exited with exit status: 3"),
        "{message}"
    );
}

#[test]
fn a_cleanup_that_fails_while_a_test_fails_keeps_the_first_panic() {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            run_cleanup(endless(), Duration::from_millis(200));
        }
    }
    // The closure cannot return, so `catch_unwind` can only give back the panic.
    let failure = std::panic::catch_unwind(|| {
        let _cleanup = Cleanup;
        panic!("the test's own failure");
    })
    .unwrap_err();
    assert_eq!(panic_text(&*failure), "the test's own failure");
}

/// Kills a spawned `rail` if the test fails before it is waited on. A killed child that is
/// not gone within `KILL_WAIT` fails the test (see `report`).
pub(super) struct KillsChild(pub(super) Option<std::process::Child>);

impl Drop for KillsChild {
    fn drop(&mut self) {
        let Some(child) = self.0.as_mut() else { return };
        // A kill that fails leaves the child running, and the wait below reports that.
        let _ = child.kill();
        if let Err(failure) = wait_within(child, KILL_WAIT) {
            report(&format!("a killed child {failure}"));
        }
    }
}
