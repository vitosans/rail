//! Parent response ordering and actual local setup IPC, with held job deliveries.

use std::sync::Arc;
use std::time::Duration;

use crossterm::event::KeyCode;
use rail_core::config::SecretsBackend;
use rail_core::daemon::{Connector, DaemonContext, ServeConfig, Server};
use rail_core::ops::op::SplitSetupVerify;
use rail_core::paths::Paths;
use rail_core::splits::setup::{SetupEvent, SetupReply, SetupStep};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::*;
use crate::tui::app::{Msg, TaskResult, TaskSink};
use crate::tui::data::{DaemonLink, FakeDaemon, MailEvent};
use crate::tui::screen::Screen;
use crate::tui::test_util::{key, mail_ctx, seed_store, settle, work_and_home};

#[path = "split_capture_parent_tests.rs"]
mod capture_parent_tests;
#[path = "split_create_refresh_tests.rs"]
mod create_refresh_tests;
#[path = "split_parent_preview_tests.rs"]
mod preview_tests;
#[path = "split_setup_recovery_tests.rs"]
mod setup_recovery_tests;
#[path = "split_undo_parent_tests.rs"]
mod undo_parent_tests;

const CONFIG: &str = "[general]\nsecrets='file'\n[[accounts]]\nname='work'\nkind='gmail'\naddress='w@example.com'\nclient_id='synthetic'\n[[accounts]]\nname='home'\nkind='gmail'\naddress='h@example.com'\nclient_id='synthetic'\n";

struct Fixture {
    _dir: tempfile::TempDir,
    paths: Paths,
    screen: MailScreen,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<JoinHandle<Result<(), OpError>>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl Fixture {
    async fn new() -> Self {
        Self::with_context(|context| context).await
    }

    async fn with_context(configure: impl FnOnce(DaemonContext) -> DaemonContext) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::all_in(dir.path());
        std::fs::create_dir_all(paths.config_file().parent().unwrap()).unwrap();
        std::fs::write(paths.config_file(), CONFIG).unwrap();
        seed_store(
            &paths,
            &[("work", "w@example.com"), ("home", "h@example.com")],
            &[],
        );
        let context = DaemonContext::new(paths.clone(), Arc::new(|_, _| Ok(())))
            .unwrap()
            .with_token_url(Some("http://127.0.0.1:9/token".into()))
            .with_gmail_url(Some("http://127.0.0.1:9/gmail/".into()))
            .with_graph_url(Some("http://127.0.0.1:9/graph/".into()));
        let server = Server::bind(configure(context), ServeConfig::default())
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(server.run_until(async {
            let _ = stopped.await;
        }));
        let connector = Connector::new(
            paths.clone(),
            Arc::new(|| Err(OpError::internal("fixture daemon stopped"))),
        );
        let ctx = super::super::MailContext {
            link: DaemonLink::new(connector),
            ..mail_ctx(&paths, Arc::new(FakeDaemon::default()))
        };
        Self {
            _dir: dir,
            paths,
            screen: MailScreen::new(ctx, work_and_home()),
            stop: Some(stop),
            task: Some(task),
        }
    }

    async fn stop(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.task.as_mut().unwrap())
            .await
            .expect("bounded graceful fixture shutdown")
            .unwrap()
            .unwrap();
        self.task.take();
    }

    async fn layer(&mut self, effects: Vec<Effect>) -> Vec<Effect> {
        deliver(&mut self.screen, execute(effects).await)
    }

    async fn opening(&mut self) -> Vec<Effect> {
        let read = self.screen.split_action(Action::SplitToggle).unwrap();
        let enable = self.layer(read).await;
        self.layer(enable).await
    }

    async fn paste_through_loop(&mut self, text: &str) -> (bool, String) {
        use crate::tui::app::App;
        use crate::tui::test_util::{RecordingClipboard, once};
        use crossterm::event::Event;
        use ratatui::{Terminal, backend::TestBackend};

        let placeholder = MailScreen::new(
            mail_ctx(&self.paths, Arc::new(FakeDaemon::default())),
            work_and_home(),
        );
        let screen = std::mem::replace(&mut self.screen, placeholder);
        let keymap = screen.ctx.keymap.clone();
        let mut app = App::new(screen, Box::new(RecordingClipboard::default())).with_keymap(keymap);
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        let events = futures_util::stream::iter(vec![Ok(Event::Paste(text.into()))]);
        tokio::time::timeout(
            Duration::from_secs(5),
            crate::tui::run::run_loop(&mut terminal, &mut app, once(events), &mut ()),
        )
        .await
        .expect("bounded actual event loop")
        .unwrap();
        let drawn = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        self.screen = app.screen;
        (app.quit, drawn)
    }
}

async fn execute(effects: Vec<Effect>) -> Vec<TaskResult> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    for effect in effects {
        let Effect::Spawn(job) = effect else {
            panic!("expected split job")
        };
        tokio::time::timeout(Duration::from_secs(5), job(TaskSink::new(tx.clone(), 0)))
            .await
            .expect("bounded actual local request");
    }
    let mut replies = Vec::new();
    while let Ok((_, answer)) = rx.try_recv() {
        replies.push(answer);
    }
    replies
}

fn deliver(screen: &mut MailScreen, replies: Vec<TaskResult>) -> Vec<Effect> {
    replies
        .into_iter()
        .flat_map(|reply| screen.update(Msg::Task(reply)))
        .collect()
}

#[tokio::test]
async fn split_parent_terminal_paste_is_not_a_global_binding_in_any_key_preset() {
    use crate::tui::keys::Keymap;
    use rail_core::config::{FieldKeys, KeymapPreset};

    let mut f = Fixture::new().await;
    let effects = f.screen.read_split_snapshot();
    settle(&mut f.screen, effects).await;
    assert!(!f.screen.bracketed_paste());
    for &preset in KeymapPreset::ALL {
        f.screen.ctx.keymap = Arc::new(
            Keymap::from_config(&Default::default(), preset, "", &f.paths.config_file()).unwrap(),
        );
        f.screen.ctx.keymap_preset = preset;
        let mut ui = SplitUi::new(f.screen.split.snapshot.clone().unwrap(), FieldKeys::Basic);
        ui.manage(ManageAction::New);
        f.screen.split.manager = Some((1, ui));
        assert!(f.screen.bracketed_paste());
        let (quit, _) = f.paste_through_loop("q:z\u{1b}\u{3}").await;
        assert!(!quit, "preset {preset:?}");
        assert_eq!(
            f.screen
                .split
                .manager
                .as_ref()
                .unwrap()
                .1
                .editor()
                .unwrap()
                .name
                .value(),
            "q:z"
        );
        f.screen.split.manager = None;
        assert!(!f.screen.bracketed_paste());
        let (quit, _) = f.paste_through_loop("q:z\u{1b}\u{3}").await;
        assert!(!quit);
    }
    f.stop().await;
}

#[tokio::test]
async fn split_parent_terminal_paste_is_literal_in_management_and_never_quits() {
    use rail_core::config::FieldKeys;

    let mut f = Fixture::new().await;
    let effects = f.screen.read_split_snapshot();
    settle(&mut f.screen, effects).await;
    for keys in [FieldKeys::Basic, FieldKeys::Readline, FieldKeys::Vi] {
        let mut ui = SplitUi::new(f.screen.split.snapshot.clone().unwrap(), keys);
        ui.manage(ManageAction::New);
        ui.key(key(KeyCode::Char('a')));
        ui.key(key(KeyCode::Char('b')));
        ui.key(key(if keys == FieldKeys::Vi {
            KeyCode::Esc
        } else {
            KeyCode::Left
        }));
        f.screen.split.manager = Some((1, ui));
        let (quit, _) = f.paste_through_loop("q\u{1b}\u{3}x").await;
        assert!(
            !quit,
            "pasted control/quit text cannot dispatch a global action"
        );
        let ui = &f.screen.split.manager.as_ref().unwrap().1;
        assert_eq!(ui.editor().unwrap().name.value(), "aqxb");
        assert!(ui.error().is_none());
    }
    f.screen.split.manager = None;
    let scope = f.screen.scope.clone();
    let (quit, _) = f.paste_through_loop("q").await;
    assert!(!quit, "late paste after close cannot become a quit key");
    assert_eq!(f.screen.scope, scope);
    f.stop().await;
}

fn focus_setup(screen: &mut MailScreen, target: crate::tui::screens::jev_setup::Focus) {
    for _ in 0..20 {
        if screen.split.setup.as_ref().unwrap().screen.focus == target {
            return;
        }
        assert!(screen.update(Msg::Key(key(KeyCode::Tab))).is_empty());
    }
    panic!("setup focus unreachable");
}

#[tokio::test]
async fn split_parent_terminal_paste_reaches_masked_setup_key_and_ignores_busy_input() {
    use crate::tui::screens::jev_setup::Focus;
    use rail_core::config::FieldKeys;

    let mut f = Fixture::new().await;
    f.screen.ctx.field_keys = FieldKeys::Vi;
    let connect = f.opening().await;
    settle(&mut f.screen, connect).await;
    f.screen.update(Msg::Key(key(KeyCode::Char(' '))));
    focus_setup(&mut f.screen, Focus::Primary);
    f.screen.update(Msg::Key(key(KeyCode::Enter)));
    focus_setup(&mut f.screen, Focus::Key);
    f.screen.update(Msg::Key(key(KeyCode::Esc)));
    let (quit, drawn) = f.paste_through_loop("synthetic-q-key\u{1b}\u{3}x").await;
    assert!(!quit);
    let setup = &f.screen.split.setup.as_ref().unwrap().screen;
    assert!(
        setup.key_input.value() == "synthetic-q-keyx",
        "literal key received with controls filtered"
    );
    assert!(
        !drawn.contains("synthetic-q-keyx"),
        "key stays masked in the actual frame"
    );
    assert!(!format!("{setup:?}").contains("synthetic-q-keyx"));
    focus_setup(&mut f.screen, Focus::Verify);
    let verify = f.screen.update(Msg::Key(key(KeyCode::Enter)));
    assert!(!verify.is_empty());
    drop(verify); // Hold the real request at its dispatch boundary; no verification network call.
    let (quit, _) = f.paste_through_loop("ignored-while-busy").await;
    assert!(!quit);
    assert!(
        f.screen
            .split
            .setup
            .as_ref()
            .unwrap()
            .screen
            .key_input
            .value()
            .is_empty()
    );
    f.stop().await;
}

#[tokio::test]
async fn split_parent_pending_enable_and_disable_do_not_claim_applied() {
    let mut f = Fixture::new().await;
    let effects = f.screen.read_split_snapshot();
    settle(&mut f.screen, effects).await;
    for enabled in [true, false] {
        let answer = SplitEnableResponse {
            revision: f.screen.split.snapshot.as_ref().unwrap().revision.clone(),
            state: SplitApplyState::SavedPendingReconcile,
        };
        let effects = f
            .screen
            .split_enabled_reply(enabled, Ok(SplitReply::Enable(answer)));
        settle(&mut f.screen, effects).await;
        let notice = f.screen.status.notice().unwrap();
        assert!(
            notice.contains("saved") && notice.contains("applying"),
            "pending state requires truthful notice"
        );
        assert!(!notice.contains("enabled.") && !notice.contains("disabled."));
    }
    f.stop().await;
}

#[tokio::test]
async fn split_parent_authoritative_state_retains_settings_after_disable() {
    let mut f = Fixture::new().await;
    let effects = f.screen.read_split_snapshot();
    settle(&mut f.screen, effects).await;
    for state in [SplitFeatureState::Ready, SplitFeatureState::Paused] {
        f.screen.ctx.split_setup_recorded = false;
        let mut snapshot = f.screen.split.snapshot.clone().unwrap();
        snapshot.feature_state = state;
        f.screen.split_listed(snapshot.clone());
        snapshot.feature_state = SplitFeatureState::Disabled;
        f.screen.split_listed(snapshot);
        assert!(
            f.screen.split_action_available(Action::SplitSetup),
            "authoritative saved setup remains available"
        );
        assert!(f.screen.split_action_available(Action::SplitManage));
        assert!(
            f.screen.split.setup.is_none(),
            "refresh does not invent wizard completion"
        );
    }
    f.stop().await;
}

#[tokio::test]
async fn split_parent_offers_optional_cleanup_only_after_disabled_snapshot() {
    let mut f = Fixture::new().await;
    let effects = f.screen.read_split_snapshot();
    settle(&mut f.screen, effects).await;
    let mut snapshot = f.screen.split.snapshot.clone().unwrap();
    f.screen.ctx.split_setup_recorded = true;
    snapshot.view_revision.0 = 7;
    snapshot.feature_state = SplitFeatureState::Ready;
    f.screen.split_listed(snapshot.clone());
    let answer = SplitEnableResponse {
        revision: snapshot.revision.clone(),
        state: SplitApplyState::SavedPendingReconcile,
    };
    f.screen
        .split_enabled_reply(false, Ok(SplitReply::Enable(answer)));
    f.screen.split_listed(snapshot.clone());
    assert!(f.screen.modal.is_none());
    snapshot.view_revision.0 = 0;
    snapshot.feature_state = SplitFeatureState::Disabled;
    f.screen.split_listed(snapshot);
    assert!(matches!(
        f.screen.modal,
        Some(crate::tui::modals::Modal::SplitCleanup(_))
    ));
    f.screen.update(Msg::Key(key(KeyCode::Esc)));
    assert!(f.screen.modal.is_none());
    assert!(f.screen.split_action_available(Action::SplitCleanup));
    f.stop().await;
}

#[tokio::test]
async fn split_parent_cleanup_requires_selected_items_and_user_confirmation() {
    let mut f = Fixture::new().await;
    f.screen.ctx.split_setup_recorded = true;
    let effects = f.screen.read_split_snapshot();
    settle(&mut f.screen, effects).await;
    let open = f.screen.split_action(Action::SplitCleanup).unwrap();
    settle(&mut f.screen, open).await;
    assert!(matches!(
        f.screen.modal,
        Some(crate::tui::modals::Modal::SplitCleanup(_))
    ));
    assert!(f.screen.update(Msg::Key(key(KeyCode::Enter))).is_empty());
    assert!(
        f.screen
            .update(Msg::Key(key(KeyCode::Char('k'))))
            .is_empty()
    );
    let confirmed = f.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    assert_eq!(confirmed.len(), 1);
    settle(&mut f.screen, confirmed).await;
    assert_eq!(
        f.screen.status.notice(),
        Some("Selected split items deleted.")
    );
    assert!(!f.screen.ctx.split_setup_recorded);
    f.stop().await;
}

#[tokio::test]
async fn split_parent_cleanup_reports_external_dependency_and_preserves_split_data() {
    let mut f = Fixture::new().await;
    let mut store = rail_core::store::Store::open(&f.paths.db_file()).unwrap();
    store.install_split_schema_for_test().unwrap();
    store
        .conn()
        .execute_batch("CREATE VIEW user_split_version AS SELECT version FROM rail_split_schema")
        .unwrap();
    f.screen.ctx.split_setup_recorded = true;
    let read = f.screen.read_split_snapshot();
    settle(&mut f.screen, read).await;
    let open = f.screen.split_action(Action::SplitCleanup).unwrap();
    settle(&mut f.screen, open).await;
    assert!(
        f.screen
            .update(Msg::Key(key(KeyCode::Char('d'))))
            .is_empty()
    );
    let confirm = f.screen.update(Msg::Key(key(KeyCode::Char('y'))));
    assert_eq!(confirm.len(), 1);
    settle(&mut f.screen, confirm).await;
    assert_eq!(
        f.screen.status.notice(),
        Some("Another database object uses split storage. Rail kept the split data.")
    );
    let version: i64 = store
        .conn()
        .query_row("SELECT version FROM user_split_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1);
    f.stop().await;
}

async fn open_setup_during_overlapping_actions(f: &mut Fixture) -> u64 {
    let read = f.screen.split_action(Action::SplitToggle).unwrap();
    assert!(
        f.screen
            .split_action(Action::SplitToggle)
            .unwrap()
            .is_empty(),
        "serialize the pending control read"
    );
    let enable = f.layer(read).await;
    assert!(
        f.screen
            .split_action(Action::SplitToggle)
            .unwrap()
            .is_empty(),
        "serialize the pending mutation"
    );
    let connect = f.layer(enable).await;
    let begin = f.layer(connect).await;
    let instance = f.screen.split.setup.as_ref().unwrap().instance;
    for action in [Action::SplitToggle, Action::SplitSetup, Action::SplitManage] {
        assert!(f.screen.split_action(action).unwrap().is_empty());
    }
    let effects = f.layer(begin).await;
    settle(&mut f.screen, effects).await;
    assert_eq!(
        f.screen.split.setup.as_ref().unwrap().screen.model().step(),
        SetupStep::Consent
    );
    instance
}

#[tokio::test]
async fn split_parent_overlapping_toggles_preserve_one_live_setup_and_draft() {
    let mut f = Fixture::new().await;
    let instance = open_setup_during_overlapping_actions(&mut f).await;
    f.screen.update(Msg::Key(key(KeyCode::Char(' '))));
    let accounts = f
        .screen
        .split
        .setup
        .as_ref()
        .unwrap()
        .screen
        .model()
        .draft()
        .accounts
        .clone();
    assert_eq!(accounts.len(), 1, "selected account in the live draft");
    assert!(
        f.screen
            .split_action(Action::SplitToggle)
            .unwrap()
            .is_empty()
    );
    let setup = f.screen.split.setup.as_ref().unwrap();
    assert_eq!(setup.instance, instance);
    assert_eq!(setup.screen.model().draft().accounts, accounts);
    let close = f.screen.update(Msg::Key(key(KeyCode::Esc)));
    settle(&mut f.screen, close).await;
    assert!(f.screen.split.setup.is_none());
    assert_eq!(
        std::fs::read_to_string(f.paths.config_file()).unwrap(),
        CONFIG
    );
    f.stop().await;
}

#[tokio::test]
async fn split_parent_escape_waits_for_late_begin_and_cancels_its_actual_session() {
    let mut f = Fixture::new().await;
    let connect = f.opening().await;
    let connected = execute(connect).await;
    let [TaskResult::Mail(MailEvent::Split(event))] = connected.as_slice() else {
        panic!("connected event")
    };
    let SplitEvent::Connected {
        result: Ok(client), ..
    } = &**event
    else {
        panic!("connected client")
    };
    let client = client.clone();
    let begin = deliver(&mut f.screen, connected);
    let replies = execute(begin).await;
    let session_id = begun_session(&replies);
    let effects = f.screen.update(Msg::Key(key(KeyCode::Esc)));
    assert!(effects.is_empty(), "wait for the allocated session reply");
    assert!(f.screen.split.setup.is_some());
    let cancel = deliver(&mut f.screen, replies);
    settle(&mut f.screen, cancel).await;
    assert!(f.screen.split.setup.is_none());
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        client.call::<SplitSetupVerify>(&SplitSetupVerifyRequest {
            session_id,
            backend: SecretsBackend::File,
            api_key: None,
        }),
    )
    .await
    .expect("bounded verification of the cancelled session");
    assert!(
        result.is_err_and(|error| split_error_code(&error) == Some(SplitErrorCode::NotFound)),
        "late allocated session was cancelled"
    );
    assert_eq!(
        std::fs::read_to_string(f.paths.config_file()).unwrap(),
        CONFIG
    );
    f.stop().await;
}

fn begun_session(replies: &[TaskResult]) -> rail_core::splits::SetupSessionId {
    let [TaskResult::Mail(MailEvent::Split(event))] = replies else {
        panic!("setup response")
    };
    let SplitEvent::Setup {
        event:
            SetupEvent::Response {
                reply: SetupReply::Begun(answer),
                ..
            },
        ..
    } = &**event
    else {
        panic!("actual Begin")
    };
    answer.session_id
}

#[tokio::test]
async fn split_parent_coalesces_split_snapshot_requests() {
    let mut f = Fixture::new().await;
    let first = f.screen.read_split_snapshot();
    assert_eq!(first.len(), 1);
    assert!(
        f.screen.read_split_snapshot().is_empty(),
        "one authoritative split snapshot request stays in flight"
    );
    assert!(f.screen.read_split_snapshot().is_empty());
    settle(&mut f.screen, first).await;
    assert!(f.screen.split.snapshot.is_some());
    assert!(f.screen.split.pending.is_empty());
    f.stop().await;
}

#[tokio::test]
async fn split_parent_connection_loss_rejects_held_list_reply() {
    use crate::tui::data::DaemonEvent;

    let mut f = Fixture::new().await;
    let request = f.screen.read_split_snapshot();
    let held = execute(request).await;
    assert!(f.screen.split.snapshot.is_none());
    f.screen
        .on_daemon(DaemonEvent::Lost(OpError::internal("lost")));
    let reconnect = f.screen.on_daemon(DaemonEvent::Connected(Vec::new()));
    deliver(&mut f.screen, held);
    assert!(
        f.screen.split.snapshot.is_none(),
        "a reply issued before the loss cannot satisfy the new connection"
    );
    settle(&mut f.screen, reconnect).await;
    assert!(
        f.screen.split.snapshot.is_some(),
        "reconnect obtains its own authoritative split snapshot"
    );
    f.stop().await;
}

#[tokio::test]
async fn split_parent_inflight_snapshot_retains_one_followup() {
    let mut f = Fixture::new().await;
    let first = f.screen.read_split_snapshot();
    let held = execute(first).await;
    let changed = format!("{CONFIG}\n# changed while the snapshot reply is held\n");
    std::fs::write(f.paths.config_file(), &changed).unwrap();
    assert!(f.screen.read_split_snapshot().is_empty());
    assert!(f.screen.read_split_snapshot().is_empty());
    let followup = deliver(&mut f.screen, held);
    settle(&mut f.screen, followup).await;
    assert_eq!(
        f.screen.split.snapshot.as_ref().unwrap().revision,
        rail_core::splits::ConfigRevision::from_bytes(changed.as_bytes()),
        "the coalesced follow-up reads the authoritative state after the old reply"
    );
    assert!(f.screen.split.pending.is_empty());
    f.stop().await;
}

#[tokio::test]
async fn split_parent_changed_notice_releases_stale_snapshot_slot() {
    use crate::tui::data::DaemonEvent;

    let mut f = Fixture::new().await;
    let request = f.screen.read_split_snapshot();
    let held = execute(request).await;
    let [TaskResult::Mail(MailEvent::Split(event))] = held.as_slice() else {
        panic!("actual split list response")
    };
    let SplitEvent::Command {
        result: Ok(SplitReply::List(snapshot)),
        ..
    } = &**event
    else {
        panic!("actual authoritative snapshot")
    };
    let timer = f
        .screen
        .on_daemon(DaemonEvent::SplitChanged(SplitChangedNotice {
            view_revision: rail_core::splits::SplitViewRevision(snapshot.view_revision.0 + 1),
        }));
    deliver(&mut f.screen, held);
    assert!(
        f.screen.split.snapshot.is_none(),
        "the stale reply is discarded"
    );
    assert!(
        f.screen.split.pending.is_empty(),
        "the old slot is released"
    );
    let refresh = deliver(&mut f.screen, execute(timer).await);
    assert!(
        !refresh.is_empty(),
        "the remembered change starts a new read"
    );
    assert_eq!(f.screen.split.pending.len(), 1);
    f.stop().await;
}

async fn hold_selected_thread(f: &mut Fixture) -> (i64, Vec<TaskResult>) {
    use crate::tui::test_util::{NOW, inbox_threads};
    use rail_core::{store::Store, sync::Batch};

    Store::open(&f.paths.db_file())
        .unwrap()
        .apply(
            &Batch {
                upserts: inbox_threads("foreground", 1),
                ..Batch::new(1)
            },
            NOW,
        )
        .unwrap();
    let listing = f.screen.read_list(
        rail_core::store::view::PageAt::First,
        super::super::Place::Keep,
    );
    settle(&mut f.screen, vec![listing]).await;
    let selected = f.screen.list.selected().unwrap().key.thread_id;
    let held_thread = execute(f.screen.update(Msg::Key(key(KeyCode::Enter)))).await;
    (selected, held_thread)
}

#[tokio::test]
async fn split_parent_counter_refresh_keeps_the_foreground_mail_read() {
    use crate::tui::data::DaemonEvent;

    let mut f = Fixture::new().await;
    let (selected, held_thread) = hold_selected_thread(&mut f).await;
    let first = f.screen.read_split_snapshot();
    settle(&mut f.screen, first).await;
    let state = f.screen.split.snapshot.as_ref().unwrap().feature_state;
    let notice = |n| SplitStatusNotice {
        state,
        pending_count: n,
        error_count: 0,
        next_retry_at: None,
    };
    let seq = f.screen.latest_list;
    let reads = f.screen.ctx.store.queries();
    let timer = f.screen.on_daemon(DaemonEvent::SplitStatus(notice(1)));
    assert_eq!(timer.len(), 1);
    let listing = deliver(&mut f.screen, execute(timer).await);
    let held_list = execute(listing).await;
    let second = f.screen.on_daemon(DaemonEvent::SplitStatus(notice(2)));
    assert!(deliver(&mut f.screen, execute(second).await).is_empty());
    drop(deliver(&mut f.screen, held_thread));
    assert_eq!(f.screen.reader.as_ref().unwrap().thread_id(), selected);
    let followup = deliver(&mut f.screen, held_list);
    settle(&mut f.screen, followup).await;
    assert_eq!(
        f.screen.latest_list, seq,
        "a counter cannot supersede a mail read"
    );
    assert_eq!(
        f.screen.ctx.store.queries(),
        reads,
        "counters do not queue sidebar or thread reads"
    );
    assert!(f.screen.split.snapshot_current);
    let snapshot = f.screen.split.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.service_status.pending_count, 0);
    let timer = f.screen.on_daemon(DaemonEvent::SplitStatus(notice(3)));
    assert!(f.screen.dirty().is_empty());
    settle(&mut f.screen, timer).await;
    assert!(
        f.screen.latest_list > seq,
        "a simultaneous mail change still refreshes mail"
    );
    f.stop().await;
}

#[tokio::test]
async fn split_parent_repeated_status_does_not_start_a_feedback_loop() {
    use crate::tui::data::DaemonEvent;

    let mut f = Fixture::new().await;
    let notice = SplitStatusNotice {
        state: SplitFeatureState::Disabled,
        pending_count: 0,
        error_count: 0,
        next_retry_at: None,
    };
    let first = f.screen.on_daemon(DaemonEvent::SplitStatus(notice));
    assert_eq!(first.len(), 1);
    assert!(
        f.screen
            .on_daemon(DaemonEvent::SplitStatus(notice))
            .is_empty()
    );
    settle(&mut f.screen, first).await;
    assert!(f.screen.split.snapshot.is_some());
    assert!(
        f.screen
            .on_daemon(DaemonEvent::SplitStatus(notice))
            .is_empty()
    );
    assert!(f.screen.split.pending.is_empty());
    f.stop().await;
}
