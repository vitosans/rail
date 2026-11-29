//! Public keystroke paths shared by the growing E01 journey.

use super::Terminal;
use super::http::{Http, SECRET};

pub(super) async fn palette(terminal: &mut Terminal, command: &str) {
    terminal.keys(b":");
    terminal
        .wait("command palette opened", |frame| {
            frame.contains("Command palette")
        })
        .await;
    terminal.keys(command.as_bytes());
    terminal
        .wait("matching palette result, separate from query", |frame| {
            frame.matches(command).count() >= 2
        })
        .await;
    terminal.keys(b"\r");
}

pub(super) async fn complete_setup(terminal: &mut Terminal, http: &mut Http) {
    super::open_initial_setup(terminal).await;
    connect_jev(terminal, http).await;
    // Successful authentication focuses Continue for review.
    terminal.keys(b"\r");
    terminal
        .wait("setup review before commit", |frame| {
            frame.contains("3  REVIEW") && frame.contains("reader@example.test")
        })
        .await;
    terminal.capture("setup-review");
    terminal.keys(b"\r");
    terminal
        .wait("authoritative setup completion", |frame| {
            frame.contains("SETUP SAVED") && frame.contains("Start reading")
        })
        .await;
    terminal.capture("setup-saved");
    assert_eq!(http.counts().evaluations, 0, "no split means no evaluation");
    terminal.keys(b"\r");
    terminal
        .wait("reading after setup", |frame| {
            active_scope(frame, "All inboxes")
                && frame.contains("SPLITS")
                && !frame.contains("SETUP SAVED")
        })
        .await;
}

async fn connect_jev(terminal: &mut Terminal, http: &Http) {
    approve_reader(terminal, http).await;
    terminal.keys(SECRET.as_bytes());
    let dots = "•".repeat(SECRET.chars().count());
    let stars = "*".repeat(SECRET.chars().count());
    terminal
        .wait("complete key entry is visibly masked", |frame| {
            frame.contains(&dots) || frame.contains(&stars)
        })
        .await;
    terminal.capture("setup-key-masked");
    terminal.keys(b"\r");
    terminal
        .wait("actual models verification", |frame| {
            frame.contains("Credential ready for this session")
        })
        .await;
    assert_eq!(http.counts().models, 1, "one explicit authentication probe");
    assert_eq!(http.counts().evaluations, 0);
}

pub(super) async fn approve_reader(terminal: &mut Terminal, http: &Http) {
    let probes = http.counts().models;
    terminal
        .wait("hosted disclosure with both accounts unchecked", |frame| {
            frame.contains("1  DATA AND ACCOUNTS")
                && frame.contains("TypeSafe")
                && frame.contains("[ ] reader@example.test")
                && frame.contains("[ ] other@example.test")
        })
        .await;
    terminal.keys(b" ");
    terminal
        .wait("only the reader is selected for hosted sorting", |frame| {
            frame.contains("[x] reader@example.test") && frame.contains("[ ] other@example.test")
        })
        .await;
    assert_eq!(http.counts().models, probes, "selection alone cannot probe");
    activate_setup(terminal, "I agree for selected accounts").await;
    terminal
        .wait("consented account proceeds to key verification", |frame| {
            frame.contains("2  CONNECT JEV") && frame.contains("Private file")
        })
        .await;
    assert_eq!(
        http.counts().models,
        probes,
        "verification is a separate action"
    );
}

pub(super) fn focused_setup_control(frame: &str) -> Option<&str> {
    frame.lines().find_map(|line| {
        line.split_once("› ")
            .or_else(|| line.split_once("> "))
            .map(|(_, label)| label.split('│').next().unwrap_or_default().trim_end())
    })
}

pub(super) async fn activate_setup(terminal: &mut Terminal, label: &str) {
    let desired = format!("[{label}]");
    let mut previous = None;
    for _ in 0..16 {
        let frame = terminal
            .wait_for_draw("next visible setup control focused", |frame| {
                focused_setup_control(frame).is_some_and(|focus| Some(focus) != previous.as_deref())
            })
            .await;
        let focus = focused_setup_control(&frame).expect("focused setup control");
        if focus == desired {
            terminal.keys(b"\r");
            return;
        }
        previous = Some(focus.to_owned());
        terminal.keys(b"\t");
    }
    panic!("setup control {label:?} was not focusable");
}

#[test]
fn setup_focus_waits_for_a_complete_draw_and_recognizes_empty_fields() {
    use super::super::e01_screen::Screen;

    let mut screen = Screen::new(48, 2);
    let mut bytes = Vec::new();
    for (chunk, focus) in [
        ("│  [Cancel]     │\x1b[?25l", None),
        ("\x1b[1;1H│›            │\x1b[?25h\x1b[1;4H", Some("")),
        ("\x1b[1;1H│  \x1b[2;1H│› [Enable", None),
        (" split inboxes]  │\x1b[?25", None),
        ("l", Some("[Enable split inboxes]")),
        (
            "\x1b[2;1H│> [Cancel]            │\x1b[?25l",
            Some("[Cancel]"),
        ),
    ] {
        bytes.extend_from_slice(chunk.as_bytes());
        screen.update(&bytes);
        assert_eq!(screen.drawn_text().and_then(focused_setup_control), focus);
    }
}

pub(super) async fn create(terminal: &mut Terminal, name: &str, question: &str) {
    palette(terminal, "New split inbox").await;
    terminal
        .wait("new split choices include the scratch editor", |frame| {
            frame.contains("New split inbox") && frame.contains("From scratch")
        })
        .await;
    terminal.keys(b"\x1b[F");
    terminal
        .wait("From scratch is focused", |frame| {
            frame.contains("> From scratch")
        })
        .await;
    terminal.keys(b"\r");
    terminal
        .wait("normal split editor", |frame| {
            frame.contains("Create split") && frame.contains("What belongs here?")
        })
        .await;
    terminal.keys(name.as_bytes());
    terminal.keys(b"\t");
    terminal.keys(question.as_bytes());
    terminal
        .wait("editor displays the complete draft", |frame| {
            frame.contains(name) && frame.contains(question)
        })
        .await;
    terminal.capture("create-split-fields");
    focus_removing_save(terminal).await;
    terminal.capture("create-split-save-ready");
    terminal.keys(b"\r");
    terminal
        .wait("actual saved split in manager", |frame| {
            frame.contains("Manage splits")
                && frame.contains(name)
                && !frame.contains("Saving or loading")
        })
        .await;
    terminal.capture("manage-splits-after-create");
    terminal.keys(b"\x1b");
    terminal
        .wait("mail with newly saved split", |frame| {
            frame.contains("SPLITS") && frame.contains(name) && !frame.contains("Manage splits")
        })
        .await;
}

/// These routing journeys explicitly choose to take matches out of Unsorted.
pub(super) async fn focus_removing_save(terminal: &mut Terminal) {
    // Starting in Question, expand Advanced and tab past Filter to Remove.
    terminal.keys(b"\t\r\t\t");
    terminal
        .wait("new split keeps matches in Unsorted by default", |frame| {
            frame.contains("> Remove from Unsorted: No")
        })
        .await;
    terminal.keys(b"\r");
    terminal
        .wait("removal from Unsorted explicitly enabled", |frame| {
            frame.contains("> Remove from Unsorted: Yes")
        })
        .await;
    // Hide is the remaining advanced field before Save.
    terminal.keys(b"\t\t");
    terminal
        .wait("focused Save is ready with removal enabled", |frame| {
            frame.contains("Create split")
                && !frame.contains("Saving or loading")
                && !frame.contains("Refreshing split choices")
                && frame.lines().any(|line| {
                    line.split_once("> ").is_some_and(|(_, value)| {
                        value
                            .split('│')
                            .next()
                            .is_some_and(|cell| cell.trim_end() == "Save")
                    })
                })
        })
        .await;
}

pub(super) fn active_scope(frame: &str, name: &str) -> bool {
    frame
        .lines()
        .any(|line| line.contains("Rail") && line.contains(name))
}

pub(super) fn sidebar_ready(frame: &str) -> bool {
    frame
        .lines()
        .filter_map(|line| line.split_once('│').map(|(sidebar, _)| sidebar.trim()))
        .any(|sidebar| sidebar == "SPLITS · hosted")
}

pub(super) fn sidebar_count(frame: &str, name: &str, count: &str) -> bool {
    let expected = format!("{name} {count}");
    frame
        .lines()
        .filter_map(|line| line.split_once('│').map(|(sidebar, _)| sidebar.trim()))
        .skip_while(|sidebar| !sidebar.starts_with("SPLITS"))
        .skip(1)
        .take_while(|sidebar| *sidebar != "ACCOUNTS")
        .any(|sidebar| {
            sidebar
                .split_whitespace()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" ")
                == expected
        })
}

pub(super) async fn next_scope(terminal: &mut Terminal, name: &str) {
    palette(terminal, "Next split inbox").await;
    terminal
        .wait("real selected split scope", |frame| {
            active_scope(frame, name) && !frame.contains("Command palette")
        })
        .await;
}

pub(super) async fn inbox(terminal: &mut Terminal) {
    palette(terminal, "Go to the unified inbox").await;
    terminal
        .wait("ordinary Inbox preserved", |frame| {
            active_scope(frame, "All inboxes")
                && frame.contains("subject-0")
                && frame.contains("subject-1")
                && frame.contains("subject-2")
        })
        .await;
}
