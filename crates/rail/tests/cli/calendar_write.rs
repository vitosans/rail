//! Adding an event in the real binary. With the work account's calendar on and the mocked
//! Google Calendar of `calendar_read`, whose one calendar the account owns, `n` opens the
//! editor on a new event's file, the editor names the event "Lunch", and `y` in the review box
//! queues it. `z` within the grace takes it back before it is sent, so the mocked calendar is
//! never asked to add it.

/// The flow in a pseudo-terminal like `pty`, whose helpers it reuses, so Linux and debug only.
#[cfg(all(target_os = "linux", debug_assertions))]
mod terminal {
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::super::bulk::type_keys;
    use super::super::calendar_read::{CALENDAR, google};
    use super::super::calendar_tui::{COLS, ROWS, THREAD, shows, wait_shown};
    use super::super::pty::{Running, collect, screen, script_available, text, wait_for_exit};
    use super::super::sync::{API, store_tokens};
    use super::super::{StopsDaemon, WORK_FILE_BACKEND, rail_env, write_config};

    /// An editor that names the event "Lunch" and exits 0: it rewrites the file's `Title:`
    /// line in place.
    const NAMES_IT_LUNCH: &str = "sed -i 's/^Title:.*/Title: Lunch/' \"$1\"\n";
    /// What `n` says before `calendar.list` has answered.
    const STILL_READING: &str = "Rail is still reading your calendars";
    /// How many times `n` is pressed while the calendars are read, and the pause after each.
    const TRIES: usize = 5;
    const PAUSE: Duration = Duration::from_millis(500);

    fn review_box(rows: &[String]) -> bool {
        shows(rows, "Title: Lunch") && shows(rows, "y save")
    }

    /// `n` until the review box opens: while the calendars are still read, `n` says so and
    /// is pressed again after a pause.
    fn press_n_until_the_box(keys: &mut std::process::ChildStdin, output: &Arc<Mutex<Vec<u8>>>) {
        for _ in 0..TRIES {
            type_keys(keys, b"n");
            wait_shown("the review box or the reading notice", output, |rows| {
                review_box(rows) || shows(rows, STILL_READING)
            });
            if review_box(&screen(&text(output), COLS, ROWS)) {
                return;
            }
            std::thread::sleep(PAUSE);
        }
        panic!("the review box never opened: {}", text(output));
    }

    /// Rail in `dir` against `server` in a `COLS` x `ROWS` pseudo-terminal, in UTC, with the
    /// script at `editor` as `VISUAL`.
    fn spawn_rail(
        dir: &tempfile::TempDir,
        server: &wiremock::MockServer,
        editor: &Path,
    ) -> Running {
        let command = format!(
            "stty cols {COLS} rows {ROWS}; exec '{}'",
            env!("CARGO_BIN_EXE_rail")
        );
        let visual = format!("/bin/sh {}", shell_words::quote(&editor.to_string_lossy()));
        let mut script = Command::new("script");
        rail_env(&mut script, dir)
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
        Running(script.spawn().unwrap())
    }

    /// `n` on the calendar opens the editor on the only calendar the account can write to,
    /// and the review box shows the saved title. `y` queues the event: the box closes, the
    /// notice names it and says `z` undoes it, and the event file is gone. `z` takes it back.
    #[tokio::test]
    async fn n_adds_an_event_through_the_editor_and_z_takes_it_back() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
        store_tokens(&dir);
        let server = google(Vec::new()).await;
        let editor = dir.path().join("editor.sh");
        std::fs::write(&editor, NAMES_IT_LUNCH).unwrap();
        let mut child = spawn_rail(&dir, &server, &editor);
        let mut keys = child.0.stdin.take().unwrap();
        let output = collect(child.0.stdout.take().unwrap());
        wait_shown("the inbox", &output, |rows| shows(rows, THREAD));
        type_keys(&mut keys, b"C");
        // The grid's hints name `n` once a calendar has synced, which is when it adds.
        wait_shown("the grid's hints", &output, |rows| shows(rows, "n new"));
        press_n_until_the_box(&mut keys, &output);
        type_keys(&mut keys, b"y");
        wait_shown("the event queued", &output, |rows| {
            !shows(rows, "y save") && shows(rows, "added \"Lunch\" · z undoes")
        });
        let events = dir.path().join("cache").join("events");
        let left = std::fs::read_dir(&events).unwrap().count();
        assert_eq!(left, 0, "the event file outlived the save");
        type_keys(&mut keys, b"z");
        wait_shown("the event taken back", &output, |rows| {
            shows(rows, "undone")
        });
        let events_path = format!("/calendar/v3/calendars/{CALENDAR}/events");
        let requests = server.received_requests().await.unwrap_or_default();
        let added =
            (requests.iter()).any(|r| r.method.as_str() == "POST" && r.url.path() == events_path);
        assert!(!added, "the mocked calendar was asked to add the event");
        type_keys(&mut keys, b"q");
        let status = wait_for_exit(&mut child, &output);
        assert!(status.success(), "{:?}", text(&output));
    }
}
