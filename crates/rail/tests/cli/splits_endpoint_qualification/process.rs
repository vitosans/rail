//! Bounded file capture and process-group cleanup; no pipe readers or thread joins.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 128 * 1024;
const CLEANUP_LIMIT: Duration = Duration::from_secs(2);

pub(super) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    timed_out: bool,
    overflow: bool,
    read_failed: bool,
}

impl Output {
    pub fn assert_bounded(&self) {
        assert!(!self.timed_out, "fixture process meets its deadline");
        assert!(!self.overflow, "fixture process output stays bounded");
        assert!(!self.read_failed, "fixture output capture finishes");
    }

    pub fn assert_redacted(&self) {
        assert_redacted(&self.stdout, &[super::SECRET, super::URL_MARKER]);
        assert_redacted(&self.stderr, &[super::SECRET, super::URL_MARKER]);
    }
}

pub(super) fn assert_redacted(bytes: &[u8], markers: &[&str]) {
    for marker in markers {
        assert!(
            !bytes
                .windows(marker.len())
                .any(|part| part == marker.as_bytes()),
            "fixture diagnostics are redacted"
        );
    }
}

pub(super) struct Running {
    child: Option<Child>,
    stdout: File,
    stderr: File,
}

impl Running {
    pub fn spawn(mut command: Command) -> Self {
        let stdout = tempfile::tempfile().expect("private fixture stdout file");
        let stderr = tempfile::tempfile().expect("private fixture stderr file");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command
            .stdin(Stdio::null())
            .stdout(stdout.try_clone().expect("fixture stdout handle"))
            .stderr(stderr.try_clone().expect("fixture stderr handle"))
            .spawn()
            .expect("spawn isolated fixture process");
        Self {
            child: Some(child),
            stdout,
            stderr,
        }
    }

    pub fn wait(mut self, limit: Duration) -> Output {
        let deadline = Instant::now() + limit;
        let mut timed_out = false;
        while self.poll().is_none() {
            timed_out = Instant::now() >= deadline;
            if timed_out || oversized(&self.stdout) || oversized(&self.stderr) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.stop_group();
        let status = self
            .reap()
            .expect("fixture process reaped within cleanup deadline");
        self.child.take();
        let stdout = capture(&mut self.stdout);
        let stderr = capture(&mut self.stderr);
        Output {
            status,
            stdout: stdout.0,
            stderr: stderr.0,
            timed_out,
            overflow: stdout.1 || stderr.1,
            read_failed: stdout.2 || stderr.2,
        }
    }

    fn poll(&mut self) -> Option<ExitStatus> {
        self.child.as_mut()?.try_wait().ok().flatten()
    }

    fn stop_group(&mut self) {
        if let Some(child) = self.child.as_mut() {
            #[cfg(unix)]
            {
                use rustix::process::{Pid, Signal, kill_process_group};
                let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
            }
            let _ = child.kill();
        }
    }

    fn reap(&mut self) -> Option<ExitStatus> {
        let deadline = Instant::now() + CLEANUP_LIMIT;
        loop {
            if let Some(status) = self.poll() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.stop_group();
            let _ = self.reap();
        }
    }
}

fn oversized(file: &File) -> bool {
    file.metadata()
        .map_or(true, |metadata| metadata.len() > OUTPUT_LIMIT as u64)
}

fn capture(file: &mut File) -> (Vec<u8>, bool, bool) {
    let mut bytes = Vec::new();
    let read = file
        .seek(SeekFrom::Start(0))
        .and_then(|_| file.take(OUTPUT_LIMIT as u64 + 1).read_to_end(&mut bytes));
    let overflow = bytes.len() > OUTPUT_LIMIT;
    bytes.truncate(OUTPUT_LIMIT);
    (bytes, overflow, read.is_err())
}

#[cfg(unix)]
#[test]
fn split_endpoint_process_cleanup_is_bounded() {
    if let Ok(mode) = std::env::var("RAIL_ENDPOINT_PROCESS_CHILD") {
        run_cleanup_child(&mode);
        return;
    }
    for mode in ["hang", "fail"] {
        let running = Running::spawn(cleanup_command(mode));
        let group = rustix::process::Pid::from_child(running.child.as_ref().unwrap());
        let started = Instant::now();
        let output = running.wait(Duration::from_secs(2));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "whole process wait is bounded"
        );
        assert!(
            output.timed_out == (mode == "hang"),
            "timeout control is distinguished"
        );
        assert!(!output.status.success(), "negative child must fail");
        assert!(
            !output.overflow && !output.read_failed,
            "capture is bounded and readable"
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("DESCENDANT="),
            "inherited output holder started"
        );
        if mode == "fail" {
            assert_eq!(output.status.code(), Some(23));
        }
        output.assert_redacted();
        assert_group_gone(group);
    }
}

#[cfg(unix)]
fn cleanup_command(mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("cleanup test executable"));
    command
        .args([
            "--exact",
            "splits_endpoint_qualification::process::split_endpoint_process_cleanup_is_bounded",
            "--nocapture",
        ])
        .env("RAIL_ENDPOINT_PROCESS_CHILD", mode)
        .env("RUST_BACKTRACE", "0");
    command
}

#[cfg(unix)]
fn run_cleanup_child(mode: &str) {
    use std::io::Write;
    if mode == "holder" {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    // This deliberate descendant inherits the owned group and output handles.
    let mut child = cleanup_command("holder")
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn inherited output holder");
    println!("DESCENDANT={}", child.id());
    std::io::stdout().flush().expect("flush child identity");
    if mode == "fail" {
        std::process::exit(23);
    }
    std::thread::sleep(Duration::from_secs(60));
    let _ = child.kill();
    let deadline = Instant::now() + CLEANUP_LIMIT;
    while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn assert_group_gone(group: rustix::process::Pid) {
    let deadline = Instant::now() + CLEANUP_LIMIT;
    loop {
        if rustix::process::test_kill_process_group(group) == Err(rustix::io::Errno::SRCH) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "fixture descendant group was terminated"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
