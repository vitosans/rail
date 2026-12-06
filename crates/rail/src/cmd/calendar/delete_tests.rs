use rail_core::calendar::model::{Response, Role};
use rail_core::ops::{
    AttendeeInfo, EventDetail, NO_SERIES, Untrusted, WriteKind, WriteState, edit_refusal,
};

use crate::cmd::calendar::write_flow::tests::{
    QUEUED_16, Ran, Scripted, calendar, listed, marked, no_editor, queued, ran, refusal, retro,
    shown,
};

/// `delete 12` with `series` over `daemon`, `input` the answer to its question.
async fn deleted(daemon: &Scripted, series: bool, input: &str) -> Ran {
    ran(daemon, input, &mut no_editor, async |s| {
        s.delete_event(12, series).await
    })
    .await
}

/// `calendar.event` gives `detail`, then `calendar.list` Team (2), which takes changes.
fn on_team(detail: &EventDetail) -> Scripted {
    Scripted::default()
        .then("calendar.event", shown(detail))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
}

/// `address` invited in `role`.
fn guest(address: &str, role: Role) -> AttendeeInfo {
    AttendeeInfo {
        address: Untrusted::new(address.to_string()),
        name: None,
        role,
        response: Response::Accepted,
    }
}

#[tokio::test]
async fn delete_shows_who_is_told_asks_and_a_yes_sends_the_deletion() {
    let mut detail = retro(false);
    detail.attendees = vec![
        guest("ann@example.com", Role::Required),
        guest("me@example.com", Role::Required),
        guest("room-4@example.com", Role::Resource),
    ];
    let daemon = on_team(&detail).then("calendar.delete", queued(16));

    let ran = deleted(&daemon, false, "y\n").await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    let rows = "Retro\nMon 2030-01-07 12:00-12:30\nCalendar: Team (work)\n1 guest is told it is \
                cancelled.\n";
    let said = format!("Delete? [y/N] Deleting \"Retro\" (#12). {QUEUED_16}\n");
    assert_eq!(ran.out, format!("{rows}{said}"));
    let sent = daemon.request("calendar.delete");
    assert_eq!(
        (sent["event"].as_i64(), sent["scope"].as_str()),
        (Some(12), Some("one"))
    );
    assert_eq!(sent["grace"].as_bool(), Some(false));
    let token = sent["client_token"].as_str();
    assert!(token.is_some_and(|token| !token.is_empty()), "{sent}");
    assert_eq!((ran.err.as_str(), ran.left), ("", None));
}

#[tokio::test]
async fn delete_of_a_repeating_event_asks_about_the_occurrence_or_the_whole_series() {
    let mut series = retro(true);
    series.event.summary = Untrusted::new("Retro\u{202e}".to_string());
    let one = on_team(&series);
    let all = on_team(&series).then("calendar.delete", queued(16));

    let occurrence = deleted(&one, false, "n\n").await;
    let whole = deleted(&all, true, "y\n").await;

    let asked = occurrence.out.ends_with("Delete this occurrence? [y/N] ");
    assert!(asked, "{}", occurrence.out);
    assert_eq!(occurrence.error(), "nothing was deleted");
    assert_eq!(one.asked(), ["calendar.event", "calendar.list"]);
    let rows = "Retro\\u{202e}\nMon 2030-01-07 12:00-12:30\nCalendar: Team (work)\n";
    let said = "Delete the whole series? [y/N] Deleting \"Retro\\u{202e}\" (#12).";
    assert_eq!(whole.out, format!("{rows}{said} {QUEUED_16}\n"));
    assert_eq!(all.request("calendar.delete")["scope"], "series");
}

#[tokio::test]
async fn delete_of_the_series_of_a_one_off_is_refused_before_the_question() {
    let daemon = Scripted::default().then("calendar.event", shown(&retro(false)));

    let ran = deleted(&daemon, true, "y\n").await;

    assert_eq!(ran.error(), NO_SERIES);
    assert_eq!(
        (ran.out.as_str(), daemon.asked()),
        ("", vec!["calendar.event"])
    );
}

#[tokio::test]
async fn delete_refuses_a_read_only_calendar_a_guest_and_a_waiting_deletion_before_asking() {
    let mut invited = retro(false);
    invited.event.my_response = Response::Accepted;
    let deleting = marked(WriteKind::Delete, WriteState::Queued);
    let cases = [
        (retro(false), calendar(2, "Team", false), false),
        (invited, calendar(2, "Team", true), false),
        (deleting, calendar(2, "Team", true), true),
    ];

    for (detail, team, waiting) in cases {
        let words = edit_refusal(&team, Some(&detail.event), waiting);
        let daemon = Scripted::default()
            .then("calendar.event", shown(&detail))
            .then("calendar.list", listed(vec![team]));

        let ran = deleted(&daemon, false, "y\n").await;

        assert!(words.is_some());
        assert_eq!((Some(ran.error()), ran.out.as_str()), (words, ""));
    }
}

#[tokio::test]
async fn a_deletion_the_daemon_refuses_ends_with_its_words() {
    let words = "Google Calendar is not answering";
    let daemon = on_team(&retro(false)).fails("calendar.delete", refusal(words));

    let ran = deleted(&daemon, false, "y\n").await;

    assert_eq!(ran.error(), words);
    assert!(ran.out.ends_with("Delete? [y/N] "), "{}", ran.out);
}

/// A change waiting to be sent, or a deletion that failed, does not stop a deletion.
#[tokio::test]
async fn delete_asks_of_an_event_with_a_waiting_change_or_a_failed_deletion() {
    let marks = [
        (WriteKind::Update, WriteState::Queued),
        (WriteKind::Delete, WriteState::Failed),
    ];
    for (kind, state) in marks {
        let daemon = on_team(&marked(kind, state));

        let ran = deleted(&daemon, false, "n\n").await;

        assert_eq!(ran.error(), "nothing was deleted");
        assert!(ran.out.ends_with("Delete? [y/N] "), "{}", ran.out);
    }
}

/// An event with no title is `(no title)` in its rows and in the line after a yes.
#[tokio::test]
async fn delete_of_an_event_with_no_title_calls_it_so() {
    let mut untitled = retro(false);
    untitled.event.summary = Untrusted::new(String::new());
    let daemon = on_team(&untitled).then("calendar.delete", queued(16));

    let ran = deleted(&daemon, false, "y\n").await;

    let rows = "(no title)\nMon 2030-01-07 12:00-12:30\nCalendar: Team (work)\n";
    let said = format!("Delete? [y/N] Deleting \"(no title)\" (#12). {QUEUED_16}\n");
    assert_eq!(ran.out, format!("{rows}{said}"));
}
