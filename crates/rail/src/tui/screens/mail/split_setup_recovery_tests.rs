//! Shared parent recovery over real local IPC, with only external Jev calls controlled.

use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::future::BoxFuture;
use rail_core::auth::jev_key::{FileJevKeyStore, JevApiKey, JevKeyStore};
use rail_core::config::{self, splits::SplitInboxes};
use rail_core::daemon::SplitCredentialVerifier;
use rail_core::splits::jev::{JevError, JevErrorKind};
use rail_core::splits::service::{SplitEvaluator, SystemClock};
use rail_core::splits::setup::{SetupBusy, SetupFailure};
use rail_core::splits::{EvaluationRequest, ValidatedBatch};

use super::*;
use crate::tui::screens::jev_setup::{Focus as SetupFocus, JevSetupScreen};
use crate::tui::screens::jev_setup_ipc_transport::CutConnection;

const SECRET: &str = "synthetic-parent-lost-commit-marker";

#[derive(Default)]
struct ExternalBoundary {
    verifications: AtomicUsize,
    evaluations: AtomicUsize,
}

impl SplitCredentialVerifier for ExternalBoundary {
    fn verify<'a, 'b, 'f>(&'a self, _: &'b JevApiKey) -> BoxFuture<'f, Result<(), JevError>>
    where
        'a: 'f,
        'b: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            self.verifications.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}

impl SplitEvaluator for ExternalBoundary {
    fn evaluate<'a, 'b, 'c, 'f>(
        &'a self,
        _: &'b EvaluationRequest,
        _: &'c JevApiKey,
    ) -> BoxFuture<'f, Result<ValidatedBatch, JevError>>
    where
        'a: 'f,
        'b: 'f,
        'c: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            self.evaluations.fetch_add(1, Ordering::SeqCst);
            Err(JevError::new(JevErrorKind::Transport))
        })
    }
}

async fn fixture() -> (Fixture, Arc<ExternalBoundary>) {
    let boundary = Arc::new(ExternalBoundary::default());
    let fixture = Fixture::with_context(|context| {
        context
            .with_provider_factory(Arc::new(|_| {
                Err(OpError::internal("offline setup fixture"))
            }))
            .with_split_dependencies(boundary.clone(), Arc::new(SystemClock), boundary.clone())
    })
    .await;
    (fixture, boundary)
}

fn setup(screen: &MailScreen) -> &JevSetupScreen {
    &screen.split.setup.as_ref().unwrap().screen
}

fn activate(screen: &mut MailScreen, focus: SetupFocus) -> Vec<Effect> {
    focus_setup(screen, focus);
    press(screen, KeyCode::Enter)
}

fn press(screen: &mut MailScreen, code: KeyCode) -> Vec<Effect> {
    screen.update(Msg::Key(key(code)))
}

fn feature_state(screen: &MailScreen) -> SplitFeatureState {
    screen.split.snapshot.as_ref().unwrap().feature_state
}

async fn open_on_bridge(fixture: &mut Fixture, bridge: &CutConnection) {
    let connect = fixture.opening().await;
    let mut connected = execute(connect).await;
    let [TaskResult::Mail(MailEvent::Split(event))] = connected.as_mut_slice() else {
        panic!("actual parent connection reply")
    };
    let SplitEvent::Connected { result, .. } = event.as_mut() else {
        panic!("actual parent connection identity")
    };
    assert!(result.is_ok());
    // Pin the real transparent proxy before Begin; keep the parent's instance and epoch.
    *result = Ok(bridge.client.clone());
    let begin = deliver(&mut fixture.screen, connected);
    settle(&mut fixture.screen, begin).await;
    assert_eq!(
        setup(&fixture.screen).model().mode(),
        SplitSetupMode::Initial
    );
    assert_eq!(setup(&fixture.screen).model().step(), SetupStep::Consent);
}

async fn review(fixture: &mut Fixture) {
    assert!(activate(&mut fixture.screen, SetupFocus::Account(0)).is_empty());
    assert!(activate(&mut fixture.screen, SetupFocus::Primary).is_empty());
    focus_setup(&mut fixture.screen, SetupFocus::Key);
    assert!(
        fixture
            .screen
            .update(Msg::Paste(SECRET.to_owned().into()))
            .is_empty()
    );
    let verify = activate(&mut fixture.screen, SetupFocus::Verify);
    assert_eq!(verify.len(), 1);
    assert!(setup(&fixture.screen).key_input.value().is_empty());
    settle(&mut fixture.screen, verify).await;
    assert!(setup(&fixture.screen).model().key_ready());
    assert!(activate(&mut fixture.screen, SetupFocus::Primary).is_empty());
    assert_eq!(setup(&fixture.screen).model().step(), SetupStep::Review);
    assert_eq!(
        std::fs::read_to_string(fixture.paths.config_file()).unwrap(),
        CONFIG
    );
}

fn saved_settings(fixture: &Fixture) -> SplitInboxes {
    let saved = config::load(&fixture.paths.config_file())
        .unwrap()
        .split_inboxes;
    assert!(saved.enabled);
    let record = saved.setup.as_ref().expect("actual durable setup record");
    assert!(
        FileJevKeyStore::new(&fixture.paths.data_dir)
            .get(&record.credential_ref)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        saved.accounts,
        setup(&fixture.screen).model().draft().accounts
    );
    assert!(!fixture.screen.ctx.split_setup_recorded);
    assert!(!setup(&fixture.screen).model().completed());
    saved
}

fn assert_unknown(screen: &MailScreen) {
    let model = setup(screen).model();
    assert_eq!(model.error(), Some(SetupFailure::CommitUnknown));
    assert_eq!(model.step(), SetupStep::Review);
    assert_eq!(model.busy(), None);
    assert!(model.requires_reload());
    assert!(!model.completed());
    assert!(setup(screen).key_input.value().is_empty());
}

async fn lose_reply(
    fixture: &mut Fixture,
    bridge: &mut CutConnection,
    escape: bool,
) -> (SplitInboxes, Vec<Effect>) {
    let commit = activate(&mut fixture.screen, SetupFocus::Primary);
    assert_eq!(commit.len(), 1);
    assert_eq!(
        setup(&fixture.screen).model().busy(),
        Some(SetupBusy::Saving)
    );
    assert!(press(&mut fixture.screen, KeyCode::Enter).is_empty());
    let pending = tokio::spawn(execute(commit));
    tokio::time::timeout(Duration::from_secs(5), bridge.committed.notified())
        .await
        .unwrap();
    assert!(
        !pending.is_finished(),
        "actual success has not reached the client"
    );
    let saved = saved_settings(fixture);
    if escape {
        assert!(press(&mut fixture.screen, KeyCode::Esc).is_empty());
        assert!(
            fixture.screen.split.setup.is_some(),
            "save still owns its overlay"
        );
    }
    bridge.cut().await;
    let replies = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(replies.as_slice(), [TaskResult::Mail(MailEvent::Split(event))]
        if matches!(event.as_ref(), SplitEvent::Setup { event: SetupEvent::Response {
            reply: SetupReply::Failed(SetupFailure::Disconnected), .. }, .. }))
    );
    let effects = close_after_loss(fixture, replies, escape);
    (saved, effects)
}

fn close_after_loss(fixture: &mut Fixture, replies: Vec<TaskResult>, escape: bool) -> Vec<Effect> {
    let mut effects = deliver(&mut fixture.screen, replies);
    if !escape {
        assert_unknown(&fixture.screen);
        assert!(fixture.screen.update(Msg::Tick).is_empty());
        assert_unknown(&fixture.screen);
        effects.extend(press(&mut fixture.screen, KeyCode::Esc));
    }
    assert!(fixture.screen.split.setup.is_none());
    assert_eq!(
        fixture.screen.status.notice(),
        Some(SetupFailure::CommitUnknown.message())
    );
    assert!(
        !fixture.screen.ctx.split_setup_recorded,
        "no invented completion before refresh"
    );
    effects
}

async fn disable_and_reopen(fixture: &mut Fixture, saved: &SplitInboxes, old_instance: u64) {
    assert!(fixture.screen.ctx.split_setup_recorded);
    assert_eq!(feature_state(&fixture.screen), SplitFeatureState::Ready);
    let disable = fixture.screen.split_action(Action::SplitToggle).unwrap();
    settle(&mut fixture.screen, disable).await;
    assert_eq!(feature_state(&fixture.screen), SplitFeatureState::Disabled);
    let keep_data = press(&mut fixture.screen, KeyCode::Esc);
    settle(&mut fixture.screen, keep_data).await;
    assert!(fixture.screen.split_action_available(Action::SplitSetup));
    assert!(fixture.screen.split_action_available(Action::SplitManage));
    let reopen = fixture.screen.split_action(Action::SplitSetup).unwrap();
    settle(&mut fixture.screen, reopen).await;
    assert_ne!(
        fixture.screen.split.setup.as_ref().unwrap().instance,
        old_instance
    );
    let model = setup(&fixture.screen).model();
    assert_eq!(model.mode(), SplitSetupMode::Settings);
    assert_eq!(model.step(), SetupStep::Consent);
    assert!(!model.enables_splits());
    assert!(
        !model.can_reuse_key(),
        "offline settings do not open the key store"
    );
    assert!(!model.key_ready());
    assert_eq!(model.draft().accounts, saved.accounts);
    for address in &saved.accounts {
        assert!(
            model
                .draft()
                .available_accounts
                .iter()
                .any(|account| &account.address == address),
            "previously configured account remains available to select"
        );
    }
    assert_eq!(
        model.draft().daily_limit,
        saved.daily_request_limit.to_string()
    );
    let close = press(&mut fixture.screen, KeyCode::Esc);
    settle(&mut fixture.screen, close).await;
    assert_retained_settings(fixture, saved);
}

fn assert_retained_settings(fixture: &Fixture, saved: &SplitInboxes) {
    let mut expected = saved.clone();
    expected.enabled = false;
    assert_eq!(
        config::load(&fixture.paths.config_file())
            .unwrap()
            .split_inboxes,
        expected
    );
    assert_eq!(
        std::fs::read_dir(fixture.paths.data_dir.join("jev-keys"))
            .unwrap()
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap()
            .len(),
        1
    );
    assert!(
        FileJevKeyStore::new(&fixture.paths.data_dir)
            .get(&saved.setup.as_ref().unwrap().credential_ref)
            .unwrap()
            .is_some()
    );
}

async fn recovery(escape: bool) {
    let (mut fixture, boundary) = fixture().await;
    let mut bridge = tokio::time::timeout(
        Duration::from_secs(5),
        CutConnection::connect(&fixture.paths.socket_file()),
    )
    .await
    .unwrap();
    open_on_bridge(&mut fixture, &bridge).await;
    review(&mut fixture).await;
    let instance = fixture.screen.split.setup.as_ref().unwrap().instance;
    let (saved, refresh) = lose_reply(&mut fixture, &mut bridge, escape).await;
    assert!(
        !refresh.is_empty(),
        "close schedules a real authoritative list"
    );
    settle(&mut fixture.screen, refresh).await;
    disable_and_reopen(&mut fixture, &saved, instance).await;
    fixture.stop().await;
    assert_eq!(boundary.verifications.load(Ordering::SeqCst), 1);
    assert_eq!(boundary.evaluations.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn split_parent_lost_commit_reply_survives_tick_and_reopens_settings() {
    recovery(false).await;
}

#[tokio::test]
async fn split_parent_escape_during_lost_commit_recovers_saved_settings() {
    recovery(true).await;
}

#[tokio::test]
async fn split_setup_settings_during_indexing_does_not_open_credential_repair() {
    let (mut f, _) = fixture().await;
    let opening = f.opening().await;
    settle(&mut f.screen, opening).await;
    review(&mut f).await;
    let commit = activate(&mut f.screen, SetupFocus::Primary);
    settle(&mut f.screen, commit).await;
    let close = activate(&mut f.screen, SetupFocus::Read);
    settle(&mut f.screen, close).await;
    for (reason, expected) in [
        (SplitPauseReason::ReconcilePending, SplitSetupMode::Settings),
        (SplitPauseReason::BudgetPaused, SplitSetupMode::Settings),
        (
            SplitPauseReason::CredentialUnavailable,
            SplitSetupMode::Repair,
        ),
        (SplitPauseReason::AuthFailed, SplitSetupMode::Repair),
    ] {
        let mut snapshot = f.screen.split.snapshot.clone().unwrap();
        snapshot.feature_state = SplitFeatureState::Paused;
        snapshot.service_status.pause_reason = Some(reason);
        f.screen.split_listed(snapshot);
        assert_eq!(
            f.screen.split_action_description(Action::SplitSetup) == "Repair Jev setup",
            expected == SplitSetupMode::Repair
        );
        let open = f.screen.apply_split_intent(Intent::Settings);
        settle(&mut f.screen, open).await;
        assert_eq!(setup(&f.screen).model().mode(), expected);
        let close = activate(&mut f.screen, SetupFocus::Cancel);
        settle(&mut f.screen, close).await;
    }
    f.stop().await;
}

#[tokio::test]
async fn split_setup_create_shortcut_rechecks_availability_on_return_to_mail() {
    let mut f = Fixture::new().await;
    f.screen.split.intent = Some(Intent::CreateAfterSetup);
    let refresh = f.screen.read_split_snapshot();
    settle(&mut f.screen, refresh).await;
    assert_eq!(feature_state(&f.screen), SplitFeatureState::Disabled);
    assert!(f.screen.split.manager.is_none());
    assert_eq!(
        f.screen.status.notice(),
        Some("Split inboxes are currently unavailable. Check Manage splits for status.")
    );
    f.stop().await;
}

async fn pending_commit_reply_after_indexing(f: &mut Fixture) -> Vec<TaskResult> {
    let commit = activate(&mut f.screen, SetupFocus::Primary);
    let mut replies = execute(commit).await;
    let [TaskResult::Mail(MailEvent::Split(event))] = replies.as_mut_slice() else {
        panic!("expected a commit response");
    };
    let SplitEvent::Setup {
        event:
            SetupEvent::Response {
                reply: SetupReply::Committed(saved),
                ..
            },
        ..
    } = event.as_mut()
    else {
        panic!("expected saved setup");
    };
    // Make the race deterministic: the daemon completes the index before the
    // delayed pending response reaches the setup screen.
    saved.state = SplitApplyState::SavedPendingReconcile;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let refresh = f.screen.read_split_snapshot();
            settle(&mut f.screen, refresh).await;
            if feature_state(&f.screen) == SplitFeatureState::Ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    replies
}

fn assert_create_waits_for_saved_revision(screen: &mut MailScreen) {
    let mut paused = screen.split.snapshot.clone().unwrap();
    paused.feature_state = SplitFeatureState::Paused;
    for (reason, message) in [
        (SplitPauseReason::BudgetPaused, "daily request limit"),
        (SplitPauseReason::AuthFailed, "credential needs attention"),
    ] {
        paused.service_status.pause_reason = Some(reason);
        screen.split_listed(paused.clone());
        let text = crate::tui::test_util::snapshot(120, 40, |frame| {
            setup(screen).render(frame, &Default::default(), rail_core::config::Icons::Ascii)
        });
        assert!(text.contains(message));
        assert!(!text.contains("preparing your split inboxes"));
        assert_eq!(setup(screen).controls(), [SetupFocus::Read]);
    }
    let mut stale = paused;
    stale.feature_state = SplitFeatureState::Ready;
    stale.service_status.pause_reason = None;
    stale.revision = rail_core::splits::ConfigRevision::from_bytes(b"different settings");
    screen.split_listed(stale);
    assert_eq!(setup(screen).controls(), [SetupFocus::Read]);
}

#[tokio::test]
async fn split_setup_pending_save_unlocks_create_after_the_saved_revision_is_ready() {
    let (mut f, boundary) = fixture().await;
    let opening = f.opening().await;
    settle(&mut f.screen, opening).await;
    review(&mut f).await;
    let replies = pending_commit_reply_after_indexing(&mut f).await;
    let refresh = deliver(&mut f.screen, replies);
    assert_eq!(setup(&f.screen).controls(), [SetupFocus::Read]);
    assert!(!refresh.is_empty());
    assert_create_waits_for_saved_revision(&mut f.screen);
    settle(&mut f.screen, refresh).await;
    assert_eq!(
        setup(&f.screen).controls(),
        [SetupFocus::Create, SetupFocus::Read]
    );
    let ready = f.screen.split.snapshot.clone().unwrap();
    focus_setup(&mut f.screen, SetupFocus::Create);
    let mut paused = ready.clone();
    paused.feature_state = SplitFeatureState::Paused;
    paused.service_status.pause_reason = Some(SplitPauseReason::AuthFailed);
    f.screen.split_listed(paused);
    assert_eq!(setup(&f.screen).controls(), [SetupFocus::Read]);
    assert_eq!(setup(&f.screen).focus, SetupFocus::Read);
    f.screen.split_listed(ready);
    let create = activate(&mut f.screen, SetupFocus::Create);
    settle(&mut f.screen, create).await;
    assert!(f.screen.split.setup.is_none());
    assert!(
        f.screen
            .split
            .manager
            .as_ref()
            .unwrap()
            .1
            .editor()
            .is_some()
    );
    assert_eq!(boundary.verifications.load(Ordering::SeqCst), 1);
    assert_eq!(boundary.evaluations.load(Ordering::SeqCst), 0);
    f.stop().await;
}
