//! `rail calendar edit` and `delete` in a pseudo-terminal like `pty`, against the mocked Google
//! Calendar of `calendar_read`, whose one calendar the account owns. On the account's own
//! event, the editor moves it to Room 5, the review shows the change with its old value, and a
//! yes queues it: the calendar gets the change. A series asked of an event that does not repeat
//! is refused in Rail's words before any event file is written. `delete` names the event and
//! its calendar and asks, and a yes queues the deletion: the calendar gets a `DELETE`. Ctrl-C or
//! Ctrl-\ at a question, or a kill signal or hangup at any time, deletes the event file and
//! exits 130; Ctrl-C in the editor is the editor's.

use std::io::Write as _;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rail_core::ops::NO_SERIES;
use serde_json::{Value, json};
use wiremock::MockServer;

use super::super::calendar_read::{CALENDAR, agenda, google, id_of, synced};
use super::super::pty::{Running, collect, script_available, text, wait_for_exit, wait_until};
use super::super::sync::API;
use super::super::{StopsDaemon, rail_env};
use super::terminal::{NEVER_OPENED, TO_ROOM_5, no_event_file, own_event, sent, takes_changes};

/// The editor script's name in the test's directory.
const SCRIPT: &str = "command-editor.sh";

/// A command running in a pseudo-terminal: its process, its keys and what it printed.
struct InTerminal {
    child: Running,
    keys: ChildStdin,
    output: Arc<Mutex<Vec<u8>>>,
}

impl InTerminal {
    /// `rail calendar <args>` in `dir` against `server`, in UTC, with `editor` as the script
    /// `VISUAL` runs.
    fn start(dir: &tempfile::TempDir, server: &MockServer, editor: &str, args: &[&str]) -> Self {
        Self::with_tail(dir, server, editor, args, "")
    }

    /// As `start`, with `tail`, such as a redirection, after the command in the shell.
    fn with_tail(
        dir: &tempfile::TempDir,
        server: &MockServer,
        editor: &str,
        args: &[&str],
        tail: &str,
    ) -> Self {
        let script = dir.path().join(SCRIPT);
        std::fs::write(&script, editor).unwrap();
        let words: Vec<_> = args.iter().map(|arg| shell_words::quote(arg)).collect();
        let rail = env!("CARGO_BIN_EXE_rail");
        let command = format!("exec '{rail}' calendar {}{tail}", words.join(" "));
        let visual = format!("/bin/sh {}", shell_words::quote(&script.to_string_lossy()));
        let mut terminal = Command::new("script");
        rail_env(&mut terminal, dir)
            .env("TZ", "UTC")
            .env("VISUAL", visual)
            .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
            .env(
                "RAIL_TEST_GCAL_URL",
                format!("{}/calendar/v3/", server.uri()),
            )
            .args(["-q", "-e", "-c", &command, "/dev/null"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = Running(terminal.spawn().unwrap());
        let keys = child.0.stdin.take().unwrap();
        let output = collect(child.0.stdout.take().unwrap());
        Self {
            child,
            keys,
            output,
        }
    }

    /// Waits until the terminal shows `words`.
    fn wait_for(&self, words: &str) {
        let shown = self.output.clone();
        wait_until(words, &self.output, || text(&shown).contains(words));
    }

    /// `keys` typed.
    fn answer(&mut self, keys: &[u8]) {
        self.keys.write_all(keys).unwrap();
        self.keys.flush().unwrap();
    }

    /// The exit code once the command ends, and everything it printed.
    fn ended(mut self) -> (Option<i32>, String) {
        let status = wait_for_exit(&mut self.child, &self.output);
        (status.code(), text(&self.output))
    }
}

/// The account's own event "Retro" in Room 4, on a calendar that takes changes, synced; the
/// mocked calendar and the event's id in Rail.
async fn synced_retro(dir: &tempfile::TempDir) -> (MockServer, String) {
    let retro = own_event("retro", "Retro", json!({"location": "Room 4"}));
    let server = google(vec![retro.clone()]).await;
    takes_changes(&server, &retro).await;
    synced(dir, &server);
    let today = Timestamp::now().to_zoned_datetime(TimeZone::UTC).date();
    let id = id_of(&agenda(dir, &server, today, 1), "Retro");
    (server, id)
}

/// `edit <id>`: the editor moves the event to Room 5, the review shows the change with its old
/// value and asks, and `y` queues it. Rail says so and exits 0, the event file gone, and the
/// calendar gets a `PATCH` that moves the event to Room 5.
#[tokio::test]
async fn edit_reviews_the_editors_change_and_a_yes_sends_it() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let mut edit = InTerminal::start(&dir, &server, TO_ROOM_5, &["edit", &id]);
    edit.wait_for("Save? [y/N] ");
    edit.answer(b"y\r");
    let saved = format!("Saved your changes to \"Retro\" (#{id}). Queued as r");
    edit.wait_for(&saved);
    let (code, printed) = edit.ended();

    assert_eq!(code, Some(0), "{printed:?}");
    assert!(
        printed.contains("Where: Room 5 (was Room 4)"),
        "{printed:?}"
    );
    no_event_file(&dir);
    let event = format!("/calendar/v3/calendars/{CALENDAR}/events/retro");
    let patch = sent(&server, "PATCH", &event).await;
    let body: Value = serde_json::from_slice(&patch.body).unwrap();
    assert_eq!(body["location"], "Room 5", "{body}");
}

/// `edit <id> --series` on an event that does not repeat is refused in Rail's words, and Rail
/// exits 1 before any event file is written.
#[tokio::test]
async fn edit_of_the_series_of_a_one_off_is_refused_before_any_file() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let edit = InTerminal::start(&dir, &server, NEVER_OPENED, &["edit", &id, "--series"]);
    edit.wait_for(NO_SERIES);
    let (code, printed) = edit.ended();

    assert_eq!(code, Some(1), "{printed:?}");
    let events = dir.path().join("cache").join("events");
    assert!(!events.exists(), "an event file was written: {printed:?}");
}

/// `delete <id>`: the rows name the event and its calendar, Rail asks, and `y` queues the
/// deletion. Rail says so and exits 0, and the calendar gets a `DELETE` on the event.
#[tokio::test]
async fn delete_asks_and_a_yes_sends_the_deletion() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let mut delete = InTerminal::start(&dir, &server, NEVER_OPENED, &["delete", &id]);
    delete.wait_for("Delete? [y/N] ");
    delete.answer(b"y\r");
    delete.wait_for(&format!("Deleting \"Retro\" (#{id}). Queued as r"));
    let (code, printed) = delete.ended();

    assert_eq!(code, Some(0), "{printed:?}");
    assert!(printed.contains("Calendar: Team (work)"), "{printed:?}");
    let event = format!("/calendar/v3/calendars/{CALENDAR}/events/retro");
    sent(&server, "DELETE", &event).await;
}

/// Ctrl-C at the question after the editor ends the flow: Rail deletes the event file, says
/// nothing was saved and exits 130, and the calendar gets no change.
#[tokio::test]
async fn ctrl_c_at_the_question_deletes_the_file_and_saves_nothing() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let mut edit = InTerminal::start(&dir, &server, TO_ROOM_5, &["edit", &id]);
    edit.wait_for("Save? [y/N] ");
    edit.answer(b"\x03");
    let (code, printed) = edit.ended();

    assert_eq!(code, Some(130), "{printed:?}");
    no_event_file(&dir);
    assert!(printed.contains("nothing was saved"), "{printed:?}");
    let requests = server.received_requests().await.unwrap_or_default();
    let patched = requests.iter().any(|r| r.method.as_str() == "PATCH");
    assert!(!patched, "{printed:?}");
}

/// Rail was ended by a signal: it exited 130 and said nothing was saved, no event file is left,
/// and the calendar got no change.
async fn ended_by_a_signal(
    ended: (Option<i32>, String),
    dir: &tempfile::TempDir,
    server: &MockServer,
) {
    let (code, printed) = ended;
    assert_eq!(code, Some(130), "{printed:?}");
    no_event_file(dir);
    assert!(printed.contains("nothing was saved"), "{printed:?}");
    let requests = server.received_requests().await.unwrap_or_default();
    let patched = requests.iter().any(|r| r.method.as_str() == "PATCH");
    assert!(!patched, "{printed:?}");
}

/// Ctrl-\ at the question after the editor ends the flow as Ctrl-C does.
#[tokio::test]
async fn ctrl_backslash_at_the_question_deletes_the_file_and_saves_nothing() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let mut edit = InTerminal::start(&dir, &server, TO_ROOM_5, &["edit", &id]);
    edit.wait_for("Save? [y/N] ");
    edit.answer(b"\x1c");

    ended_by_a_signal(edit.ended(), &dir, &server).await;
}

/// A kill signal or a hangup while the editor runs ends the flow at once: the review never
/// shows, and Rail deletes the event file, says nothing was saved and exits 130.
#[tokio::test]
async fn a_kill_signal_or_a_hangup_in_the_editor_ends_the_flow() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    for signal in ["TERM", "HUP"] {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let (server, id) = synced_retro(&dir).await;

        let editor = format!("kill -{signal} $PPID\nsleep 2\n");
        let ended = InTerminal::start(&dir, &server, &editor, &["edit", &id]).ended();

        assert_eq!(ended.0, Some(130), "{signal}: {:?}", ended.1);
        assert!(!ended.1.contains("Save?"), "{signal}: {:?}", ended.1);
        ended_by_a_signal(ended, &dir, &server).await;
    }
}

/// Ctrl-C while the editor runs is the editor's: Rail goes on to the review once the editor
/// saves and exits, and a no there deletes the event file.
#[tokio::test]
async fn ctrl_c_in_the_editor_is_left_to_it() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let editor = format!("kill -INT $PPID\nsleep 1\n{TO_ROOM_5}");
    let mut edit = InTerminal::start(&dir, &server, &editor, &["edit", &id]);
    edit.wait_for("Save? [y/N] ");
    edit.answer(b"n\r");
    let (code, printed) = edit.ended();

    assert_eq!(code, Some(1), "{printed:?}");
    assert!(
        printed.contains("Where: Room 5 (was Room 4)"),
        "{printed:?}"
    );
    no_event_file(&dir);
}

/// `delete <id> --series` on an event that does not repeat is refused in Rail's words before
/// the question, and Rail exits 1.
#[tokio::test]
async fn delete_of_the_series_of_a_one_off_is_refused_before_the_question() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let args = ["delete", id.as_str(), "--series"];
    let delete = InTerminal::start(&dir, &server, NEVER_OPENED, &args);
    delete.wait_for(NO_SERIES);
    let (code, printed) = delete.ended();

    assert_eq!(code, Some(1), "{printed:?}");
    assert!(!printed.contains("[y/N]"), "{printed:?}");
}

/// `edit --change r12` with nothing queued says there is no such change, and Rail exits 1
/// before any event file is written.
#[tokio::test]
async fn edit_of_a_change_that_is_not_queued_says_so() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, _) = synced_retro(&dir).await;

    let args = ["edit", "--change", "r12"];
    let edit = InTerminal::start(&dir, &server, NEVER_OPENED, &args);
    edit.wait_for("no queued change r12");
    let (code, printed) = edit.ended();

    assert_eq!(code, Some(1), "{printed:?}");
    let events = dir.path().join("cache").join("events");
    assert!(!events.exists(), "an event file was written: {printed:?}");
}

/// `delete <id>` with its output sent to a file is refused, as it could not ask there: Rail
/// says why and exits 1, and the calendar gets no `DELETE`.
#[tokio::test]
async fn delete_with_its_output_in_a_file_is_refused() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = synced_retro(&dir).await;

    let out = dir.path().join("delete.out");
    let tail = format!(" > {}", shell_words::quote(&out.to_string_lossy()));
    let delete = InTerminal::with_tail(&dir, &server, NEVER_OPENED, &["delete", &id], &tail);
    delete.wait_for("refusing to delete an event without asking");
    let (code, printed) = delete.ended();

    assert_eq!(code, Some(1), "{printed:?}");
    let requests = server.received_requests().await.unwrap_or_default();
    let deleted = requests.iter().any(|r| r.method.as_str() == "DELETE");
    assert!(!deleted, "{printed:?}");
}
