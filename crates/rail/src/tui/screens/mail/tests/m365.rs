//! Microsoft 365 in the mail screen: its thread actions go through like Gmail's; `l` says
//! Outlook has folders; `m` lists the Inbox and the account's own folders; the trash prompt
//! names Deleted Items; a selection across both kinds sends one call per account; writing goes
//! through and names Microsoft 365 and Outlook's Drafts; opening a thread still marks it read;
//! its Drafts rows import and discard; and the bar says `saving to Microsoft 365…`.

use rail_core::config::AccountKind;
use rail_core::error::ErrorClass;
use rail_core::ops::Untrusted;
use rail_core::ops::{AccountSyncStatus, Action as MailAction, M365_LABELS, SyncErrorInfo};
use rail_core::ops::{ActionFailed, DraftImportResponse, ErrorCode, OpError};
use rail_core::store::drafts_folder::{DraftsRow, DraftsRowKind};

use super::compose::{calls_of, compose_open, composing, editor_appends};
use super::*;

/// `work` with no threads and `home`, a Microsoft 365 account, with two: the cursor row is
/// home's newest.
async fn m365_fixture() -> Fixture {
    let mut f = fixture(0).await;
    f.screen.accounts[1].kind = AccountKind::M365;
    f
}

/// `m365_fixture`, with the store saying so too: the move picker reads the kind there.
async fn m365_store_fixture() -> Fixture {
    let f = m365_fixture().await;
    writer(&f)
        .conn()
        .execute("UPDATE accounts SET kind = 'm365' WHERE name = 'home'", [])
        .unwrap();
    f
}

/// `fixture(3)` with `home` a Microsoft 365 account: the two newest unified rows are one thread
/// of each account.
async fn mixed_fixture() -> Fixture {
    let mut f = fixture(3).await;
    f.screen.accounts[1].kind = AccountKind::M365;
    f
}

#[tokio::test]
async fn the_thread_actions_on_a_microsoft_365_thread_go_through() {
    let mut f = m365_fixture().await;
    for key in ['s', 'u', 'e'] {
        press(&mut f, KeyCode::Char(key)).await;
    }
    let sent: Vec<(String, MailAction)> = applies(&f)
        .into_iter()
        .filter_map(|c| match c {
            FakeCall::Apply {
                account, action, ..
            } => Some((account, action)),
            _ => None,
        })
        .collect();
    assert!(
        sent.iter().all(|(account, _)| account == "home"),
        "{sent:?}"
    );
    let actions: Vec<&MailAction> = sent.iter().map(|(_, action)| action).collect();
    assert!(
        matches!(
            actions[..],
            [
                MailAction::Star { .. },
                MailAction::Read { .. },
                MailAction::Archive {}
            ]
        ),
        "{actions:?}"
    );
}

#[tokio::test]
async fn l_on_a_microsoft_365_thread_says_outlook_has_folders() {
    let mut f = m365_fixture().await;
    press(&mut f, KeyCode::Char('l')).await;
    let line = f.screen.status_line();
    assert!(line.contains(M365_LABELS), "{line}");
    assert!(f.screen.modal.is_none(), "no picker");
    assert!(applies(&f).is_empty());
}

#[tokio::test]
async fn m_lists_the_inbox_and_the_accounts_own_folders_on_microsoft_365() {
    let mut f = m365_store_fixture().await;
    press(&mut f, KeyCode::Char('m')).await;
    let Some(Modal::Picker(picker)) = &f.screen.modal else {
        panic!("no picker");
    };
    assert_eq!(picker.names(), ["Inbox", "Projects"]);
}

#[tokio::test]
async fn m_lists_the_labels_on_gmail_as_before() {
    let mut f = fixture(1).await;
    press(&mut f, KeyCode::Char('m')).await;
    let Some(Modal::Picker(picker)) = &f.screen.modal else {
        panic!("no picker");
    };
    assert_eq!(picker.names(), ["Projects"]);
}

#[tokio::test]
async fn the_trash_prompt_names_each_providers_trash() {
    let mut f = m365_fixture().await;
    press(&mut f, KeyCode::Char('d')).await;
    let Some(Modal::Confirm(confirm)) = &f.screen.modal else {
        panic!("no prompt");
    };
    assert_eq!(confirm.lines()[1..], ["Moves to Deleted Items."]);
    let mut f = mixed_fixture().await;
    press(&mut f, KeyCode::Char(' ')).await;
    press(&mut f, KeyCode::Char(' ')).await;
    press(&mut f, KeyCode::Char('d')).await;
    let Some(Modal::Confirm(confirm)) = &f.screen.modal else {
        panic!("no prompt");
    };
    assert_eq!(
        confirm.lines()[1..],
        [
            "Gmail keeps trashed mail in its Trash for 30 days.",
            "Moves to Deleted Items."
        ]
    );
}

#[tokio::test]
async fn a_selection_across_gmail_and_microsoft_365_sends_one_call_per_account() {
    let mut f = mixed_fixture().await;
    let ids = thread_ids(&f);
    press(&mut f, KeyCode::Char(' ')).await;
    press(&mut f, KeyCode::Char(' ')).await;
    press(&mut f, KeyCode::Char('e')).await;
    assert_eq!(
        applies(&f),
        [
            FakeCall::Apply {
                account: "work".into(),
                threads: vec![ids[0]],
                action: MailAction::Archive {},
                grace: true
            },
            FakeCall::Apply {
                account: "home".into(),
                threads: vec![ids[1]],
                action: MailAction::Archive {},
                grace: true
            },
        ]
    );
}

#[tokio::test]
async fn l_on_a_selection_holding_a_microsoft_365_thread_is_refused_whole() {
    let mut f = mixed_fixture().await;
    press(&mut f, KeyCode::Char(' ')).await;
    press(&mut f, KeyCode::Char(' ')).await;
    press(&mut f, KeyCode::Char('l')).await;
    assert!(f.screen.status_line().contains(M365_LABELS));
    assert!(f.screen.modal.is_none());
    assert!(applies(&f).is_empty(), "not even the Gmail thread");
}

#[tokio::test]
async fn opening_a_microsoft_365_thread_still_marks_it_read() {
    let mut f = m365_fixture().await;
    let top = f.screen.list.selected().unwrap().key.thread_id;
    press(&mut f, KeyCode::Enter).await;
    assert_eq!(
        applies(&f),
        [FakeCall::Apply {
            account: "home".into(),
            threads: vec![top],
            action: MailAction::Read { on: true },
            grace: false
        }]
    );
}

#[tokio::test]
async fn the_bar_says_saving_to_microsoft_365_for_that_account() {
    let mut f = m365_fixture().await;
    let mut home = AccountSyncStatus::new("home", "h@example.com", AccountKind::M365);
    home.phase = SyncPhase::Idle;
    home.outbox.saving = 1;
    let event = MailEvent::Daemon(DaemonEvent::Progress(Box::new(home)));
    let effects = f.screen.update(Msg::Task(TaskResult::Mail(event)));
    settle(&mut f.screen, effects).await;
    let line = f.screen.status_line();
    assert!(line.contains("saving to Microsoft 365…"), "{line}");
}

/// The bottom row of the screen at 120 × 30.
fn bottom(f: &Fixture) -> String {
    let rows = crate::tui::test_util::render_lines(120, 30, |frame| {
        f.screen.view(frame, &Theme::default());
    });
    rows[29].clone()
}

#[tokio::test]
async fn writing_from_a_microsoft_365_account_goes_through_and_names_it() {
    let mut f = m365_fixture().await;
    editor_appends(&f, "x\n");
    for key in ['r', 'R', 'f'] {
        press(&mut f, KeyCode::Char(key)).await;
        assert!(compose_open(&f), "{key}: the review opens");
        assert_eq!(composing(&f).account_address, "h@example.com");
        press(&mut f, KeyCode::Char('q')).await;
    }
    press(&mut f, KeyCode::Char('r')).await;
    expire_notice(&mut f).await;
    let hint = bottom(&f);
    assert!(
        hint.contains("y send  s save to Microsoft 365  e edit"),
        "{hint}"
    );
    press(&mut f, KeyCode::Char('s')).await;
    let line = f.screen.status_line();
    assert!(line.contains("saved to Microsoft 365 · z undoes"), "{line}");
    press(&mut f, KeyCode::Char('r')).await;
    press(&mut f, KeyCode::Char('y')).await;
    assert_eq!(
        calls_of(&f, |c| matches!(c, FakeCall::DraftSend { .. })).len(),
        1
    );
    assert!(f.screen.status_line().contains("sent · z undoes"));
    let _ = f.screen.start_new(1);
    assert!(compose_open(&f), "c writes from the account");
    assert_eq!(composing(&f).account_address, "h@example.com");
}

#[tokio::test]
async fn a_microsoft_365_push_that_fails_later_names_microsoft_365() {
    let mut f = m365_fixture().await;
    let failure = ActionFailed {
        account: "home".into(),
        row: 9,
        threads: vec![],
        action: MailAction::PushDraft { draft: 1 },
        error: OpError::new(ErrorCode::Provider, ErrorClass::Permanent, "refused"),
        draft: Some(1),
        client_token: "tok-push".into(),
    };
    let event = MailEvent::ActionFailed(Box::new(failure));
    let effects = f.screen.update(Msg::Task(TaskResult::Mail(event)));
    settle(&mut f.screen, effects).await;
    let line = f.screen.status_line();
    assert!(
        line.contains("Could not save the draft to Microsoft 365: refused"),
        "{line}"
    );
}

#[tokio::test]
async fn an_outlook_draft_opens_and_is_discarded_with_outlooks_words() {
    let mut f = m365_fixture().await;
    let account_id = f.screen.account_ids[1].unwrap();
    let remote = DraftsRow {
        account_id,
        kind: DraftsRowKind::Remote { message: 1 },
        to: Vec::new(),
        subject: "s".into(),
        date: 0,
    };
    let effects = f.screen.open_draft_row(remote.clone());
    settle(&mut f.screen, effects).await;
    let imported = calls_of(&f, |c| matches!(c, FakeCall::DraftImport { .. }));
    assert!(
        matches!(&imported[..], [FakeCall::DraftImport { account, message: 1, .. }] if account == "home"),
        "{imported:?}"
    );
    f.screen.composing.pending = None;
    f.screen.compose = None;
    f.screen.drafts.pane.apply(vec![remote]);
    let _ = f.screen.confirm_discard_row();
    let Some(Modal::Confirm(confirm)) = &f.screen.modal else {
        panic!("no prompt");
    };
    assert_eq!(
        confirm.lines()[1..],
        ["It is deleted from Outlook's Drafts."]
    );
    *f.fake.import_answer.lock().unwrap() = Some(Ok(DraftImportResponse { draft: 7 }));
    let effects = f.screen.discard_draft_row();
    settle(&mut f.screen, effects).await;
    let discarded = calls_of(&f, |c| matches!(c, FakeCall::DraftDiscard { .. }));
    assert_eq!(
        discarded,
        [FakeCall::DraftDiscard { draft: 7 }],
        "imported, then discarded"
    );
    let pushed = DraftsRow {
        account_id,
        kind: DraftsRowKind::Local {
            draft: 3,
            on_remote: true,
        },
        to: Vec::new(),
        subject: "p".into(),
        date: 0,
    };
    f.screen.modal = None;
    f.screen.drafts.pane.apply(vec![pushed]);
    let _ = f.screen.confirm_discard_row();
    let Some(Modal::Confirm(confirm)) = &f.screen.modal else {
        panic!("no prompt");
    };
    assert_eq!(
        confirm.lines()[1..],
        ["Its copy in Outlook's Drafts is deleted too."]
    );
}

#[tokio::test]
async fn m_on_a_microsoft_365_account_with_no_folders_says_folders() {
    let mut f = m365_store_fixture().await;
    writer(&f)
        .conn()
        .execute(
            "DELETE FROM folders WHERE account_id = (SELECT id FROM accounts WHERE name = 'home')",
            [],
        )
        .unwrap();
    press(&mut f, KeyCode::Char('m')).await;
    let line = f.screen.status_line();
    assert!(
        line.contains("This account has no folders to choose from."),
        "{line}"
    );
    assert!(f.screen.modal.is_none(), "no picker");
}

#[tokio::test]
async fn a_pick_in_the_microsoft_365_m_picker_sends_move() {
    let mut f = m365_store_fixture().await;
    let projects: i64 = writer(&f)
        .conn()
        .query_row(
            "SELECT f.id FROM folders f JOIN accounts a ON a.id = f.account_id
             WHERE a.name = 'home' AND f.name = 'Projects'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    press(&mut f, KeyCode::Char('m')).await;
    for c in "proj".chars() {
        press(&mut f, KeyCode::Char(c)).await;
    }
    press(&mut f, KeyCode::Enter).await;
    let calls = applies(&f);
    assert!(
        matches!(
            &calls[..],
            [FakeCall::Apply { account, action: MailAction::Move { to }, .. }]
                if account == "home" && *to == projects
        ),
        "{calls:?}"
    );
}

#[tokio::test]
async fn trash_notes_for_an_account_it_does_not_know_add_none() {
    let f = m365_fixture().await;
    let unknown = crate::tui::screens::mail::selection::Picked {
        account_id: 9_999,
        starred: false,
        unread: false,
        split_ref: None,
    };
    assert!(f.screen.trash_notes(&[(1, unknown)]).is_empty());
}

#[tokio::test]
async fn a_folder_microsoft_365_cannot_sync_is_kept_in_errors_once() {
    let mut f = m365_fixture().await;
    let mut home = AccountSyncStatus::new("home", "h@example.com", AccountKind::M365);
    home.last_pass_failed = true;
    home.last_success_at = Some(1);
    home.last_error = Some(SyncErrorInfo {
        code: "permanent".into(),
        class: Some(ErrorClass::Permanent),
        message: "a folder cannot be synced: its sync link is longer than 4 KiB".into(),
        at: 1,
        detail: Some(Untrusted::new("Pro\u{1b}jects".to_string())),
    });
    for _ in 0..2 {
        let event = MailEvent::Daemon(DaemonEvent::Progress(Box::new(home.clone())));
        let effects = f.screen.update(Msg::Task(TaskResult::Mail(event)));
        settle(&mut f.screen, effects).await;
    }
    let kept: Vec<&str> = f.screen.status.errors().map(|e| e.text.as_str()).collect();
    assert_eq!(
        kept,
        [
            "home: a folder cannot be synced: its sync link is longer than 4 KiB (from outside \
             Rail (the provider or the system): \"Pro\\u{1b}jects\")"
        ],
        "the folder is named, escaped as outside text"
    );
    let summary = f.screen.header_summary();
    assert!(summary.contains("home sync failed"), "{summary}");
}
