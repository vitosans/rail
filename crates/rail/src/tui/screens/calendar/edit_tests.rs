//! `e` on the chosen event: each check's words with nothing sent, the fresh read, the scope
//! box, the file `render` writes, the review of the changes, and `calendar.update` with grace
//! and its notice. The file is deleted at every end. What drops the read's answer is in
//! `reopen_tests`, and the screen dropped at the other stages in `edit_ends_tests`.

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::model::{Response, Role};
use rail_core::config::AccountKind;
use rail_core::ops::{
    CalendarInfo, CalendarUpdateRequest, EventChanges, EventDetail, EventSummary, OpError,
    RowToken, TextChange, WriteKind, WriteMark, WriteScope, WriteState,
};
use tokio::sync::mpsc;

use super::fixtures::{BLUE, Setup, WIDE, attendee, calendar, detail, organized, timed};
use super::new_event_ends_tests::left_after_dropping;
use super::new_event_tests::{Flow, Seen, flow_with};
use crate::tui::app::{Effect, Msg, TaskResult, TaskSink};
use crate::tui::data::FakeEventWrite;
use crate::tui::event_file::{FileContext, FileMode, render};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::{key, settle_capturing};

/// The event the tests edit: today's only event, which `J` chooses.
pub(super) const BUDGET: i64 = 30;
pub(super) const READING: &str = "Reading the event…";
const UNCHANGED: &str = "No changes, so nothing was saved.";
pub(super) const ETAG: &str = "\"e1\"";
const SAVE_HINT: &str = "y save   e edit   Esc discard";
/// What `client_token` makes.
const TOKEN_CHARS: usize = 24;
type Updates = Vec<CalendarUpdateRequest>;

/// Budget sync, today 15:30 to 16:00 UTC, in Room 4, which the account organizes.
pub(super) fn budget() -> EventSummary {
    let at = timed(BUDGET, "UTC", "2025-10-10T15:30", "2025-10-10T16:00", "");
    EventSummary {
        when: at.when,
        location: Some("Room 4".to_string().into()),
        ..organized(BUDGET, "Budget sync")
    }
}

/// `calendar.event`'s answer for `event`: two guests, a room, a description and an etag.
pub(super) fn budget_detail(event: EventSummary) -> EventDetail {
    let guests = vec![
        attendee("sam@example.com", None, Response::Accepted, Role::Required),
        attendee(
            "kim@example.com",
            Some("Kim"),
            Response::NeedsAction,
            Role::Optional,
        ),
        attendee(
            "room4@example.com",
            None,
            Response::Accepted,
            Role::Resource,
        ),
    ];
    EventDetail {
        etag: Some(ETAG.into()),
        ..detail(event, Some("Agenda to follow."), guests)
    }
}

/// Work's calendar, which makes meetings as `can_meet` says.
pub(super) fn work_calendar(can_meet: Option<bool>) -> CalendarInfo {
    CalendarInfo {
        can_meet,
        ..calendar(1, "work", Some(BLUE), WIDE)
    }
}

/// The screen over today with `event` drawn and `fresh` as `calendar.event` answers it, and
/// the event chosen.
pub(super) async fn chosen(
    event: EventSummary,
    fresh: EventDetail,
    can_meet: Option<bool>,
) -> Flow {
    let setup = Setup {
        events: vec![event],
        calendars: vec![work_calendar(can_meet)],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.fake.set_event(fresh);
    flow.press(KeyCode::Char('J')).await;
    flow
}

/// Budget sync chosen, `calendar.event` answering it as drawn.
pub(super) async fn budget_chosen() -> Flow {
    chosen(budget(), budget_detail(budget()), None).await
}

/// The file context the screen writes Budget sync's file with.
pub(super) fn context(mode: FileMode, offer_meeting: bool) -> FileContext {
    FileContext {
        mode,
        zone: "UTC".into(),
        own_address: "w@example.com".into(),
        offer_meeting,
        provider: AccountKind::Gmail,
    }
}

/// Every job `effects` start, run, and what each reports, kept from the screen.
pub(super) async fn answers(effects: Vec<Effect>) -> Vec<TaskResult> {
    let mut results = Vec::new();
    for effect in effects {
        let Effect::Spawn(job) = effect else {
            continue;
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        job(TaskSink::new(tx, 0)).await;
        while let Ok((_, result)) = rx.try_recv() {
            results.push(result);
        }
    }
    results
}

/// From now on the editor notes the file and its text, writes `edit` of the text over it and
/// exits with 0.
pub(super) fn editor_edits(flow: &Flow, edit: impl Fn(&str) -> String + Send + 'static) -> Seen {
    let seen = Seen::default();
    let log = seen.clone();
    flow.editor.set(move |path| {
        let before = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        log.lock()
            .unwrap()
            .push((path.to_path_buf(), before.clone()));
        std::fs::write(path, edit(&before)).map_err(|e| e.to_string())?;
        Ok(0)
    });
    seen
}

/// `text` with its `Where:` line moved to Room 5.
pub(super) fn to_room_5(text: &str) -> String {
    text.replace("Where: Room 4", "Where: Room 5")
}

/// The change `to_room_5` makes.
pub(super) fn room_5() -> EventChanges {
    EventChanges {
        place: Some(TextChange {
            before: "Room 4".to_string().into(),
            after: "Room 5".into(),
        }),
        ..EventChanges::default()
    }
}

/// Budget sync's file for one occurrence.
fn one_file() -> PathBuf {
    PathBuf::from(format!("event-{BUDGET}-{}.txt", std::process::id()))
}

impl Flow {
    pub(super) fn sent_nothing(&self) -> bool {
        self.fake.event_writes().is_empty()
    }

    pub(super) fn stage(&self) -> String {
        format!("{:?}", self.screen.editing)
    }
}

/// `e` with `event` drawn and read: the notice `words`, and nothing read, sent or written.
async fn refused(event: EventSummary, calendar_can_write: bool, words: &str) {
    let setup = Setup {
        events: vec![event.clone()],
        calendars: vec![CalendarInfo {
            can_write: calendar_can_write,
            ..work_calendar(None)
        }],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;
    flow.fake.set_event(budget_detail(event));
    flow.press(KeyCode::Char('J')).await;

    flow.press(KeyCode::Char('e')).await;

    assert_eq!(flow.notice(), Some(words));
    assert!(flow.sent_nothing(), "{:?}", flow.fake.event_writes());
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn e_with_nothing_chosen_says_how_to_choose_and_reads_nothing() {
    let setup = Setup {
        events: vec![budget()],
        ..Setup::october()
    };
    let mut flow = flow_with(setup).await;

    flow.press(KeyCode::Char('e')).await;

    assert_eq!(flow.notice(), Some("Choose an event first: J or K"));
    assert!(flow.sent_nothing());
}

#[tokio::test]
async fn e_on_a_read_only_calendar_says_so_and_reads_nothing() {
    let words = "work calendar (work) is read-only, so Rail cannot add or change its events.";
    refused(budget(), false, words).await;
}

#[tokio::test]
async fn e_on_an_event_the_account_is_a_guest_of_says_to_answer_it() {
    let words = "You did not organize this event, so Rail cannot change or delete it; answer it \
        instead.";
    for response in [
        Response::Accepted,
        Response::NeedsAction,
        Response::Declined,
    ] {
        let guest = EventSummary {
            my_response: response,
            ..budget()
        };
        refused(guest, true, words).await;
    }
}

#[tokio::test]
async fn e_on_an_event_the_account_is_not_invited_to_says_so_without_answering() {
    let words = "You did not organize this event, so Rail cannot change or delete it.";
    let stranger = EventSummary {
        my_response: Response::None,
        ..budget()
    };
    refused(stranger, true, words).await;
}

#[tokio::test]
async fn e_on_an_event_whose_deletion_waits_or_is_sending_says_undo_it_first() {
    let words = "This event is waiting to be deleted; undo the delete first.";
    for state in [WriteState::Queued, WriteState::Sending] {
        let doomed = EventSummary {
            write: Some(WriteMark {
                row: RowToken {
                    row: 4,
                    client_token: "t".into(),
                },
                kind: WriteKind::Delete,
                state,
            }),
            ..budget()
        };
        refused(doomed, true, words).await;
    }
}

#[tokio::test]
async fn e_reads_the_event_afresh_and_says_so_while_the_read_is_out() {
    let mut flow = budget_chosen().await;
    let seen = editor_edits(&flow, str::to_string);

    let effects = flow.screen.update(Msg::Key(key(KeyCode::Char('e'))));

    assert_eq!(flow.notice(), Some(READING));
    assert!(
        matches!(effects.as_slice(), [Effect::Spawn(_)]),
        "{effects:?}"
    );
    settle_capturing(&mut flow.screen, effects, &Arc::default(), &flow.editor).await;
    let reads = flow.fake.event_writes();
    assert_eq!(reads, [FakeEventWrite::ReadForWrite { event: BUDGET }]);
    let opened = seen.lock().unwrap().clone();
    let expected = render(&budget_detail(budget()), &context(FileMode::EditOne, false));
    assert_eq!(opened, [(flow.dir.join(one_file()), expected.clone())]);
    assert!(expected.contains("Where: Room 4"), "{expected}");
    assert!(expected.contains("Start: 2025-10-10 15:30"), "{expected}");
}

#[tokio::test]
async fn a_failed_read_says_why_and_opens_nothing() {
    let mut flow = budget_chosen().await;
    let seen = editor_edits(&flow, str::to_string);
    flow.fake.fail_event("the store is busy");

    flow.press(KeyCode::Char('e')).await;

    let why = error_line(&OpError::internal("the store is busy"));
    let words = format!("Could not read the event: {why}");
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
}

#[tokio::test]
async fn a_repeating_event_opens_the_scope_box_and_the_series_file_has_no_times() {
    let repeating = EventSummary {
        recurring: true,
        ..budget()
    };
    let mut flow = chosen(repeating.clone(), budget_detail(repeating.clone()), None).await;
    let seen = editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;
    let shown = flow.shown();
    assert!(shown.contains("Edit a repeating event"), "{shown}");
    assert!(shown.contains("s edit: this occurrence"), "{shown}");
    assert!(
        shown.contains("Fri 10 Oct 2025, 15:30 to 16:00, repeats"),
        "{shown}"
    );
    assert!(seen.lock().unwrap().is_empty(), "the box comes first");
    flow.press(KeyCode::Char('s')).await;
    flow.press(KeyCode::Enter).await;

    let opened = seen.lock().unwrap().clone();
    let series = render(
        &budget_detail(repeating),
        &context(FileMode::EditSeries, false),
    );
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].1, series);
    assert!(
        !series.contains("Start:") && !series.contains("End:"),
        "{series}"
    );
    assert!(flow.shown().contains("For: the whole series"));
    flow.press(KeyCode::Char('y')).await;
    let [request] = flow.fake.update_requests().try_into().unwrap();
    assert_eq!(
        (request.scope, request.base_etag),
        (WriteScope::Series, None)
    );
    let words = "saved your changes to \"Budget sync\" for the series · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn esc_in_the_scope_box_sends_and_writes_nothing() {
    let repeating = EventSummary {
        recurring: true,
        ..budget()
    };
    let mut flow = chosen(repeating.clone(), budget_detail(repeating), None).await;
    let seen = editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;
    assert!(flow.shown().contains("Edit a repeating event"));
    flow.press(KeyCode::Esc).await;

    assert!(flow.screen.modal.is_none());
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
}

#[tokio::test]
async fn the_file_offers_a_meeting_only_where_one_can_be_made_and_none_is_there() {
    let linked = EventSummary {
        join_url: Some("https://meet.google.com/abc-defg-hij".to_string().into()),
        ..budget()
    };
    let cases = [
        (budget(), Some(true), true),
        (budget(), Some(false), false),
        (budget(), None, false),
        (linked, Some(true), false),
    ];
    for (event, can_meet, offered) in cases {
        let mut flow = chosen(event.clone(), budget_detail(event), can_meet).await;
        let seen = editor_edits(&flow, str::to_string);
        flow.press(KeyCode::Char('e')).await;
        let files = seen.lock().unwrap().clone();
        assert_eq!(files.len(), 1, "{can_meet:?}");
        let opened = &files[0].1;
        assert_eq!(
            opened.contains("Meeting: no"),
            offered,
            "{can_meet:?}: {opened}"
        );
    }
}

#[tokio::test]
async fn a_file_saved_unchanged_says_so_and_is_deleted() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, |text| format!("{text}\n\n"));

    flow.press(KeyCode::Char('e')).await;

    assert_eq!(flow.notice(), Some(UNCHANGED));
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.update_requests(), Updates::new());
    assert!(!flow.shown().contains("Save changes"));
    assert!(flow.stage().contains("Idle"), "{}", flow.stage());
}

#[tokio::test]
async fn y_in_save_changes_sends_the_update_with_grace_and_says_what_it_did() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);

    flow.press(KeyCode::Char('e')).await;
    let shown = flow.shown();
    assert!(shown.contains("Save changes"), "{shown}");
    assert!(shown.contains("Where: Room 5 (was Room 4)"), "{shown}");
    assert!(
        shown.contains("Saving sends the change to 2 guests."),
        "{shown}"
    );
    assert!(shown.contains(SAVE_HINT), "{shown}");
    flow.press(KeyCode::Char('y')).await;

    let [request] = flow.fake.update_requests().try_into().unwrap();
    let token = request.client_token.clone();
    assert_eq!(token.len(), TOKEN_CHARS);
    let expected = CalendarUpdateRequest {
        event: BUDGET,
        scope: WriteScope::One,
        base_etag: Some(ETAG.into()),
        changes: room_5(),
        zone: "UTC".into(),
        replaces: None,
        grace: true,
        client_token: token.clone(),
    };
    assert!(request == expected, "{request:?}");
    let words = "saved your changes to \"Budget sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    flow.press(KeyCode::Char('z')).await;
    let row = RowToken {
        row: 1,
        client_token: token,
    };
    assert_eq!(flow.fake.undo_requests(), [vec![row]]);
}

#[tokio::test]
async fn the_notice_names_the_title_after_the_change() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, |text| {
        text.replace("Title: Budget sync", "Title: Budget <review>")
    });

    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Char('y')).await;

    let words = "saved your changes to \"Budget <review>\" · z undoes";
    assert_eq!(flow.notice(), Some(words));
}

#[tokio::test]
async fn a_refused_update_keeps_the_box_and_the_file_for_e() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);
    let refusal = OpError::invalid_input("This change is too large for Rail to keep.");
    flow.fake.update_answer(Err(refusal.clone()));

    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Char('y')).await;

    let shown = flow.shown();
    let words = format!("Could not save: {}", error_line(&refusal));
    assert!(shown.contains(&words), "{shown}");
    assert!(shown.contains("Save changes"), "{shown}");
    assert_eq!(flow.files().len(), 1, "the file stays for e");
    assert!(flow.stage().contains("Review"), "{}", flow.stage());
}

#[tokio::test]
async fn a_meeting_the_calendar_cannot_make_is_refused_in_the_box() {
    let mut flow = chosen(budget(), budget_detail(budget()), Some(false)).await;
    editor_edits(&flow, |text| {
        text.replacen("Where: Room 4\n", "Where: Room 4\nMeeting: meet\n", 1)
    });

    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Char('y')).await;

    let shown = flow.shown();
    let words = "Google Calendar does not offer Meet on work calendar (work).";
    assert!(shown.contains(words), "{shown}");
    assert_eq!(flow.fake.update_requests(), Updates::new());
}

#[tokio::test]
async fn a_description_change_by_a_teams_link_is_refused_in_the_box() {
    let teams = EventSummary {
        join_url: Some(
            "https://teams.microsoft.com/l/meetup-join/1"
                .to_string()
                .into(),
        ),
        ..budget()
    };
    let mut flow = chosen(teams.clone(), budget_detail(teams), None).await;
    flow.screen.accounts[0].kind = AccountKind::M365;
    editor_edits(&flow, |text| {
        text.replace("Agenda to follow.", "New agenda.")
    });

    flow.press(KeyCode::Char('e')).await;
    flow.press(KeyCode::Char('y')).await;

    let shown = flow.shown().replace('\n', " ");
    for part in ["Microsoft 365 keeps a Teams", "with a meeting link."] {
        assert!(shown.contains(part), "{shown}");
    }
    assert_eq!(flow.fake.update_requests(), Updates::new());
}

#[tokio::test]
async fn the_change_notes_count_the_guests_and_say_the_description_turns_plain() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, |text| {
        let added = text.replace("Agenda to follow.", "New agenda.\nSecond line.");
        added.replacen(
            "Guests: sam@example.com",
            "Guests: sam@example.com, lee@example.com",
            1,
        )
    });

    flow.press(KeyCode::Char('e')).await;

    let shown = flow.shown();
    assert!(shown.contains("Adds: lee@example.com"), "{shown}");
    assert!(shown.contains("Description: changed, 2 lines"), "{shown}");
    assert!(
        shown.contains("Saving sends the change to 3 guests."),
        "{shown}"
    );
    assert!(
        shown.contains("The description is saved as plain text"),
        "{shown}"
    );
}

#[tokio::test]
async fn dropping_the_screen_with_the_changes_box_open_removes_the_file() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;
    assert_eq!(flow.files().len(), 1, "the box has the file");

    assert_eq!(left_after_dropping(flow), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn discarding_the_changes_removes_the_file_and_sends_nothing() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;

    flow.press(KeyCode::Esc).await;
    assert!(
        flow.shown()
            .contains("Discard these changes? y discards, n keeps")
    );
    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.files(), Vec::<PathBuf>::new());
    assert_eq!(flow.fake.update_requests(), Updates::new());
}

#[tokio::test]
async fn the_edit_flow_shows_in_debug_by_its_stage_alone() {
    let mut flow = budget_chosen().await;
    editor_edits(&flow, to_room_5);
    flow.press(KeyCode::Char('e')).await;

    let debug = flow.stage();

    assert!(debug.contains("Review"), "{debug}");
    let dir = flow.dir.display().to_string();
    for secret in [
        "Budget",
        "Room",
        "sam@",
        "Agenda",
        "event-30",
        ETAG,
        dir.as_str(),
    ] {
        assert!(!debug.contains(secret), "{secret}: {debug}");
    }
}
