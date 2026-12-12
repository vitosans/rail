//! Failed changes `:errors` lists by what the daemon can open again: a change it opens offers
//! `e`, a new event Rail could not confirm is checked before it is sent again and says what
//! Rail could not tell, in its provider's name, one deleted or moved since keeps its own line,
//! and `Enter` on each says what it does.

use crossterm::event::KeyCode;
use rail_core::calendar::change::CREATE_GONE;
use rail_core::config::AccountKind;
use rail_core::ops::{CalendarRetryResponse, QueuedWrite, RowToken, Untrusted, WriteKind};

use super::CalendarScreen;
use super::writes_tests::{
    BUDGET, RETRO, SENDING_AGAIN, bare, budget, connected_with, daemon, notice, open_errors, retro,
};
use crate::tui::app::Msg;
use crate::tui::data::FakeCalendarCall;
use crate::tui::modals::Check;
use crate::tui::screen::Screen;
use crate::tui::test_util::{key, settle, snapshot};
use crate::tui::theme::Theme;

/// The start of each entry for the new event "Standup".
const STANDUP: &str = "Not sent: the new event \"Standup\".";
const NOT_WAITING: &str = "That change is no longer waiting for a retry.";
/// The full-screen pair every calendar snapshot is taken at.
const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];

type Entry = (String, Option<i64>, Option<i64>, Option<Check>);

/// Work's new event "Standup" as row `row`, failed with `error`, `editable` as the daemon says.
fn created(row: i64, error: &str, editable: bool) -> QueuedWrite {
    QueuedWrite {
        kind: WriteKind::Create,
        label: Untrusted::new("Standup".into()),
        last_error: Some(Untrusted::new(error.into())),
        editable,
        ..retro(row)
    }
}

/// `:errors`, oldest first: each entry's text, the rows its retry and its edit name, and its
/// check.
fn listed(screen: &CalendarScreen) -> Vec<Entry> {
    let id = |token: &Option<RowToken>| token.as_ref().map(|t| t.row);
    let entries = screen.status.errors();
    let entries = entries.map(|e| (e.text.clone(), id(&e.retry), id(&e.edit), e.checks));
    entries.collect()
}

#[tokio::test]
async fn a_change_the_daemon_opens_again_offers_e_and_a_new_event_in_doubt_checks_first() {
    let (mut screen, fake) = bare();
    let opened = QueuedWrite {
        editable: true,
        ..retro(1)
    };
    let refused = created(2, "Google Calendar refused the request", true);
    let doubt = created(3, "Google Calendar did not answer", false);
    let deleted = QueuedWrite {
        kind: WriteKind::Delete,
        ..retro(6)
    };
    let writes = vec![opened, refused, doubt, created(4, CREATE_GONE, false)];
    fake.set_writes([writes, vec![budget(5), deleted, retro(7)]].concat(), false);

    daemon(&mut screen, connected_with(7)).await;

    let doubt = "Google Calendar did not answer. Rail could not tell whether Google Calendar \
        added it.";
    let deletion = "Not sent: the deletion of \"Retro\". Microsoft 365 no longer has this event";
    let expected: Vec<Entry> = vec![
        (RETRO.into(), Some(1), Some(1), None),
        (
            format!("{STANDUP} Google Calendar refused the request"),
            Some(2),
            Some(2),
            None,
        ),
        (
            format!("{STANDUP} {doubt}"),
            Some(3),
            None,
            Some(Check::SendsAgain),
        ),
        (
            format!("{STANDUP} {CREATE_GONE}"),
            Some(4),
            None,
            Some(Check::Again),
        ),
        (BUDGET.into(), Some(5), None, None),
        (deletion.into(), Some(6), None, None),
        (RETRO.into(), Some(7), None, None),
    ];
    assert_eq!(listed(&screen), expected);
}

#[tokio::test]
async fn a_new_event_in_doubt_on_microsoft_365_names_microsoft_365() {
    let (mut screen, fake) = bare();
    screen.accounts[0].kind = AccountKind::M365;
    let doubt = created(3, "Microsoft 365 did not answer", false);
    fake.set_writes(vec![doubt], false);

    daemon(&mut screen, connected_with(1)).await;

    let text = format!(
        "{STANDUP} Microsoft 365 did not answer. Rail could not tell whether Microsoft 365 \
         added it."
    );
    let expected: Vec<Entry> = vec![(text, Some(3), None, Some(Check::SendsAgain))];
    assert_eq!(listed(&screen), expected);
}

/// `:errors` open over `writes` as work's failed changes, work on `kind`.
async fn errors_over(writes: Vec<QueuedWrite>, kind: AccountKind) -> CalendarScreen {
    let (mut screen, fake) = bare();
    screen.accounts[0].kind = kind;
    let failed = u64::try_from(writes.len()).expect("a handful of rows");
    fake.set_writes(writes, false);
    daemon(&mut screen, connected_with(failed)).await;
    open_errors(&mut screen).await;
    screen
}

#[tokio::test]
async fn calendar_errors_edit_and_doubt_snapshots() {
    let updated = QueuedWrite {
        editable: true,
        last_error: Some(Untrusted::new("Google Calendar refused the request".into())),
        ..retro(2)
    };
    let writes = vec![
        created(1, "Google Calendar refused the request", true),
        updated,
        created(3, "Google Calendar did not answer", false),
        created(4, CREATE_GONE, false),
    ];
    let edit = errors_over(writes, AccountKind::Gmail).await;
    let doubt = created(3, "Microsoft 365 did not answer", false);
    let m365 = errors_over(vec![doubt], AccountKind::M365).await;
    for (width, height) in SIZES {
        for (name, screen) in [
            ("calendar_errors_edit", &edit),
            ("calendar_errors_doubt_m365", &m365),
        ] {
            let shown = snapshot(width, height, |frame| screen.view(frame, &Theme::default()));
            insta::assert_snapshot!(format!("{name}_{width}x{height}"), shown);
        }
    }
}

/// `write` listed, then `Enter` on its entry: the notice, and the rows `calendar.retry` named.
async fn enter_on(write: QueuedWrite) -> (Option<String>, Vec<i64>) {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![write], false);
    daemon(&mut screen, connected_with(1)).await;
    open_errors(&mut screen).await;
    let effects = screen.update(Msg::Key(key(KeyCode::Enter)));
    settle(&mut screen, effects).await;
    let calls = fake.calls.lock().unwrap().clone();
    let retried = calls.into_iter().filter_map(|call| match call {
        FakeCalendarCall::Retry { row } => Some(row.row),
        _ => None,
    });
    (notice(&screen), retried.collect())
}

#[tokio::test]
async fn enter_on_a_gone_row_says_checking_again() {
    let said = enter_on(created(4, CREATE_GONE, false)).await;
    assert_eq!(said, (Some("checking again".into()), vec![4]));
}

#[tokio::test]
async fn enter_on_a_row_in_doubt_says_looking_for_it_then_sending_again() {
    let doubt = created(3, "Google Calendar did not answer", false);
    let said = enter_on(doubt).await;
    let words = "looking for it, then sending again";
    assert_eq!(said, (Some(words.into()), vec![3]));
}

#[tokio::test]
async fn enter_on_a_row_without_a_check_still_says_sending_again() {
    let opened = QueuedWrite {
        editable: true,
        ..retro(1)
    };
    for write in [budget(1), opened] {
        let said = enter_on(write).await;
        assert_eq!(said, (Some(SENDING_AGAIN.into()), vec![1]));
    }
}

#[tokio::test]
async fn a_checked_retry_no_longer_waiting_says_so_as_any_retry_does() {
    let (mut screen, fake) = bare();
    fake.set_writes(vec![created(4, CREATE_GONE, false)], false);
    daemon(&mut screen, connected_with(1)).await;
    let answer = CalendarRetryResponse { retried: false };
    *fake.retry.lock().unwrap() = Some(Ok(answer));
    open_errors(&mut screen).await;

    let effects = screen.update(Msg::Key(key(KeyCode::Enter)));
    settle(&mut screen, effects).await;

    assert_eq!(notice(&screen).as_deref(), Some(NOT_WAITING));
}
