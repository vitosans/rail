//! `rail calendar note` in the real binary. In a pseudo-terminal like `pty`, a `VISUAL` script
//! writes today's note, opens a file left from an earlier edit with the notice, empties a note
//! (which asks), and, by running `rail calendar note today --file -` itself before it writes, has
//! the note change meanwhile: the save asks `Save yours over it?`, a no or a Ctrl-C keeps the text
//! for the next edit, and a removal is refused. An event's note, saved through its number, is
//! `k1` in a fresh profile, and a file left for it opens through either. Without a terminal,
//! `--file -` saves from a pipe, and an empty pipe, a missing file, the editor and `--remove` are
//! refused before any daemon starts. An event's note shows in `show` and `agenda`, a day's in
//! `agenda`, and once the calendar is off `rail calendar notes` lists the event's as kept.

use std::io::Write as _;
use std::process::{ChildStdin, Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde_json::{Value, json};
use wiremock::MockServer;

use super::calendar_read::{agenda, calendar, google, id_of, synced};
use super::pty::{LIMIT, Running, collect, script_available, text, wait_for_exit, wait_until};
use super::sync::API;
use super::{StopsDaemon, finish_within, rail_cmd, rail_env, stdout_of};

/// The binary the tests run, and the editor scripts run themselves.
const RAIL: &str = env!("CARGO_BIN_EXE_rail");
/// The zone the commands run in: a day needs an IANA name.
const ZONE: &str = "UTC";
/// The zone `calendar_read`'s `agenda` runs in.
const AGENDA_ZONE: &str = "America/Los_Angeles";
/// The editor script's name in the test's directory.
const SCRIPT: &str = "note-editor.sh";
/// An editor that writes a note of two lines, the second starting with a tab.
const WRITES_PLAN: &str = "printf 'Plan\\n\\tline two\\n' > \"$1\"\n";
/// An editor that leaves the file as it found it.
const KEEPS_IT: &str = ":\n";
/// An editor that empties the file.
const EMPTIES_IT: &str = ": > \"$1\"\n";
/// An editor that writes "Mine".
const WRITES_MINE: &str = "printf 'Mine\\n' > \"$1\"\n";
/// What Rail says as it keeps a text it did not save.
const KEPT: &str = "nothing was saved; what you wrote opens the next time you edit this note";
/// The notice before a file left from an earlier edit opens.
const NOTICE: &str = "opened the text from your last editor session";
const SAVE_OVER: &str = "Save yours over it? [y/N] ";

/// Today in `ZONE`.
fn today() -> Date {
    Timestamp::now().to_zoned_datetime(TimeZone::UTC).date()
}

/// The saved line of today's note.
fn saved_today() -> String {
    format!("Saved the note for {}.", today().strftime("%a %Y-%m-%d"))
}

/// The notes folder of `dir`'s cache.
fn notes_dir(dir: &tempfile::TempDir) -> std::path::PathBuf {
    dir.path().join("cache").join("notes")
}

/// `text` left in the notes folder as the file `key`, as an editor that died would leave it.
fn leave(dir: &tempfile::TempDir, key: &str, text: &str) {
    std::fs::create_dir_all(notes_dir(dir)).unwrap();
    std::fs::write(notes_dir(dir).join(format!("{key}.txt")), text).unwrap();
}

/// An editor that runs `rail calendar note today --file -` with "Theirs" first, its output
/// thrown away, then runs `then`.
fn theirs_then(then: &str) -> String {
    format!("printf 'Theirs\\n' | '{RAIL}' calendar note today --file - > /dev/null\n{then}")
}

/// `rail calendar note <args>` in `dir`, with `input` on standard input; neither it nor standard
/// output is a terminal.
fn piped(dir: &tempfile::TempDir, args: &[&str], input: &str) -> Output {
    let mut child = rail_cmd(dir)
        .env("TZ", ZONE)
        .args(["calendar", "note"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    finish_within(child, LIMIT)
}

/// What `rail calendar note <when> --print` printed, which must succeed.
fn printed(dir: &tempfile::TempDir, when: &str) -> String {
    let out = piped(dir, &[when, "--print"], "");
    assert!(out.status.success(), "{out:?}");
    stdout_of(&out)
}

/// The command refused with exit 1 and nothing on standard output; its standard error.
fn refused(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A `rail calendar note` running in a pseudo-terminal: its process, its keys and what it
/// printed.
struct InTerminal {
    child: Running,
    keys: ChildStdin,
    output: Arc<Mutex<Vec<u8>>>,
}

impl InTerminal {
    /// `rail calendar note <args>` in `dir`, in `ZONE`, with `editor` as the script `VISUAL`
    /// runs, and the daemon's Gmail and Google Calendar on `server` when there is one.
    fn start(
        dir: &tempfile::TempDir,
        server: Option<&MockServer>,
        editor: &str,
        args: &[&str],
    ) -> Self {
        let script = dir.path().join(SCRIPT);
        std::fs::write(&script, editor).unwrap();
        let words: Vec<_> = args.iter().map(|arg| shell_words::quote(arg)).collect();
        let command = format!("exec '{RAIL}' calendar note {}", words.join(" "));
        let visual = format!("/bin/sh {}", shell_words::quote(&script.to_string_lossy()));
        let mut terminal = Command::new("script");
        rail_env(&mut terminal, dir)
            .env("TZ", ZONE)
            .env("VISUAL", visual);
        if let Some(server) = server {
            terminal
                .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
                .env(
                    "RAIL_TEST_GCAL_URL",
                    format!("{}/calendar/v3/", server.uri()),
                );
        }
        terminal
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

/// `rail calendar note <args>` in a pseudo-terminal with no question to answer: its exit code
/// and what it printed.
fn edited(dir: &tempfile::TempDir, editor: &str, args: &[&str]) -> (Option<i32>, String) {
    InTerminal::start(dir, None, editor, args).ended()
}

/// `flow` run, and run once more when the day in `ZONE` changed while it ran: the binary reads
/// today for itself, so a run across midnight compares two days.
fn on_one_day(flow: impl Fn()) {
    let before = today();
    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&flow));
    if today() != before {
        return flow();
    }
    if let Err(panic) = first {
        std::panic::resume_unwind(panic);
    }
}

/// The editor writes today's note and Rail saves it; `--print` prints it as written.
#[test]
fn note_today_saves_what_the_editor_wrote_and_print_prints_it() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);

        let (code, shown) = edited(&dir, WRITES_PLAN, &["today"]);

        assert_eq!(code, Some(0), "{shown:?}");
        assert!(shown.contains(&saved_today()), "{shown:?}");
        assert_eq!(printed(&dir, "today"), "Plan\n\tline two\n");
        assert_eq!(std::fs::read_dir(notes_dir(&dir)).unwrap().count(), 0);
    });
}

/// A file left for today's note opens in the editor with the notice, and its text is saved.
#[test]
fn a_file_left_for_todays_note_opens_with_the_notice() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        leave(&dir, &format!("day-{}", today()), "Left over\n");

        let (code, shown) = edited(&dir, KEEPS_IT, &["today"]);

        assert_eq!(code, Some(0), "{shown:?}");
        assert!(
            shown.contains(NOTICE) && shown.contains(&saved_today()),
            "{shown:?}"
        );
        assert_eq!(printed(&dir, "today"), "Left over\n");
    });
}

/// Emptying the note asks, and a no keeps it; `--remove` asks, and a yes removes it.
#[test]
fn emptying_the_note_asks_and_remove_removes_it_on_a_yes() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        assert!(
            piped(&dir, &["today", "--file", "-"], "Plan\n")
                .status
                .success()
        );
        let question = format!(
            "Remove the note for {}? [y/N] ",
            today().strftime("%a %Y-%m-%d")
        );

        let mut emptied = InTerminal::start(&dir, None, EMPTIES_IT, &["today"]);
        emptied.wait_for(&question);
        emptied.answer(b"n\r");
        let (declined, shown) = emptied.ended();
        let kept = printed(&dir, "today");
        let mut remove = InTerminal::start(&dir, None, KEEPS_IT, &["today", "--remove"]);
        remove.wait_for(&question);
        remove.answer(b"y\r");
        let (removed, removal) = remove.ended();

        assert_eq!(declined, Some(1), "{shown:?}");
        assert!(shown.contains("nothing was removed"), "{shown:?}");
        assert_eq!(kept, "Plan\n");
        assert_eq!(removed, Some(0), "{removal:?}");
        let words = format!("Removed the note for {}.", today().strftime("%a %Y-%m-%d"));
        assert!(removal.contains(&words), "{removal:?}");
        assert_eq!(printed(&dir, "today"), "");
    });
}

/// Without a terminal, `--file -` saves from a pipe and refuses an empty one, and `--remove` is
/// refused and the note stays.
#[test]
fn file_dash_saves_from_a_pipe_and_remove_without_a_terminal_is_refused() {
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);

        let saved = piped(&dir, &["today", "--file", "-"], "Plan\n");
        let empty = piped(&dir, &["today", "--file", "-"], " \n");
        let remove = piped(&dir, &["today", "--remove"], "y\n");

        assert!(saved.status.success(), "{saved:?}");
        assert_eq!(stdout_of(&saved), format!("{}\n", saved_today()));
        let empty_words = format!(
            "the file is empty; to remove a note, run `rail calendar note {} --remove` in a \
             terminal",
            today()
        );
        assert!(refused(&empty).contains(&empty_words), "{empty:?}");
        let remove_words = "refusing to remove a note without asking: stdin and stdout are not \
                            both a terminal; nothing was removed";
        assert!(refused(&remove).contains(remove_words), "{remove:?}");
        assert_eq!(printed(&dir, "today"), "Plan\n");
    });
}

/// In a fresh profile with no terminal, an empty pipe, a missing file, the editor and `--remove`
/// are refused in their words, and no daemon was started.
#[test]
fn refusals_come_before_any_daemon_starts() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let missing = dir.path().join("missing.md");
    let missing = missing.to_string_lossy();
    let cases: [(&[&str], &str); 4] = [
        (
            &["today", "--file", "-"],
            "the file is empty; to remove a note, run",
        ),
        (
            &["today", "--file", &missing],
            "Could not read the note file: ",
        ),
        (
            &["today"],
            "rail calendar note opens your editor, so it needs a terminal",
        ),
        (
            &["today", "--remove"],
            "refusing to remove a note without asking",
        ),
    ];

    for (args, words) in cases {
        let stderr = refused(&piped(&dir, args, ""));
        assert!(stderr.contains(words), "{args:?}: {stderr}");
    }
    let socket = dir.path().join("run").join("rail.sock");
    assert!(!socket.exists(), "a refusal started the daemon");
}

/// The note changes while the editor runs, so the save asks `Save yours over it?`; `answer`
/// ends that question. The exit code and what Rail printed.
fn changed_meanwhile(dir: &tempfile::TempDir, answer: &[u8]) -> (Option<i32>, String) {
    let mut edit = InTerminal::start(dir, None, &theirs_then(WRITES_MINE), &["today"]);
    edit.wait_for(SAVE_OVER);
    edit.answer(answer);
    edit.ended()
}

/// The next `note today` opens the kept "Mine" with the notice, and saves it.
fn the_kept_text_opens_next(dir: &tempfile::TempDir) {
    let (code, shown) = edited(dir, KEEPS_IT, &["today"]);
    assert_eq!(code, Some(0), "{shown:?}");
    assert!(
        shown.contains(NOTICE) && shown.contains(&saved_today()),
        "{shown:?}"
    );
    assert_eq!(printed(dir, "today"), "Mine\n");
}

/// A note changed meanwhile asks; a no keeps the text, which the next edit opens.
#[test]
fn a_note_changed_meanwhile_asks_and_a_no_keeps_the_text_for_the_next_edit() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);

        let (code, shown) = changed_meanwhile(&dir, b"n\r");

        assert_eq!(code, Some(1), "{shown:?}");
        assert!(
            shown.contains("the note changed while you were writing"),
            "{shown:?}"
        );
        assert!(shown.contains(KEPT), "{shown:?}");
        assert_eq!(printed(&dir, "today"), "Theirs\n");
        the_kept_text_opens_next(&dir);
    });
}

/// Ctrl-C at `Save yours over it?` saves nothing and exits 130; the file stays and the next
/// edit opens it.
#[test]
fn ctrl_c_at_the_question_keeps_the_text_for_the_next_edit() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);

        let (code, shown) = changed_meanwhile(&dir, b"\x03");

        assert_eq!(code, Some(130), "{shown:?}");
        assert!(shown.contains(KEPT), "{shown:?}");
        let file = notes_dir(&dir).join(format!("day-{}.txt", today()));
        assert_eq!(std::fs::read_to_string(file).unwrap(), "Mine\n");
        the_kept_text_opens_next(&dir);
    });
}

/// A note emptied after it changed meanwhile: a yes to the removal removes nothing, and the
/// other text stays.
#[test]
fn a_removal_of_a_note_changed_meanwhile_removes_nothing() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    on_one_day(|| {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        assert!(
            piped(&dir, &["today", "--file", "-"], "Plan\n")
                .status
                .success()
        );

        let mut edit = InTerminal::start(&dir, None, &theirs_then(EMPTIES_IT), &["today"]);
        edit.wait_for("[y/N] ");
        edit.answer(b"y\r");
        let (code, shown) = edit.ended();

        assert_eq!(code, Some(1), "{shown:?}");
        let words = "the note changed while you were writing; nothing was removed";
        assert!(shown.contains(words), "{shown:?}");
        assert_eq!(printed(&dir, "today"), "Theirs\n");
    });
}

/// The account's own all-day event "Retro", from yesterday to tomorrow in UTC, so on today in
/// any zone.
fn retro() -> Value {
    let today = today();
    json!({
        "kind": "calendar#event", "id": "retro", "status": "confirmed", "summary": "Retro",
        "etag": "\"1\"",
        "start": {"date": today.yesterday().unwrap().to_string()},
        "end": {"date": today.checked_add(2.days()).unwrap().to_string()},
        "organizer": {"email": "me@example.com", "self": true},
    })
}

/// The account's own all-day event "Budget sync" on `day`.
fn budget(day: Date) -> Value {
    json!({
        "kind": "calendar#event", "id": "budget", "status": "confirmed",
        "summary": "Budget sync", "etag": "\"1\"",
        "start": {"date": day.to_string()},
        "end": {"date": day.tomorrow().unwrap().to_string()},
        "organizer": {"email": "me@example.com", "self": true},
    })
}

/// Today in `AGENDA_ZONE`. Each flow below takes it once and names it to every command, so no
/// command picks a day of its own.
fn agenda_today() -> Date {
    Timestamp::now()
        .to_zoned_datetime(TimeZone::get(AGENDA_ZONE).unwrap())
        .date()
}

/// The account synced with "Budget sync" on `day`, whose note is set through `--file -`: the
/// mock and the event's number.
async fn noted_budget(dir: &tempfile::TempDir, day: Date) -> (MockServer, String) {
    let server = google(vec![budget(day)]).await;
    synced(dir, &server);
    let id = id_of(&agenda(dir, &server, day, 1), "Budget sync");
    let saved = piped(
        dir,
        &[&id, "--file", "-"],
        "Bring the sheet.\n\tAnd the pens.\n",
    );
    assert!(saved.status.success(), "{saved:?}");
    (server, id)
}

/// An event's note is what `show` prints under `Your note:`, a tab kept, before the number.
#[tokio::test]
async fn show_prints_the_events_note_before_its_number() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let (server, id) = noted_budget(&dir, agenda_today()).await;

    let out = calendar(&dir, &server, &["show", &id]);

    assert!(out.status.success(), "{out:?}");
    let shown = stdout_of(&out);
    let tail = format!("\n\nYour note:\nBring the sheet.\n\tAnd the pens.\n\n#{id}\n");
    assert!(shown.ends_with(&tail), "{shown:?}");
}

/// With a note on the day and one on its event, `agenda` prints the day's under its heading and
/// `note` before the event's number.
#[tokio::test]
async fn agenda_prints_the_days_note_and_marks_the_noted_event() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let day = agenda_today();
    let (server, id) = noted_budget(&dir, day).await;
    let saved = piped(&dir, &[&day.to_string(), "--file", "-"], "Plan.\nMore.\n");
    assert!(saved.status.success(), "{saved:?}");

    let shown = agenda(&dir, &server, day, 1);

    let heading = day.strftime("%a %Y-%m-%d");
    let event = format!("  all day      Budget sync  organizer  note  #{id}");
    assert_eq!(shown, format!("{heading}\n  note: Plan. …\n{event}\n"));
}

/// Once the calendar is off, `notes` lists the event's note as the kept note `k1`.
#[tokio::test]
async fn notes_lists_the_note_as_kept_once_the_calendar_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let day = agenda_today();
    let (server, _) = noted_budget(&dir, day).await;
    let off = calendar(&dir, &server, &["disable", "work"]);
    assert!(off.status.success(), "{off:?}");

    let out = calendar(&dir, &server, &["notes", "--from", &day.to_string()]);

    assert!(out.status.success(), "{out:?}");
    let heading = day.strftime("%a %Y-%m-%d");
    let kept = "  all day      Budget sync (not in Rail now)  Bring the sheet. …  k1";
    assert_eq!(stdout_of(&out), format!("{heading}\n{kept}\n"));
}

/// An event's first note is saved through its number and is `k1` in a fresh profile; a file left
/// for it opens with the notice through the event's number, and again through `k1`.
#[tokio::test]
async fn a_file_left_for_an_events_note_opens_by_its_number_and_by_k1() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let server = google(vec![retro()]).await;
    synced(&dir, &server);
    let local = Timestamp::now().to_zoned_datetime(TimeZone::get(AGENDA_ZONE).unwrap());
    let id = id_of(&agenda(&dir, &server, local.date(), 1), "Retro");
    let run = |editor: &str, when: &str| InTerminal::start(&dir, Some(&server), editor, &[when]);

    let (first, saved) = run("printf 'First\\n' > \"$1\"\n", &id).ended();
    leave(&dir, "note-1", "Left by number\n");
    let (by_number, shown) = run(KEEPS_IT, &id).ended();
    let through_number = printed(&dir, "k1");
    leave(&dir, "note-1", "Left by k1\n");
    let (by_k1, kept) = run(KEEPS_IT, "k1").ended();

    let on_event = format!("Saved your note on \"Retro\" (#{id}).");
    assert_eq!(first, Some(0), "{saved:?}");
    assert!(saved.contains(&on_event), "{saved:?}");
    assert_eq!(by_number, Some(0), "{shown:?}");
    assert!(
        shown.contains(NOTICE) && shown.contains(&on_event),
        "{shown:?}"
    );
    assert_eq!(through_number, "Left by number\n");
    assert_eq!(by_k1, Some(0), "{kept:?}");
    let on_k1 = "Saved your note on \"Retro\" (k1).";
    assert!(kept.contains(NOTICE) && kept.contains(on_k1), "{kept:?}");
    assert_eq!(printed(&dir, "k1"), "Left by k1\n");
}
