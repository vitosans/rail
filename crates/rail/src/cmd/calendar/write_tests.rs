use std::path::PathBuf;

use clap::Parser;
use rail_core::calendar::event::{EventChanges, TextChange};
use rail_core::config::AccountKind;
use rail_core::ops::{
    CalendarChangeResponse, QueuedWrite, RowToken, WriteKind, WriteScope, WriteState,
    added_then_gone, cannot_edit_here, doubt_unsettled, edit_refusal, may_have_added,
};
use serde_json::{Value, json};

use super::*;
use crate::cli::{CalendarCommand, Cli, Command};
use crate::cmd::calendar::write_flow::tests::{
    LUNCH, QUEUED_16, Ran, Scripted, ZONE, calendar, changes, leaves_it, listed, no_editor, queued,
    ran, refusal, retro, shown,
};
use crate::tui::event_file::UNCHANGED;

/// `calendar.writes`' answer: row 12, a `kind` change of the work account in `state`.
pub(crate) fn listing(kind: WriteKind, state: WriteState) -> Value {
    let write = QueuedWrite {
        row: RowToken {
            row: 12,
            client_token: "t12".to_string(),
        },
        account: "work".to_string(),
        kind,
        state,
        scope: WriteScope::One,
        label: Untrusted::new("Lunch".to_string()),
        starts: None,
        attempts: 1,
        not_before: 0,
        expires_at: 0,
        last_error: None,
        answer: None,
        editable: true,
    };
    json!({ "writes": [serde_json::to_value(write).unwrap()], "truncated": false })
}

/// `calendar.change`'s answer for row 12, on calendar 2: a new event's `text`, or the
/// `changes` to `event`.
pub(crate) fn change(
    kind: WriteKind,
    event: Option<i64>,
    text: Option<&str>,
    changes: Option<EventChanges>,
) -> Value {
    let state = if kind == WriteKind::Create {
        WriteState::Queued
    } else {
        WriteState::Failed
    };
    let (calendar, scope, text) = (2, WriteScope::One, text.map(str::to_string));
    let answer = CalendarChangeResponse {
        kind,
        state,
        calendar,
        event,
        scope,
        text,
        changes,
    };
    serde_json::to_value(answer).unwrap()
}

/// `edit --change r<row>` over `daemon`.
async fn edit_change(
    daemon: &Scripted,
    row: OutboxId,
    input: &str,
    editor: &mut dyn FnMut(&Path) -> Result<i32, String>,
) -> Ran {
    ran(daemon, input, editor, async |s| s.edit_change(row).await).await
}

/// A waiting new event opens on its saved text; saved changed, it takes the waiting one's
/// place, whose token the queue gave.
#[tokio::test]
async fn edit_change_of_a_waiting_new_event_opens_its_text_and_takes_its_place() {
    let daemon = Scripted::default()
        .then(
            "calendar.writes",
            listing(WriteKind::Create, WriteState::Queued),
        )
        .then(
            "calendar.change",
            change(WriteKind::Create, None, Some(LUNCH), None),
        )
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.create", queued(16));

    let ran = edit_change(&daemon, 12, "y\n", &mut changes("Lunch", "Lunch at noon")).await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    let saved =
        format!("Saved the new event \"Lunch at noon\" again (replaces r12). {QUEUED_16}\n");
    assert!(ran.out.ends_with(&saved), "{}", ran.out);
    assert_eq!(
        daemon.request("calendar.change")["row"],
        json!({"row": 12, "client_token": "t12"})
    );
    let sent = daemon.request("calendar.create");
    assert_eq!(sent["replaces"], json!({"row": 12, "client_token": "t12"}));
    assert_eq!(
        (sent["calendar"].as_i64(), sent["grace"].as_bool()),
        (Some(2), Some(false))
    );
    assert_eq!(ran.left, Some(0));
}

#[tokio::test]
async fn edit_change_of_a_new_event_left_as_it_was_saves_nothing() {
    let daemon = Scripted::default()
        .then(
            "calendar.writes",
            listing(WriteKind::Create, WriteState::Queued),
        )
        .then(
            "calendar.change",
            change(WriteKind::Create, None, Some(LUNCH), None),
        )
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]));

    let ran = edit_change(&daemon, 12, "", &mut leaves_it()).await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert_eq!(
        (ran.out.as_str(), ran.err.as_str()),
        ("", &*format!("{UNCHANGED}\n"))
    );
}

/// A failed change opens written over the event as a read shows it now, so saved as it opened
/// it still changes the event: its review shows, and a yes sends it again in its place.
#[tokio::test]
async fn edit_change_of_a_failed_update_left_as_it_opened_shows_its_review_and_asks() {
    let place = TextChange {
        before: Untrusted::new("Room 4".to_string()),
        after: "Room 5".to_string(),
    };
    let moved = EventChanges {
        place: Some(place),
        ..EventChanges::default()
    };
    let daemon = Scripted::default()
        .then(
            "calendar.writes",
            listing(WriteKind::Update, WriteState::Failed),
        )
        .then(
            "calendar.change",
            change(WriteKind::Update, Some(12), None, Some(moved)),
        )
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.update", queued(16));

    let ran = edit_change(&daemon, 12, "y\n", &mut leaves_it()).await;

    let review = "Retro\nMon 2030-01-07 12:00-12:30\n\nWhere: Room 5 (was Room 4)\nSave? [y/N] ";
    let saved = format!("Saved your changes to \"Retro\" again (replaces r12). {QUEUED_16}\n");
    assert_eq!(ran.out, format!("{review}{saved}"));
    let sent = daemon.request("calendar.update");
    assert_eq!(sent["replaces"], json!({"row": 12, "client_token": "t12"}));
    assert_eq!(sent["changes"]["place"]["after"], "Room 5");
}

/// A failed change of the whole series opens with no times, and is sent again for the series,
/// with no version, in its place.
#[tokio::test]
async fn edit_change_of_a_failed_series_update_opens_without_times_and_sends_the_series() {
    let none = Some(EventChanges::default());
    let mut series = change(WriteKind::Update, Some(12), None, none);
    series["scope"] = json!("series");
    let daemon = Scripted::default()
        .then(
            "calendar.writes",
            listing(WriteKind::Update, WriteState::Failed),
        )
        .then("calendar.change", series)
        .then("calendar.event", shown(&retro(true)))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.update", queued(16));
    let mut opened = String::new();
    let mut editor = |path: &Path| {
        opened = std::fs::read_to_string(path).unwrap();
        changes("Where: Room 4", "Where: Room 5")(path)
    };

    let ran = edit_change(&daemon, 12, "y\n", &mut editor).await;

    let times = opened.contains("\nStart:") || opened.contains("\nEnd:");
    assert!(!times, "{opened}");
    let sent = daemon.request("calendar.update");
    assert_eq!(sent["scope"], "series");
    assert_eq!(sent["base_etag"], Value::Null);
    assert_eq!(sent["replaces"], json!({"row": 12, "client_token": "t12"}));
    let saved = format!("Saved your changes to \"Retro\" again (replaces r12). {QUEUED_16}\n");
    assert!(ran.out.ends_with(&saved), "{}", ran.out);
}

/// A queued change, and a new event an earlier try may have added, are refused by the daemon
/// in its words; nothing is written and no check is sent.
#[tokio::test]
async fn edit_change_the_daemon_refuses_ends_with_its_words_and_writes_no_file() {
    let refusals = [
        (WriteKind::Update, WriteState::Queued, cannot_edit_here(12)),
        (
            WriteKind::Create,
            WriteState::Queued,
            doubt_unsettled(AccountKind::Gmail),
        ),
        (WriteKind::Create, WriteState::Failed, may_have_added(12)),
        (WriteKind::Create, WriteState::Failed, added_then_gone(12)),
    ];

    for (kind, state, words) in refusals {
        let daemon = Scripted::default()
            .then("calendar.writes", listing(kind, state))
            .fails("calendar.change", refusal(&words));

        let ran = edit_change(&daemon, 12, "", &mut no_editor).await;

        assert_eq!(ran.error(), words);
        assert_eq!(
            (daemon.asked(), ran.left),
            (vec!["calendar.writes", "calendar.change"], None)
        );
    }
}

/// A row the queue does not hold is refused before the daemon is asked for it, and a change
/// of a kind no file holds is refused in the daemon's words.
#[tokio::test]
async fn edit_change_of_a_row_not_queued_or_not_a_file_is_refused() {
    let missing = Scripted::default().then(
        "calendar.writes",
        listing(WriteKind::Create, WriteState::Queued),
    );
    let deletion = Scripted::default()
        .then(
            "calendar.writes",
            listing(WriteKind::Delete, WriteState::Failed),
        )
        .then(
            "calendar.change",
            change(WriteKind::Delete, Some(12), None, None),
        );

    let not_queued = edit_change(&missing, 13, "", &mut no_editor).await;
    let no_file = edit_change(&deletion, 12, "", &mut no_editor).await;

    assert_eq!(not_queued.error(), "no queued change r13");
    assert_eq!(
        (missing.asked(), not_queued.left),
        (vec!["calendar.writes"], None)
    );
    assert_eq!(
        (no_file.error(), no_file.left),
        (cannot_edit_here(12), None)
    );
}

#[test]
fn new_without_a_calendar_takes_the_one_that_takes_new_events() {
    let calendars = vec![calendar(1, "Holidays", false), calendar(2, "Team", true)];

    let chosen = chosen(calendars, None).unwrap();

    assert_eq!(chosen.id, 2);
}

#[test]
fn new_without_a_calendar_refuses_none_or_several_that_take_new_events() {
    let none = chosen(vec![calendar(1, "Holidays", false)], None)
        .err()
        .unwrap();
    let both = vec![calendar(1, "Team", true), calendar(2, "Home", true)];
    let several = chosen(both, None).err().unwrap();

    assert_eq!(
        none.to_string(),
        "no calendar here takes new events: turn the calendar on for an account with a \
         calendar you can write to"
    );
    assert_eq!(
        several.to_string(),
        "several calendars take new events; choose one with --calendar (rail calendar list \
         shows their ids)"
    );
}

#[test]
fn new_with_a_calendar_takes_it_and_refuses_one_not_listed_or_read_only() {
    let calendars = || vec![calendar(1, "Holidays", false), calendar(2, "Team", true)];

    let team = chosen(calendars(), Some(2)).unwrap();
    let missing = chosen(calendars(), Some(9)).err().unwrap();
    let read_only = chosen(calendars(), Some(1)).err().unwrap();

    assert_eq!(team.id, 2);
    assert_eq!(
        missing.to_string(),
        "no calendar #9 (rail calendar list shows their ids)"
    );
    let words = edit_refusal(&calendar(1, "Holidays", false), None, false).unwrap();
    assert_eq!(read_only.to_string(), words);
}

#[test]
fn a_file_error_names_its_line_in_lower_case_and_a_value_error_is_its_sentence() {
    let form = FileError {
        line: Some(3),
        message: "unknown header \"Zone\u{1b}\"".to_string(),
    };
    let value = FileError {
        line: None,
        message: "Start and End must both have a time, or both be dates.".to_string(),
    };

    assert_eq!(
        file_message(&form),
        "line 3: unknown header \"Zone\\u{1b}\""
    );
    assert_eq!(
        file_message(&value),
        "Start and End must both have a time, or both be dates."
    );
}

#[test]
fn the_added_line_names_the_title_and_calendar_escaped_then_the_queue_sentence() {
    let team = calendar(2, "Team\u{202e}", true);

    let line = added_line("Lunch\u{7}", &team, 15);

    assert_eq!(
        line,
        "Added \"Lunch\\u{7}\" to Team\\u{202e} (work). Queued as r15: rail calendar queue \
         shows it, rail calendar undo r15 takes it back while it waits."
    );
}

#[tokio::test]
async fn new_from_standard_input_sends_the_draft_with_no_question_and_says_it_was_added() {
    let daemon = Scripted::default()
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.create", queued(15));

    let ran = ran(&daemon, LUNCH, &mut no_editor, async |session| {
        session.new_event(None, Some(Path::new("-"))).await
    })
    .await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert_eq!(
        ran.out,
        "Added \"Lunch\" to Team (work). Queued as r15: rail calendar queue shows it, rail \
         calendar undo r15 takes it back while it waits.\n"
    );
    assert_eq!(ran.err, "");
    assert_eq!(daemon.asked(), ["calendar.list", "calendar.create"]);
    let sent = daemon.request("calendar.create");
    assert_eq!(sent["calendar"], 2);
    assert_eq!(sent["draft"]["title"], "Lunch");
    assert_eq!(sent["zone"], ZONE);
    assert_eq!(sent["text"], LUNCH);
    assert_eq!(sent["replaces"], Value::Null);
    assert_eq!(sent["grace"], false);
    assert_ne!(sent["client_token"].as_str().unwrap(), "");
}

#[tokio::test]
async fn new_from_a_file_with_a_bad_line_says_which_and_sends_nothing() {
    let daemon = Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)]));
    let text = "Title: Lunch\nStart: 2030-01-07 12:00\nZone: Mars\n";

    let ran = ran(&daemon, text, &mut no_editor, async |session| {
        session.new_event(None, Some(Path::new("-"))).await
    })
    .await;

    assert_eq!(ran.error(), "line 3: unknown header \"Zone\"");
    assert_eq!(ran.out, "");
    assert_eq!(daemon.asked(), ["calendar.list"]);
}

#[tokio::test]
async fn new_from_a_file_the_daemon_refuses_ends_with_its_words() {
    let daemon = Scripted::default()
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .fails(
            "calendar.create",
            refusal("Team (work) cannot make a meeting."),
        );

    let ran = ran(&daemon, LUNCH, &mut no_editor, async |session| {
        session.new_event(None, Some(Path::new("-"))).await
    })
    .await;

    assert_eq!(ran.error(), "Team (work) cannot make a meeting.");
    assert_eq!(ran.out, "");
}

#[tokio::test]
async fn new_on_a_calendar_whose_account_is_not_configured_says_so_and_sends_nothing() {
    let mut elsewhere = calendar(2, "Team", true);
    elsewhere.account = "home\u{1b}".to_string();
    let daemon = Scripted::default().then("calendar.list", listed(vec![elsewhere]));

    let ran = ran(&daemon, LUNCH, &mut no_editor, async |session| {
        session.new_event(None, Some(Path::new("-"))).await
    })
    .await;

    assert_eq!(
        ran.error(),
        "no account named \"home\\u{1b}\" in config.toml, so Rail cannot write to its calendars"
    );
    assert_eq!(daemon.asked(), ["calendar.list"]);
}

/// `--file PATH` reads the file there; a missing one says why without its path, and nothing is
/// sent.
#[tokio::test]
async fn new_from_a_file_path_reads_it_and_a_missing_one_says_why_without_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let (path, gone) = (dir.path().join("lunch.txt"), dir.path().join("gone.txt"));
    std::fs::write(&path, LUNCH).unwrap();
    let team = || listed(vec![calendar(2, "Team", true)]);
    let on_team = || Scripted::default().then("calendar.list", team());
    let (daemon, nothing) = (on_team().then("calendar.create", queued(15)), on_team());

    let read = ran(&daemon, "", &mut no_editor, async |s| {
        s.new_event(None, Some(&path)).await
    })
    .await;
    let missing = ran(&nothing, "", &mut no_editor, async |s| {
        s.new_event(None, Some(&gone)).await
    })
    .await;

    let added = read.out.starts_with("Added \"Lunch\" to Team (work).");
    assert!(added, "{}", read.out);
    assert_eq!(daemon.request("calendar.create")["text"], LUNCH);
    let error = missing.error();
    let why = error.strip_prefix("could not read the event file: ");
    assert!(why.is_some(), "{error}");
    let named = error.contains("gone.txt") || error.contains(&*dir.path().to_string_lossy());
    assert!(!named, "{error}");
    assert_eq!(nothing.asked(), ["calendar.list"]);
}

/// A title past the summary limit is cut as a read cuts it, in the Added and Saved lines.
#[tokio::test]
async fn a_long_title_is_cut_in_the_added_and_saved_lines() {
    let long = "L".repeat(SUMMARY_CHARS + 10);
    let cut = format!("{}…", "L".repeat(SUMMARY_CHARS - 1));
    let team = || listed(vec![calendar(2, "Team", true)]);
    let adding = Scripted::default()
        .then("calendar.list", team())
        .then("calendar.create", queued(15));
    let editing = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", team())
        .then("calendar.update", queued(16));
    let mut renames = |path: &Path| {
        let text = std::fs::read_to_string(path).unwrap();
        std::fs::write(path, text.replace("Retro", &long)).unwrap();
        Ok(0)
    };

    let text = LUNCH.replace("Lunch", &long);
    let added = ran(&adding, &text, &mut no_editor, async |s| {
        s.new_event(None, Some(Path::new("-"))).await
    })
    .await;
    let saved = ran(&editing, "y\n", &mut renames, async |s| {
        s.edit_event(12, false).await
    })
    .await;

    let added_line = format!("Added \"{cut}\" to Team (work).");
    assert!(added.out.starts_with(&added_line), "{}", added.out);
    let saved_line = format!("Saved your changes to \"{cut}\" (#12). {QUEUED_16}\n");
    assert!(saved.out.ends_with(&saved_line), "{}", saved.out);
}

/// The calendar subcommand `args` parse to, or clap's refusal.
fn parsed(args: &[&str]) -> Result<CalendarCommand, clap::Error> {
    let cli = Cli::try_parse_from([&["rail", "calendar"], args].concat())?;
    match cli.command {
        Some(Command::Calendar { command }) => Ok(command),
        other => panic!("{other:?}"),
    }
}

#[test]
fn new_takes_a_calendar_written_3_or_hash_3_and_a_file_or_standard_input() {
    let new = |args: &[&str]| match parsed(&[&["new"], args].concat()) {
        Ok(CalendarCommand::New { calendar, file }) => (calendar, file),
        other => panic!("{other:?}"),
    };

    assert_eq!(new(&[]), (None, None));
    assert_eq!(new(&["--calendar", "3"]), (Some(3), None));
    let from_input = new(&["--calendar", "#3", "--file", "-"]);
    assert_eq!(from_input, (Some(3), Some(PathBuf::from("-"))));
}

/// A malformed calendar is a usage error, which exits 2, in words that say what the list prints.
#[test]
fn a_calendar_that_is_not_a_number_is_refused_as_misuse_in_the_lists_words() {
    for bad in [
        "team",
        "#",
        "3x",
        "#3#",
        "--calendar=-3",
        "99999999999999999999",
    ] {
        let args = if bad.starts_with("--") {
            vec!["new", bad]
        } else {
            vec!["new", "--calendar", bad]
        };

        let refused = parsed(&args).unwrap_err();

        assert_eq!(refused.exit_code(), 2, "{bad}");
        let words = refused.to_string();
        assert!(
            words.contains("a calendar id is a number such as 3, as rail calendar list prints it"),
            "{bad}: {words}"
        );
    }
}

#[test]
fn edit_takes_an_event_or_a_queued_change_but_not_both() {
    let edit = |args: &[&str]| match parsed(&[&["edit"], args].concat()) {
        Ok(CalendarCommand::Edit { id, series, change }) => (id, series, change),
        other => panic!("{other:?}"),
    };

    assert_eq!(edit(&["812"]), (Some(812), false, None));
    assert_eq!(edit(&["812", "--series"]), (Some(812), true, None));
    assert_eq!(edit(&["--change", "r12"]), (None, false, Some(12)));
    assert_eq!(edit(&["--change", "12"]), (None, false, Some(12)));
    assert_eq!(edit(&["--", "-12"]), (Some(-12), false, None));
    let misuse: [&[&str]; 5] = [
        &[],
        &["--series"],
        &["812", "--change", "r12"],
        &["--change", "r12", "--series"],
        &["--change", "x12"],
    ];
    for args in misuse {
        let refused = parsed(&[&["edit"], args].concat()).unwrap_err();
        assert_eq!(refused.exit_code(), 2, "{args:?}: {refused}");
    }
}

/// `--change` reads a row as `rail calendar undo` does, and refuses a malformed one in its words.
#[test]
fn a_change_that_is_not_a_row_is_refused_in_the_queues_words() {
    let refused = parsed(&["edit", "--change", "-12"]).unwrap_err();

    assert_eq!(refused.exit_code(), 2);
    let words = refused.to_string();
    assert!(words.contains("not a queued change: -12"), "{words}");
}

#[test]
fn delete_takes_an_event_and_the_series_flag() {
    let delete = |args: &[&str]| match parsed(&[&["delete"], args].concat()) {
        Ok(CalendarCommand::Delete { id, series }) => (id, series),
        other => panic!("{other:?}"),
    };

    assert_eq!(delete(&["812"]), (812, false));
    assert_eq!(delete(&["812", "--series"]), (812, true));
    assert_eq!(delete(&["--", "-12"]), (-12, false));
    assert_eq!(parsed(&["delete"]).unwrap_err().exit_code(), 2);
    assert_eq!(parsed(&["delete", "x"]).unwrap_err().exit_code(), 2);
}
