//! macOS and Linux PTY driver with explicit EOF, terminal restoration and cleanup.

use rustix::process::{
    Pid, Signal, getpgid, kill_process, kill_process_group, test_kill_process,
    test_kill_process_group,
};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::{fs::FileExt, process::CommandExt};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::e01_screen::{Screen, screen};

#[path = "splits_e01_capture.rs"]
mod evidence;
#[path = "splits_e01_terminal/guarded_binary.rs"]
mod guarded_binary;
#[path = "splits_e01_observer.rs"]
pub(super) mod observer;
#[path = "splits_e01_terminal/wrapper.rs"]
mod wrapper;
use evidence::ansi_chunks;
pub(super) use guarded_binary::GuardedBinary;

const LIMIT: Duration = Duration::from_secs(30);
const CLEANUP_LIMIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

#[test]
fn split_pty_capture_preserves_style_and_rejects_raw_secrets() {
    let raw = b"\x1b[31mred\x1b[0m";
    assert_eq!(
        ansi_chunks(raw, &[], 0),
        [(0, "1b5b33316d7265641b5b306d".into())]
    );
    let secrets = vec!["qa-raw-secret-08".to_owned()];
    let rejected =
        std::panic::catch_unwind(|| ansi_chunks(b"\x1b[31mqa-raw-secret-08\x1b[0m", &secrets, 0));
    assert!(rejected.is_err(), "scan must precede encoding or redaction");
}

#[test]
fn split_pty_capture_bounds_and_orders_stream_chunks() {
    let raw = vec![b'x'; 4097];
    let chunks = ansi_chunks(&raw, &[], 0);
    assert_eq!(chunks[0], (0, "78".repeat(4096)));
    assert_eq!(chunks[1], (4096, "78".into()));
    assert_eq!(chunks.len(), 2);
    assert_eq!(ansi_chunks(&raw, &[], 4096), [(4096, "78".into())]);
    assert!(ansi_chunks(&raw, &[], raw.len()).is_empty());
    let oversized = vec![0; MAX_OUTPUT + 1];
    assert!(std::panic::catch_unwind(|| ansi_chunks(&oversized, &[], 0)).is_err());
}

pub(super) struct Terminal {
    child: Child,
    keys: Option<ChildStdin>,
    output: Vec<u8>,
    screen: Screen,
    capture: File,
    wrapper_group: Pid,
    cols: usize,
    rows: usize,
    finished: bool,
    redactions: Vec<String>,
    evidence: evidence::Capture,
    observer: Option<evidence::Session>,
}

impl Terminal {
    pub async fn start(dir: &tempfile::TempDir, endpoint: &str) -> Self {
        Self::start_command(dir, endpoint, &[env!("CARGO_BIN_EXE_rail")]).await
    }

    async fn start_command(dir: &tempfile::TempDir, endpoint: &str, argv: &[&str]) -> Self {
        Self::start_command_with_proxy(dir, endpoint, argv, None).await
    }

    pub async fn start_feature_off(
        dir: &tempfile::TempDir,
        endpoint: &str,
        binary: &Path,
        proxy: &str,
    ) -> Self {
        Self::start_command_with_proxy(dir, endpoint, &[binary.to_str().unwrap()], Some(proxy))
            .await
    }

    async fn start_command_with_proxy(
        dir: &tempfile::TempDir,
        endpoint: &str,
        argv: &[&str],
        proxy: Option<&str>,
    ) -> Self {
        let evidence = evidence::Capture::for_pty(argv, proxy.is_some());
        let mut script = Self::pty_command(dir, endpoint, argv, proxy);
        let capture = tempfile::tempfile().expect("anonymous terminal capture");
        script
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(capture.try_clone().unwrap()))
            .stderr(Stdio::inherit());
        let mut child = script.spawn().expect("required script PTY capability");
        let keys = child.stdin.take();
        rustix::io::ioctl_fionbio(keys.as_ref().unwrap(), true)
            .expect("nonblocking terminal input");
        let wrapper_group = Pid::from_child(&child);
        let mut terminal = Self {
            child,
            keys,
            output: Vec::new(),
            screen: Screen::new(120, 40),
            capture,
            wrapper_group,
            cols: 120,
            rows: 40,
            finished: false,
            redactions: Vec::new(),
            evidence,
            observer: None,
        };
        terminal
            .wait_raw("PTY identity", |text| pid_marker(text, "QA_PID=").is_some())
            .await;
        assert!(
            terminal.pty_group().is_some(),
            "owned isolated PTY process group"
        );
        terminal
    }

    fn pty_command(
        dir: &tempfile::TempDir,
        endpoint: &str,
        argv: &[&str],
        proxy: Option<&str>,
    ) -> Command {
        let binary = argv
            .iter()
            .map(|arg| shell_words::quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let command = wrapper::shell_command(&binary);
        let mut script = Command::new("/usr/bin/script");
        super::super::rail_env(&mut script, dir);
        if let Some(proxy) = proxy {
            feature_off_env(&mut script, dir, endpoint, proxy);
        } else {
            isolate(&mut script, dir, endpoint);
        }
        // These synthetic xterm-256color sessions assert the stock theme's actual SGR
        // output. A caller's NO_COLOR would erase the selection from the captured grid.
        script
            .env_remove("NO_COLOR")
            .env("RUST_LOG", "rail=trace,rail_core=trace");
        if cfg!(target_os = "macos") {
            script.args(["-q", "/dev/null", "/bin/sh", "-c", &command]);
        } else {
            // util-linux runs -c using SHELL. The PTY wrapper uses POSIX sh syntax.
            script
                .env("SHELL", "/bin/sh")
                .args(["-q", "-e", "-c", &command, "/dev/null"]);
        }
        script
    }

    pub fn keys(&mut self, bytes: &[u8]) {
        let deadline = Instant::now() + CLEANUP_LIMIT;
        let mut remaining = bytes;
        while !remaining.is_empty() {
            if Instant::now() >= deadline {
                self.input_failure("deadline expired");
            }
            let result = self
                .keys
                .as_mut()
                .expect("terminal stdin open")
                .write(remaining);
            match result {
                Ok(0) => self.input_failure("closed"),
                Ok(count) => remaining = &remaining[count..],
                Err(error) if error.kind() == ErrorKind::WouldBlock => std::thread::sleep(POLL),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => self.input_failure(&error.to_string()),
            }
        }
    }

    fn input_failure(&mut self, reason: &str) -> ! {
        self.refresh_output();
        eprintln!(
            "E02 input failure before cleanup: wrapper_pid={} status={:?} group_alive={}",
            self.child.id(),
            self.child.try_wait(),
            group_alive(self.wrapper_group)
        );
        let mut raw = String::from_utf8_lossy(&self.output).into_owned();
        for name in ["QA_PID=", "QA_SHELL_PID=", "QA_EDITOR_PID="] {
            if let Some(pid) = pid_marker(&raw, name) {
                eprintln!(
                    "E02 {name}{pid} alive={} pgid={:?}",
                    process_alive(pid),
                    getpgid(Some(pid))
                );
            }
        }
        for name in ["QA_PGID=", "QA_EXIT=", "QA_BEFORE=", "QA_AFTER="] {
            eprintln!("E02 {name}{:?}", marker(&raw, name));
        }
        for secret in &self.redactions {
            self.assert_secret_absent(secret);
            raw = raw.replace(secret, "[redacted synthetic key]");
        }
        let tail: String = raw.chars().rev().take(8192).collect();
        let tail: String = tail.chars().rev().collect();
        eprintln!("E02 bounded raw tail before cleanup: {tail:?}");
        panic!("terminal input {reason}");
    }

    pub fn protect_secret(&mut self, value: &str) {
        assert!(!value.is_empty());
        self.redactions.push(value.to_owned());
    }

    pub async fn fingerprint(dir: &tempfile::TempDir, binary: &Path) -> String {
        let command = if cfg!(target_os = "macos") {
            "printf 'QA_SHA256='; exec shasum -a 256 \"$1\""
        } else {
            "printf 'QA_SHA256='; exec sha256sum \"$1\""
        };
        let mut hashing = Self::start_command(
            dir,
            "http://127.0.0.1:1/",
            &[
                "/bin/sh",
                "-c",
                command,
                "qa-hash",
                binary.to_str().unwrap(),
            ],
        )
        .await;
        let status = hashing.wait_for_exit().await;
        let raw = String::from_utf8_lossy(&hashing.output);
        assert!(status.success(), "bounded fingerprint command succeeded");
        assert_eq!(marker(&raw, "QA_EXIT="), Some("0"));
        let digest = marker(&raw, "QA_SHA256=")
            .and_then(|value| value.split_whitespace().next())
            .expect("actual artifact fingerprint");
        assert!(
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "actual artifact fingerprint is SHA256"
        );
        digest.to_owned()
    }

    pub async fn wait(&mut self, label: &str, predicate: impl Fn(&str) -> bool) -> String {
        self.wait_until(label, |terminal| predicate(terminal.screen.text()))
            .await;
        self.frame()
    }

    pub async fn wait_for_draw(&mut self, label: &str, predicate: impl Fn(&str) -> bool) -> String {
        self.wait_until(label, |terminal| {
            terminal.screen.drawn_text().is_some_and(&predicate)
        })
        .await;
        self.frame()
    }

    /// A checkpoint from the private editor whose parent is this exact Rail child.
    pub async fn wait_editor_checkpoint(&mut self, checkpoint: &str) {
        let parent = self.rail_pid().expect("owned Rail child").to_string();
        self.wait_raw(checkpoint, |raw| {
            marker(raw, "QA_EDITOR_PARENT=") == Some(parent.as_str())
                && raw.lines().any(|line| line.trim() == checkpoint)
        })
        .await;
        println!("E02 editor checkpoint={checkpoint} owned_parent={parent}");
    }

    async fn wait_raw(&mut self, label: &str, predicate: impl Fn(&str) -> bool) {
        self.wait_until(label, |terminal| {
            predicate(&String::from_utf8_lossy(&terminal.output))
        })
        .await;
    }

    async fn wait_until(&mut self, label: &str, predicate: impl Fn(&Self) -> bool) {
        let result = tokio::time::timeout(LIMIT, async {
            let mut poll = tokio::time::interval(POLL);
            loop {
                self.refresh_output();
                if predicate(self) {
                    return;
                }
                assert!(
                    self.child.try_wait().unwrap().is_none(),
                    "terminal closed before {label}"
                );
                poll.tick().await;
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "terminal timed out before {label}; current screen:\n{}",
            self.safe_frame()
        );
    }

    pub fn frame(&self) -> String {
        self.screen.text().to_owned()
    }

    fn safe_frame(&self) -> String {
        let mut value = self.frame();
        for secret in &self.redactions {
            self.assert_secret_absent(secret);
            value = value.replace(secret, "[redacted synthetic key]");
        }
        value
    }

    pub fn capture(&self, label: &str) {
        evidence::check(&self.output, &self.redactions).expect("private synthetic capture");
        self.evidence
            .checkpoint(self.output.len(), self.cols, self.rows, label);
        println!(
            "E01 frame stream={} {label} {}x{}:\n{}",
            self.evidence.id,
            self.cols,
            self.rows,
            self.safe_frame()
        );
    }

    pub fn assert_secret_absent(&self, secret: &str) {
        evidence::check(&self.output, &[secret.to_owned()]).expect("private synthetic capture");
        assert!(
            !self.frame().contains(secret),
            "secret appeared in terminal output"
        );
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.refresh_output();
        let before = self.output.len();
        let raw = String::from_utf8_lossy(&self.output).into_owned();
        let tty = marker(&raw, "QA_TTY=").expect("owned PTY path");
        assert!(tty.starts_with("/dev/ttys") || tty.starts_with("/dev/pts/"));
        assert!(
            tty.chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '/')
        );
        let flag = if cfg!(target_os = "macos") {
            "-f"
        } else {
            "-F"
        };
        let status = Command::new("stty")
            .args([
                flag,
                tty,
                "cols",
                &cols.to_string(),
                "rows",
                &rows.to_string(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "resize owned terminal");
        self.cols = cols;
        self.rows = rows;
        // The text driver replays the byte history at the new size once per resize.
        self.screen = Screen::replay(&self.output, cols, rows);
        self.refresh_output();
        self.evidence.resize(before, self.output.len(), cols, rows);
    }

    async fn wait_for_exit(&mut self) -> ExitStatus {
        let status = tokio::time::timeout(LIMIT, async {
            let mut poll = tokio::time::interval(POLL);
            loop {
                self.refresh_output();
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                poll.tick().await;
            }
        })
        .await
        .expect("PTY wrapper exited and was reaped within deadline");
        self.keys.take();
        self.refresh_output();
        assert!(
            self.owned_processes_gone(),
            "normal exit left no owned PTY process"
        );
        self.finished = true;
        status
    }

    pub async fn finish(mut self) {
        self.keys(b"q");
        let status = self.wait_for_exit().await;
        let raw = String::from_utf8_lossy(&self.output).into_owned();
        assert!(status.success(), "script exited unsuccessfully");
        assert_eq!(
            marker(&raw, "QA_EXIT="),
            Some("0"),
            "built binary exited cleanly"
        );
        self.assert_restored();
    }

    /// Signal only the known child; rescue cleanup never satisfies this exit oracle.
    pub async fn finish_signal(mut self, signal: Signal) {
        assert!(matches!(signal, Signal::INT | Signal::TERM));
        let pid = self.rail_pid().expect("exact owned Rail child PID");
        kill_process(pid, signal).expect("signal the owned Rail child");
        let status = self.wait_for_exit().await;
        let raw = String::from_utf8_lossy(&self.output);
        let actual = marker(&raw, "QA_EXIT=")
            .and_then(|value| value.parse::<i32>().ok())
            .expect("post-exit marker from the original PTY wrapper");
        let signalled = if signal == Signal::INT { 130 } else { 143 };
        assert!(actual == 0 || actual == signalled, "expected signal exit");
        assert!(
            status
                .code()
                .is_some_and(|code| code == 0 || code == signalled)
        );
        println!("E02 signal={signal:?} owned_pid={pid:?} child_exit={actual}");
        self.assert_restored();
    }

    /// Only the signal can end the 120-second post-run linger within our 30-second limit.
    pub async fn finish_after_run_signal(mut self) {
        self.keys(b"q");
        self.wait_raw("default signals rearmed after finish_run", |raw| {
            raw.contains("RAIL_TEST_AFTER_FINISH_RUN")
        })
        .await;
        let raw = String::from_utf8_lossy(&self.output);
        let enter = raw
            .rfind("\x1b[?1049h")
            .expect("last alternate screen entry");
        assert!(raw.rfind("\x1b[?1049l").is_some_and(|leave| leave > enter));
        let pid = self.rail_pid().expect("exact owned Rail child PID");
        assert!(process_alive(pid), "built child is alive after finish_run");
        kill_process(pid, Signal::INT).expect("SIGINT the owned post-run child");
        let status = self.wait_for_exit().await;
        let raw = String::from_utf8_lossy(&self.output);
        assert_eq!(marker(&raw, "QA_EXIT="), Some("130"));
        assert!(
            status.code().is_some_and(|code| code == 0 || code == 130),
            "wrapper completed after the exact child default SIGINT exit"
        );
        println!("E02 after_finish_run signal=SIGINT owned_pid={pid:?} child_exit=130");
        self.assert_restored();
    }

    fn assert_restored(&self) {
        for secret in &self.redactions {
            self.assert_secret_absent(secret);
        }
        let raw = String::from_utf8_lossy(&self.output);
        let before = marker(&raw, "QA_BEFORE=").expect("initial termios");
        assert_eq!(
            marker(&raw, "QA_AFTER="),
            Some(before),
            "terminal modes restored"
        );
        let enter = raw.rfind("\x1b[?1049h").expect("alternate screen entered");
        assert!(raw.rfind("\x1b[?1049l").is_some_and(|leave| leave > enter));
        let records = self
            .evidence
            .records(&self.output, &self.redactions)
            .expect("complete buffered capture passed privacy and output budgets");
        for record in records {
            println!("{record}");
        }
    }

    fn refresh_output(&mut self) {
        let length = self.capture.metadata().unwrap().len();
        assert!(
            length <= MAX_OUTPUT as u64,
            "bounded terminal output exceeded"
        );
        let mut chunk = [0; 4096];
        while self.output.len() < length as usize {
            let count = self
                .capture
                .read_at(&mut chunk, self.output.len() as u64)
                .unwrap();
            assert!(count > 0, "terminal capture remains readable");
            assert!(
                self.output.len() + count <= MAX_OUTPUT,
                "bounded terminal output exceeded"
            );
            self.output.extend_from_slice(&chunk[..count]);
        }
        self.screen.update(&self.output);
    }

    fn pty_group(&self) -> Option<Pid> {
        let raw = String::from_utf8_lossy(&self.output);
        let group = pid_marker(&raw, "QA_PGID=")?;
        let shell = pid_marker(&raw, "QA_SHELL_PID=")?;
        (group != Pid::INIT
            && group != rustix::process::getpgrp()
            && (group == shell || group == self.wrapper_group))
            .then_some(group)
    }

    pub(super) fn rail_pid(&self) -> Option<Pid> {
        pid_marker(&String::from_utf8_lossy(&self.output), "QA_PID=")
    }

    fn owned_processes_gone(&self) -> bool {
        self.rail_pid().is_none_or(|pid| !process_alive(pid))
            && self.pty_group().is_none_or(|group| !group_alive(group))
            && !group_alive(self.wrapper_group)
    }

    /// No blocking wait, pipe read, or reader-thread join exists on this path.
    fn cleanup(&mut self) -> bool {
        if self.finished {
            return true;
        }
        if let Some(pid) = self.rail_pid() {
            let _ = kill_process(pid, Signal::TERM);
        }
        self.keys.take();
        let graceful = Instant::now() + CLEANUP_LIMIT;
        while Instant::now() < graceful {
            if self.child.try_wait().ok().flatten().is_some() && self.owned_processes_gone() {
                self.finished = true;
                return true;
            }
            std::thread::sleep(POLL);
        }
        // Give the PTY wrapper a chance to reap its direct child before group cleanup.
        if let Some(pid) = self.rail_pid() {
            let _ = kill_process(pid, Signal::KILL);
        }
        let _ = wait_child(&mut self.child, Instant::now() + CLEANUP_LIMIT);
        if let Some(group) = self.pty_group() {
            let _ = kill_process_group(group, Signal::KILL);
        }
        let _ = kill_process_group(self.wrapper_group, Signal::KILL);
        let _ = self.child.kill();
        let deadline = Instant::now() + CLEANUP_LIMIT;
        let reaped = wait_child(&mut self.child, deadline).is_some();
        while !self.owned_processes_gone() && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        self.finished = reaped && self.owned_processes_gone();
        self.finished
    }
}

fn marker<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .find_map(|line| line.trim().strip_prefix(prefix))
        .map(str::trim)
}

fn pid_marker(text: &str, prefix: &str) -> Option<Pid> {
    let value = marker(text, prefix)?.parse::<i32>().ok()?;
    if value <= 1 {
        return None;
    }
    Pid::from_raw(value)
}

fn process_alive(pid: Pid) -> bool {
    test_kill_process(pid) != Err(rustix::io::Errno::SRCH)
}

fn group_alive(pid: Pid) -> bool {
    test_kill_process_group(pid) != Err(rustix::io::Errno::SRCH)
}

fn wait_child(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

pub(super) fn feature_off_env(
    command: &mut Command,
    dir: &tempfile::TempDir,
    endpoint: &str,
    proxy: &str,
) {
    isolate(command, dir, endpoint);
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(name, proxy);
    }
    command.env("NO_PROXY", "").env("no_proxy", "");
    for name in [
        "RAIL_TEST_GMAIL_URL",
        "RAIL_TEST_GRAPH_URL",
        "RAIL_TEST_TOKEN_URL",
    ] {
        command.env(name, endpoint);
    }
}

fn isolate(command: &mut Command, dir: &tempfile::TempDir, endpoint: &str) {
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env_remove(name);
    }
    command
        .env("NO_PROXY", "127.0.0.1,::1,localhost")
        .env("no_proxy", "127.0.0.1,::1,localhost")
        .env("HOME", dir.path().join("home"))
        .env("XDG_DATA_HOME", dir.path().join("xdg-data"))
        .env("XDG_CACHE_HOME", dir.path().join("xdg-cache"))
        .env("XDG_STATE_HOME", dir.path().join("xdg-state"))
        .env("XDG_RUNTIME_DIR", dir.path().join("xdg-run"))
        .env("TERM", "xterm-256color")
        .env("RAIL_TEST_JEV_URL", endpoint);
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if !self.cleanup() {
            eprintln!("E01 owned PTY cleanup did not complete within its deadline");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_terminal_cleanup_reaps_term_resistant_child() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::start_command(
        &dir,
        "http://127.0.0.1:1/",
        &[
            "/bin/sh",
            "-c",
            "trap '' TERM; printf 'QA_HANG_READY\\n'; while :; do read -r line; done",
        ],
    )
    .await;
    terminal
        .wait_raw("TERM-resistant fixture ready", |raw| {
            raw.contains("QA_HANG_READY\r\n")
        })
        .await;
    let pid = terminal.rail_pid().unwrap();
    let began = Instant::now();
    assert!(terminal.cleanup(), "TERM-resistant PTY process cleaned up");
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "failure cleanup is bounded"
    );
    assert!(!process_alive(pid));
    assert!(terminal.child.try_wait().unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_e01_terminal_cleanup_closes_descendant_held_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::start_command(
        &dir,
        "http://127.0.0.1:1/",
        &[
            "/bin/sh",
            "-c",
            "trap '' HUP TERM; sleep 60 & printf 'QA_DESCENDANT_PID=%s\\n' \"$!\"; exit 0",
        ],
    )
    .await;
    terminal
        .wait_raw("descendant retains PTY output", |raw| {
            pid_marker(raw, "QA_DESCENDANT_PID=").is_some()
        })
        .await;
    let descendant = pid_marker(
        &String::from_utf8_lossy(&terminal.output),
        "QA_DESCENDANT_PID=",
    )
    .unwrap();
    assert!(process_alive(descendant));
    let began = Instant::now();
    assert!(terminal.cleanup(), "retained-output descendant cleaned up");
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "retained-output cleanup is bounded"
    );
    assert!(!process_alive(descendant));
}
