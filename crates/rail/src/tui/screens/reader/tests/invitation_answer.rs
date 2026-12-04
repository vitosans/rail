//! `y` in mail's reader: the invitation it answers is the cursor's message's, else the
//! thread's newest by receive time, never the one with the higher SEQUENCE; and the notices
//! that open nothing (no invitation, a cancelled one, an outdated one, the account's calendar
//! off), checked in that order.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::invitation::{InvitationFacts, InviteMethod};
use rail_core::paths::Paths;
use rail_core::provider::Body;
use rail_core::store::Store;
use rail_core::sync::Batch;

use super::super::fixture;
use super::{BASE_MS, Fixture, STARTS, draw, keymap_from, press, work_status};
use crate::tui::app::Msg;
use crate::tui::data::{FakeCalendar, FakeDaemon};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::MailScreen;
use crate::tui::test_util::{
    invitation_facts, key, mail_ctx_with_calendar, mail_envelope, recording_opener, seed_store,
    settle, work_and_home,
};

/// A minute between the thread's messages.
const APART_MS: i64 = 60_000;
/// The answer box's text columns: 56 wide, less its border.
const BOX_TEXT_COLS: usize = 54;
const NO_INVITATION: &str = "This conversation has no invitation to answer.";
const CANCELLED: &str = "This event was cancelled.";
const OUTDATED: &str = "A newer invitation for this event has arrived; answer that one.";
const CALENDAR_OFF: &str =
    "Calendar off for work: C, then : and choose \"Turn the calendar on for work\".";

/// How work's thread is set up.
struct Thread {
    /// A minute apart, oldest first, each body carrying its invitation if it has one.
    mails: Vec<Option<InvitationFacts>>,
    calendar_on: bool,
    /// `config.toml` text whose `[keys]` go over the default keys.
    config: &'static str,
    /// The receiving server vouched for the organizer's domain, example.com.
    vouched: bool,
    /// Run on the store before the screen starts.
    prepare: fn(&Store),
}

/// Work's thread of `mails`, the organizer vouched for; work's calendar on or off; `config`'s
/// `[keys]` over the default keys. Opened.
async fn thread(
    mails: Vec<Option<InvitationFacts>>,
    calendar_on: bool,
    config: &'static str,
) -> Fixture {
    let setup = Thread {
        mails,
        calendar_on,
        config,
        vouched: true,
        prepare: |_| {},
    };
    open(setup).await
}

/// Work's thread as `setup` has it, opened.
async fn open(setup: Thread) -> Fixture {
    open_with_calendar(setup).await.0
}

/// Work's thread as `setup` has it, opened, with the scripted calendar link mail answers
/// invitations through.
async fn open_with_calendar(setup: Thread) -> (Fixture, Arc<FakeCalendar>) {
    let Thread {
        mails,
        calendar_on,
        config,
        vouched,
        prepare,
    } = setup;
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let store = store_thread(&paths, mails, vouched);
    prepare(&store);
    let fake = Arc::new(FakeDaemon::default());
    *fake.statuses.lock().unwrap() = vec![work_status(calendar_on)];
    let (opener, opened_urls) = recording_opener();
    let calendar = Arc::new(FakeCalendar::default());
    let mut ctx = mail_ctx_with_calendar(&paths, fake.clone(), calendar.clone());
    ctx.opener = opener;
    ctx.keymap = Arc::new(keymap_from(config));
    let mut screen = MailScreen::new(ctx, work_and_home()[..1].to_vec());
    let effects = screen.start();
    settle(&mut screen, effects).await;
    let mut f = Fixture {
        _tmp: tmp,
        paths,
        fake,
        opened: opened_urls,
        screen,
    };
    press(&mut f, KeyCode::Enter).await;
    (f, calendar)
}

/// Work's thread "Meetings" in the store at `paths`: one read message per entry of `mails`,
/// oldest first, `APART_MS` apart, each body carrying its invitation, and the receiving
/// server's vouch for example.com when `vouched`.
fn store_thread(paths: &Paths, mails: Vec<Option<InvitationFacts>>, vouched: bool) -> Store {
    let ids: Vec<String> = (1..=mails.len()).map(|n| format!("m{n}")).collect();
    let envelopes: Vec<_> = (ids.iter().zip(0..))
        .map(|(id, n)| {
            let mut envelope = mail_envelope(id, "t1", BASE_MS + n * APART_MS);
            envelope.subject = "Meetings".into();
            envelope.is_read = true;
            (0, envelope)
        })
        .collect();
    let mut store = seed_store(paths, &[("work", "w@example.com")], &envelopes);
    let bodies = (ids.iter().cloned().zip(mails))
        .map(|(id, invitation)| {
            let body = Body {
                text: format!("Body of {id}"),
                invitation,
                vouched_domains: vouched.then(|| "example.com".into()).into_iter().collect(),
                ..Body::default()
            };
            (id, body)
        })
        .collect();
    let batch = Batch {
        bodies,
        ..Batch::new(1)
    };
    store.apply(&batch, BASE_MS / 1000).unwrap();
    store
}

/// Budget sync (its own UID, SEQUENCE 5), then Offsite (another UID, SEQUENCE 0), then a
/// reply with no invitation.
fn two_meetings() -> Vec<Option<InvitationFacts>> {
    let budget = InvitationFacts {
        sequence: 5,
        ..invitation_facts("Budget sync", STARTS)
    };
    let offsite = InvitationFacts {
        ical_uid: Some("uid-2@example.com".into()),
        ..invitation_facts("Offsite", STARTS)
    };
    vec![Some(budget), Some(offsite), None]
}

/// The reader's cursor on the card of the thread's message `index`, oldest first.
async fn on_message(f: &mut Fixture, index: usize) {
    press(f, KeyCode::Home).await;
    for _ in 0..=index {
        press(f, KeyCode::Char('n')).await;
    }
}

/// The rows inside the answer box drawn over the screen at 90x24, right ends trimmed; none
/// while no box is open.
fn box_rows(f: &Fixture) -> Vec<String> {
    box_rows_at(f, 24)
}

/// The rows inside the answer box drawn over a screen 90 wide and `height` tall, right ends
/// trimmed; none while no box is open.
fn box_rows_at(f: &Fixture, height: u16) -> Vec<String> {
    let screen = draw(f, 90, height);
    let lines: Vec<Vec<char>> = screen.lines().map(|l| l.chars().collect()).collect();
    let corner = lines.iter().enumerate().find_map(|(y, line)| {
        let x = line.iter().position(|&c| c == '┌')?;
        let title: String = line[x..].iter().collect();
        title.starts_with("┌ Answer ").then_some((y, x))
    });
    let Some((top, left)) = corner else {
        return Vec::new();
    };
    let inside = |line: &Vec<char>| -> String {
        let row: String = line.iter().skip(left + 1).take(BOX_TEXT_COLS).collect();
        row.trim_end().to_string()
    };
    (lines[top + 1..].iter())
        .take_while(|line| line.get(left) != Some(&'└'))
        .map(inside)
        .collect()
}

/// The summary the open box answers.
fn boxed_summary(f: &Fixture) -> Option<String> {
    box_rows(f).first().cloned()
}

/// `y`'s notice, after checking that it sent nothing and opened nothing.
fn notice_of_y(f: &mut Fixture) -> String {
    let effects = f.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    assert!(effects.is_empty(), "y sent something");
    assert!(f.screen.open_modal().is_none(), "y opened something");
    f.screen.status_line()
}

#[tokio::test]
async fn y_answers_the_invitation_of_the_message_at_the_cursor() {
    let mut f = thread(two_meetings(), true, "").await;
    for (index, summary) in [(0, "Budget sync"), (1, "Offsite")] {
        on_message(&mut f, index).await;
        press(&mut f, KeyCode::Char('y')).await;
        assert_eq!(
            boxed_summary(&f).as_deref(),
            Some(summary),
            "message {index}"
        );
        press(&mut f, KeyCode::Esc).await;
        assert_eq!(boxed_summary(&f), None, "Esc closes the box");
    }
}

#[tokio::test]
async fn off_an_invitation_y_answers_the_newest_by_receive_time_not_the_higher_sequence() {
    let mut f = thread(two_meetings(), true, "").await;
    on_message(&mut f, 2).await;
    press(&mut f, KeyCode::Char('y')).await;
    assert_eq!(boxed_summary(&f).as_deref(), Some("Offsite"));
}

#[tokio::test]
async fn a_thread_without_an_invitation_says_so() {
    let mut f = fixture(false).await;
    press(&mut f, KeyCode::Enter).await;
    let line = notice_of_y(&mut f);
    assert!(line.starts_with(NO_INVITATION), "{line}");
}

#[tokio::test]
async fn a_cancelled_invitation_says_so_before_the_calendar_being_off() {
    let cancel = InvitationFacts {
        method: InviteMethod::Cancel,
        ..invitation_facts("Budget sync", STARTS)
    };
    let mut f = thread(vec![Some(cancel)], false, "").await;
    let line = notice_of_y(&mut f);
    assert!(line.starts_with(CANCELLED), "{line}");
}

#[tokio::test]
async fn a_cancellation_a_newer_one_replaced_says_cancelled_not_outdated() {
    let cancel = InvitationFacts {
        method: InviteMethod::Cancel,
        outdated: true,
        ..invitation_facts("Budget sync", STARTS)
    };
    let mut f = thread(vec![Some(cancel)], true, "").await;
    let line = notice_of_y(&mut f);
    assert!(line.starts_with(CANCELLED), "{line}");
}

#[tokio::test]
async fn an_outdated_invitation_points_to_the_newer_one_before_the_calendar_being_off() {
    let outdated = InvitationFacts {
        outdated: true,
        ..invitation_facts("Budget sync", STARTS)
    };
    let mut f = thread(vec![Some(outdated)], false, "").await;
    let line = notice_of_y(&mut f);
    assert!(line.starts_with(OUTDATED), "{line}");
}

#[tokio::test]
async fn with_the_accounts_calendar_off_y_says_how_to_turn_it_on() {
    let request = invitation_facts("Budget sync", STARTS);
    let mut f = thread(vec![Some(request)], false, "").await;
    let line = notice_of_y(&mut f);
    assert!(line.starts_with(CALENDAR_OFF), "{line}");
}

#[tokio::test]
async fn the_calendar_off_notice_names_the_palette_key_in_force() {
    let request = invitation_facts("Budget sync", STARTS);
    let config = "[keys]\n\"global.palette\" = \"f2\"\n";
    let mut f = thread(vec![Some(request)], false, config).await;
    let line = notice_of_y(&mut f);
    // Keys are written as the help shows them.
    let expected = "Calendar off for work: C, then F2 and choose";
    assert!(line.starts_with(expected), "{line}");
}

/// The notice is drawn whole in the status bar of a 90-column terminal.
#[tokio::test]
async fn the_calendar_off_notice_fits_the_status_bar_at_90_columns() {
    let request = invitation_facts("Budget sync", STARTS);
    let mut f = thread(vec![Some(request)], false, "").await;
    press(&mut f, KeyCode::Char('y')).await;
    let screen = draw(&f, 90, 24);
    let bar = screen.lines().last().unwrap_or_default();
    assert!(bar.contains(CALENDAR_OFF), "{screen}");
}

#[path = "invitation_box.rs"]
mod boxes;

#[path = "invitation_send.rs"]
mod send;

#[path = "invitation_reread.rs"]
mod reread;

/// On the last line, in a message without an invitation, `y` answers the thread's newest one.
#[tokio::test]
async fn at_the_end_of_a_message_without_one_y_answers_the_newest_invitation() {
    let mut f = thread(two_meetings(), true, "").await;
    press(&mut f, KeyCode::End).await;
    press(&mut f, KeyCode::Char('y')).await;
    assert_eq!(boxed_summary(&f).as_deref(), Some("Offsite"));
}
