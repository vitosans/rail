//! An invitation mail through the mail screen over a real store: its rows above the body, the
//! hint the screen builds (the key in force, or the account's calendar off), status pushes
//! bringing the answer and the hint up to date, rich mode with its folds, snapshots and the
//! smallest sizes.

use std::path::Path;
use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::ops::{AccountSyncStatus, CalendarSyncStatus, SyncPhase};
use rail_core::paths::Paths;
use rail_core::provider::html::html_styled;
use rail_core::provider::{Body, Mailbox};
use rail_core::store::Store;
use rail_core::sync::Batch;
use ratatui::layout::Rect;

use super::rich::{LINK, tone_of};
use super::{BASE_MS, Fixture, cursor_to, draw, press};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::data::{DaemonEvent, FakeDaemon, MailEvent};
use crate::tui::keys::Keymap;
use crate::tui::screen::Screen;
use crate::tui::screens::mail::MailScreen;
use crate::tui::screens::reader::LineKind;
use crate::tui::screens::reader::invitation::UNVERIFIED;
use crate::tui::test_util::{
    NOW, invitation_facts, mail_ctx, mail_envelope, recording_opener, render_lines, seed_store,
    settle, status, work_and_home,
};
use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

const HOUR_SECS: i64 = 3_600;
const MEETING_SECS: i64 = 1_800;
/// An hour after the fixed clock's now: Fri 10 Oct 2025 13:40 UTC.
const STARTS: i64 = NOW + HOUR_SECS;
const AGENDA_TEXT: &str = "Hi all,\n\nThe agenda is in the doc.\n\nSee you there,\nSam";
const AGENDA_HTML: &str = "<p>Hi all,</p><p>The agenda is in the \
                           <a href=\"https://docs.example/agenda\">doc</a>.</p>\
                           <p>&gt; On Tue, Sam wrote:<br>&gt; one<br>&gt; two<br>&gt; three<br>\
                           &gt; four</p><p>Sam</p>";
const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];
/// The invitation's rows, the blank one before the body last.
const ROWS: [&str; 5] = [
    "Invitation: Budget sync",
    "When: Fri 10 Oct 2025, 13:40 to 14:10",
    "Organizer: sam@example.com",
    "Your answer: none in Rail yet (y answers)",
    "",
];

/// How the invitation thread is set up.
struct Setup {
    calendar_on: bool,
    /// `config.toml` text whose `[keys]` go over the default keys.
    config: &'static str,
    /// The body has an HTML part with a quote run that folds.
    html: bool,
    /// The domain the receiving server vouched for, if any.
    vouched: Option<&'static str>,
    /// Work's calendar holds the meeting as Q3 budget review, an hour later (`store_event`).
    hit: bool,
}

impl Setup {
    /// Work's calendar on, the default keys, a plain-text body, the organizer's domain vouched
    /// for, no stored event.
    fn plain() -> Self {
        Self {
            calendar_on: true,
            config: "",
            html: false,
            vouched: Some("example.com"),
            hit: false,
        }
    }

    /// No domain vouched for, with the stored event or without.
    fn unverified(hit: bool) -> Self {
        Self {
            vouched: None,
            hit,
            ..Self::plain()
        }
    }
}

/// Work's status, idle, with its calendar on or off.
fn work_status(calendar_on: bool) -> AccountSyncStatus {
    AccountSyncStatus {
        calendar: calendar_on.then(CalendarSyncStatus::default),
        ..status("work", "w@example.com", SyncPhase::Idle)
    }
}

/// The default keys with `text`'s `[keys]` over them.
fn keymap_from(text: &str) -> Keymap {
    let path = Path::new("/home/me/.config/rail/config.toml");
    let config = rail_core::config::parse(text, path).unwrap();
    Keymap::from_config(&config.keys, config.general.keymap, text, path).unwrap()
}

/// Budget sync's body: the agenda as text, or as HTML read as Rail's scanner reads it; the
/// domain the setup names vouched for by the receiving server.
fn body(setup: &Setup) -> Body {
    let (text, html, links) = if setup.html {
        let styled = html_styled(AGENDA_HTML);
        let text = styled.runs.into_iter().map(|run| run.text).collect();
        (text, Some(AGENDA_HTML.to_string()), styled.links)
    } else {
        (AGENDA_TEXT.to_string(), None, Vec::new())
    };
    Body {
        text,
        html,
        links,
        invitation: Some(invitation_facts("Budget sync", STARTS)),
        vouched_domains: setup.vouched.map(String::from).into_iter().collect(),
        ..Body::default()
    }
}

/// Work's primary calendar holds the invitation's event (its UID and organizer) as Q3 budget
/// review, an hour after the email's time, waiting for an answer.
fn store_event(store: &Store) {
    let calendar = "INSERT INTO calendars (account_id, remote_id, name, is_primary)
                    VALUES (1, 'w@example.com', 'w@example.com', 1)";
    store.conn().execute(calendar, []).unwrap();
    let event = "INSERT INTO events (calendar_id, remote_id, ical_uid, summary, all_day,
                   starts_at, ends_at, status, my_response, organizer_address)
                 VALUES (last_insert_rowid(), 'e1', 'uid-1@example.com', 'Q3 budget review', 0,
                   ?1, ?2, 'confirmed', 'needs_action', 'sam@example.com')";
    let starts = STARTS + HOUR_SECS;
    store
        .conn()
        .execute(event, [starts, starts + MEETING_SECS])
        .unwrap();
}

/// Work's one thread, sam@example.com's invitation to Budget sync, opened.
async fn opened(setup: Setup) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(tmp.path());
    let mut m1 = mail_envelope("m1", "t1", BASE_MS);
    m1.from = vec![Mailbox {
        name: Some("Sam Lee".into()),
        address: "sam@example.com".into(),
    }];
    m1.subject = "Invitation: Budget sync".into();
    m1.is_read = true;
    let mut store = seed_store(&paths, &[("work", "w@example.com")], &[(0, m1)]);
    let bodies = vec![("m1".to_string(), body(&setup))];
    let batch = Batch {
        bodies,
        ..Batch::new(1)
    };
    store.apply(&batch, BASE_MS / 1000).unwrap();
    if setup.hit {
        store_event(&store);
    }
    let fake = Arc::new(FakeDaemon::default());
    *fake.statuses.lock().unwrap() = vec![work_status(setup.calendar_on)];
    let (opener, browser_calls) = recording_opener();
    let mut ctx = mail_ctx(&paths, fake.clone());
    ctx.opener = opener;
    ctx.keymap = Arc::new(keymap_from(setup.config));
    let mut screen = MailScreen::new(ctx, work_and_home()[..1].to_vec());
    let effects = screen.start();
    settle(&mut screen, effects).await;
    let mut f = Fixture {
        _tmp: tmp,
        paths,
        fake,
        opened: browser_calls,
        screen,
    };
    press(&mut f, KeyCode::Enter).await;
    f
}

/// The open reader's invitation rows, at a width where nothing is cut.
fn rows(f: &Fixture) -> Vec<String> {
    let lines = f.screen.reader().expect("the reader is open").lines(400);
    let invitation = lines
        .iter()
        .filter(|l| matches!(l.kind, LineKind::Invitation { .. }));
    invitation.map(|l| l.text().to_string()).collect()
}

/// Work's status pushed as a sync would, with its calendar on or off; the screen re-reads.
async fn push_status(f: &mut Fixture, calendar_on: bool) {
    let progress = Box::new(work_status(calendar_on));
    let event = MailEvent::Daemon(DaemonEvent::Progress(progress));
    let effects = f.screen.update(Msg::Task(TaskResult::Mail(event)));
    settle(&mut f.screen, effects).await;
}

/// The answer the user gave by mail, as Rail records it once the reply is sent.
fn record_emailed_answer(f: &Fixture) {
    let store = Store::open(&f.paths.db_file()).unwrap();
    let sql = "UPDATE invitations SET answer = 'accepted', answered_at = 5, answered_by = 'mail'";
    store.conn().execute(sql, []).unwrap();
}

#[tokio::test]
async fn an_invitation_mail_opens_with_its_rows_above_the_body() {
    let f = opened(Setup::plain()).await;
    assert_eq!(rows(&f), ROWS);
    let text = draw(&f, 90, 24);
    let organizer = text.find("Organizer: sam@example.com").expect("drawn");
    let body = text.find("Hi all,").expect("the body is drawn");
    assert!(organizer < body, "{text}");
}

#[tokio::test]
async fn with_the_accounts_calendar_off_the_answer_says_so() {
    let setup = Setup {
        calendar_on: false,
        ..Setup::plain()
    };
    let f = opened(setup).await;
    let answer = "Your answer: none in Rail yet (calendar off for work)";
    assert_eq!(rows(&f)[3], answer);
}

#[tokio::test]
async fn the_answer_names_the_key_in_force() {
    let setup = Setup {
        config: "[keys]\n\"calendar.answer\" = \"Y\"\n",
        ..Setup::plain()
    };
    let f = opened(setup).await;
    assert_eq!(rows(&f)[3], "Your answer: none in Rail yet (Y answers)");
}

#[tokio::test]
async fn a_status_push_turning_the_calendar_on_brings_the_key() {
    let setup = Setup {
        calendar_on: false,
        ..Setup::plain()
    };
    let mut f = opened(setup).await;
    push_status(&mut f, true).await;
    assert_eq!(rows(&f)[3], ROWS[3]);
}

#[tokio::test]
async fn an_answer_recorded_after_opening_shows_after_the_next_status_push() {
    let mut f = opened(Setup::plain()).await;
    record_emailed_answer(&f);
    push_status(&mut f, true).await;
    assert_eq!(rows(&f)[3], "Your answer: accepted (emailed)");
}

#[tokio::test]
async fn in_rich_mode_the_rows_head_the_body_and_folds_and_the_cursor_still_land() {
    let setup = Setup {
        html: true,
        ..Setup::plain()
    };
    let mut f = opened(setup).await;
    assert_eq!(rows(&f), ROWS);
    assert_eq!(tone_of(&f, "doc[1]"), LINK, "the body is drawn rich");
    cursor_to(&mut f, "quoted lines").await;
    press(&mut f, KeyCode::Enter).await;
    let opened = f.screen.reader_cursor_text().unwrap_or_default();
    assert_eq!(
        opened, "> On Tue, Sam wrote:",
        "the cursor lands on the run"
    );
    press(&mut f, KeyCode::Char('j')).await;
    assert_eq!(f.screen.reader_cursor_text().as_deref(), Some("> one"));
    // A re-read that changes the thread puts the cursor back by its place in the message.
    record_emailed_answer(&f);
    push_status(&mut f, true).await;
    assert_eq!(rows(&f)[3], "Your answer: accepted (emailed)");
    assert_eq!(f.screen.reader_cursor_text().as_deref(), Some("> one"));
}

#[tokio::test]
async fn reader_invitation_snapshots() {
    for (width, height) in SIZES {
        let plain = opened(Setup::plain()).await;
        let name = format!("reader_invitation_{width}x{height}");
        insta::assert_snapshot!(name, draw(&plain, width, height));
        let html = Setup {
            html: true,
            ..Setup::plain()
        };
        let rich = opened(html).await;
        let name = format!("reader_invitation_rich_{width}x{height}");
        insta::assert_snapshot!(name, draw(&rich, width, height));
        let mut answered = opened(Setup::plain()).await;
        record_emailed_answer(&answered);
        push_status(&mut answered, true).await;
        let name = format!("reader_invitation_answered_{width}x{height}");
        insta::assert_snapshot!(name, draw(&answered, width, height));
    }
}

#[tokio::test]
async fn an_unverified_organizer_and_a_stored_event_that_reads_otherwise_show_from_the_store() {
    let f = opened(Setup::unverified(true)).await;
    let expected = [
        "Invitation: Budget sync",
        "When: Fri 10 Oct 2025, 13:40 to 14:10",
        "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10  Q3 budget review",
        "Organizer: sam@example.com",
        UNVERIFIED,
        "Your answer: needs reply (y answers)",
        "",
    ];
    assert_eq!(rows(&f), expected);
    let unverified = opened(Setup::unverified(false)).await;
    assert_eq!(
        rows(&unverified)[3],
        UNVERIFIED,
        "without a stored event too"
    );
}

/// The 90x24 ones keep the answer row on screen under the two warning rows.
#[tokio::test]
async fn reader_invitation_unverified_snapshots() {
    for (width, height) in SIZES {
        for (hit, kind) in [(false, "unverified"), (true, "unverified_hit")] {
            let f = opened(Setup::unverified(hit)).await;
            let text = draw(&f, width, height);
            assert!(text.contains("Your answer: "), "{text}");
            insta::assert_snapshot!(format!("reader_invitation_{kind}_{width}x{height}"), text);
        }
    }
}

#[tokio::test]
async fn the_rows_draw_in_the_smallest_areas() {
    let f = opened(Setup::plain()).await;
    let reader = f.screen.reader().expect("the reader is open");
    for (width, height) in [(0, 24), (1, 24), (90, 3), (1, 1), (2, 2)] {
        let rows = render_lines(90, 24, |frame| {
            let area = Rect::new(0, 0, width, height);
            let theme = Theme::default();
            reader.render(frame, area, &theme, false, true, ColorDepth::TrueColor);
        });
        let inside = |row: &String| row.chars().skip(usize::from(width)).all(|c| c == ' ');
        assert!(rows.iter().all(inside), "{width}x{height}: {rows:#?}");
    }
    let three = render_lines(90, 3, |frame| {
        let area = Rect::new(0, 0, 90, 3);
        reader.render(
            frame,
            area,
            &Theme::default(),
            false,
            true,
            ColorDepth::TrueColor,
        );
    });
    assert!(
        three.iter().all(|row| !row.contains("Organizer")),
        "{three:#?}"
    );
    for (width, height) in [(1, 1), (2, 2), (5, 3), (40, 3)] {
        let _ = draw(&f, width, height);
    }
}

#[path = "invitation_refused.rs"]
mod refused;

#[path = "invitation_off.rs"]
mod off;

#[path = "invitation_cursor.rs"]
mod cursor;

#[path = "invitation_answer.rs"]
mod answer;
