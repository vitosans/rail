//! Signals delivered by the OS while Rail, its editor, or neither owns the terminal.

use std::path::PathBuf;

use super::*;

struct SignalMail {
    child: Running,
    keys: ChildStdin,
    output: Arc<Mutex<Vec<u8>>>,
    pid_file: Option<PathBuf>,
}

impl SignalMail {
    fn start(dir: &tempfile::TempDir, configure: impl FnOnce(&mut Command)) -> Self {
        let pid_file = dir.path().join("rail.pid");
        // After exec the shell's pid belongs to Rail. Send signals only to that process.
        let command = "stty cols 100 rows 30; echo $$ > \"$QA_RAIL_PID\"; exec \"$QA_RAIL_BIN\"";
        let mut script = Command::new("script");
        rail_env(&mut script, dir)
            .env("QA_RAIL_PID", &pid_file)
            .env("QA_RAIL_BIN", env!("CARGO_BIN_EXE_rail"))
            .args(["-q", "-e", "-c", command, "/dev/null"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure(&mut script);
        let mut child = Running(script.spawn().unwrap());
        let keys = child.0.stdin.take().unwrap();
        let output = collect(child.0.stdout.take().unwrap());
        Self {
            child,
            keys,
            output,
            pid_file: Some(pid_file),
        }
    }

    fn seen(&self, marker: &str) {
        wait_until(marker, &self.output, || text(&self.output).contains(marker));
    }

    fn type_keys(&mut self, keys: &[u8]) {
        self.keys.write_all(keys).unwrap();
        self.keys.flush().unwrap();
    }

    fn signal(&self, signal: &str) {
        let pid = std::fs::read_to_string(self.pid_file.as_ref().unwrap()).unwrap();
        assert!(
            Command::new("kill")
                .args([signal, pid.trim()])
                .status()
                .unwrap()
                .success()
        );
    }

    fn exit(&mut self) -> ExitStatus {
        let status = wait_for_exit(&mut self.child, &self.output);
        self.pid_file = None;
        status
    }
}

impl Drop for SignalMail {
    fn drop(&mut self) {
        if let Some(pid) = self
            .pid_file
            .take()
            .and_then(|path| std::fs::read_to_string(path).ok())
        {
            let _ = Command::new("kill").args(["-KILL", pid.trim()]).status();
        }
    }
}

pub(super) fn check_signal_with_open_file(signal: &str) {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    seed_html_thread(&dir);
    let url_file = dir.path().join("url.txt");
    let mut mail = SignalMail::start(&dir, |cmd| {
        cmd.env("RAIL_TEST_URL_FILE", &url_file);
    });
    mail.seen("Quarterly plan");
    mail.type_keys(b"\r");
    mail.seen("ready.");
    mail.type_keys(b"o");
    mail.seen("Remote");
    mail.type_keys(b"y");
    wait_until("browser launch", &mail.output, || url_file.exists());
    let open_dir = dir.path().join("cache").join("open");
    let files = || std::fs::read_dir(&open_dir).map_or(0, Iterator::count);
    assert_eq!(files(), 1, "the file `o` wrote");
    mail.signal(signal);
    assert!(mail.exit().success(), "{signal}: {}", text(&mail.output));
    assert_eq!(files(), 0, "the file went with Rail");
    mail.seen("\x1b[?1049l");
    let out = text(&mail.output);
    assert!(out.find("\x1b[?1049h").unwrap() < out.rfind("\x1b[?1049l").unwrap());
}

#[test]
fn sighup_with_a_file_open_removes_it_and_restores_the_terminal() {
    check_signal_with_open_file("-HUP");
}

#[test]
fn sigint_with_a_file_open_removes_it_and_restores_the_terminal() {
    check_signal_with_open_file("-INT");
}

pub(super) fn check_signal_after_mail_closed(signal: &str, exit_code: i32) {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    let mut mail = SignalMail::start(&dir, |cmd| {
        cmd.env("RAIL_TEST_LINGER_SECS", "120");
    });
    mail.seen("All inboxes");
    mail.type_keys(b"q");
    // The alternate-screen exit arrives before finish_run releases the signal guard.
    mail.seen("RAIL_TEST_AFTER_FINISH_RUN");
    mail.signal(signal);
    assert_eq!(mail.exit().code(), Some(exit_code));
}

#[test]
fn sighup_after_the_mail_screen_closed_ends_rail() {
    check_signal_after_mail_closed("-HUP", 129);
}

#[test]
fn sigint_after_the_mail_screen_closed_ends_rail() {
    check_signal_after_mail_closed("-INT", 130);
}

#[test]
fn editor_receives_ctrl_c_and_a_fresh_sigint_quits_the_resumed_reader() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    seed_html_thread(&dir);
    let editor = dir.path().join("editor.sh");
    std::fs::write(
        &editor,
        "trap 'echo QA_EDITOR_INT; exit 130' INT\necho QA_EDITOR_READY\nread -r unused\nexit 1\n",
    )
    .unwrap();
    let mut mail = SignalMail::start(&dir, |cmd| {
        cmd.env(
            "VISUAL",
            format!("/bin/sh {}", shell_words::quote(editor.to_str().unwrap())),
        );
    });
    mail.seen("Quarterly plan");
    mail.type_keys(b"r");
    mail.seen("QA_EDITOR_READY");
    mail.type_keys(b"\x03");
    mail.seen("QA_EDITOR_INT");
    mail.seen("Keep what you wrote?");
    mail.type_keys(b"n");
    wait_until(
        "reply review after the editor interrupt",
        &mail.output,
        || {
            let frame = screen(&text(&mail.output), 100, 30).join("\n");
            frame.contains("Reply") && !frame.contains("Keep what you wrote?")
        },
    );
    mail.signal("-INT");
    assert!(mail.exit().success(), "{}", text(&mail.output));
    let out = text(&mail.output);
    assert!(out.rfind("\x1b[?1049l").unwrap() > out.find("QA_EDITOR_INT").unwrap());
}
