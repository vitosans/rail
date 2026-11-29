//! Connection ownership and effect delivery for the setup overlay over mounted mail.

use std::collections::BTreeSet;

use crossterm::event::KeyEvent;
use rail_core::daemon::DaemonClient;
use rail_core::ops::OpError;
use rail_core::ops::splits::{
    SplitApplyState, SplitFeatureState, SplitListResponse, SplitPauseReason, SplitSetupMode,
};
use rail_core::splits::setup::{
    SetupEffect, SetupEvent, SetupFailure, SetupReply, SetupStep, SetupWizard,
};

use super::MailScreen;
use super::split_flow::Intent;
use crate::tui::app::Effect;
use crate::tui::data::split_jobs::setup_request;
use crate::tui::screens::jev_setup::{JevSetupScreen, SetupNavigation};

pub(super) struct SetupFlow {
    pub instance: u64,
    pub epoch: u64,
    pub screen: JevSetupScreen,
    client: Option<DaemonClient>,
    connecting: bool,
    queued: Vec<SetupEffect>,
    inflight: BTreeSet<u64>,
}

pub(super) fn setup_mode(snapshot: &SplitListResponse) -> SplitSetupMode {
    if snapshot.feature_state == SplitFeatureState::Paused
        && matches!(
            snapshot.service_status.pause_reason,
            Some(
                SplitPauseReason::AuthFailed
                    | SplitPauseReason::CredentialUnavailable
                    | SplitPauseReason::UnsupportedSetup
                    | SplitPauseReason::UnsupportedModel
            )
        )
    {
        SplitSetupMode::Repair
    } else {
        SplitSetupMode::Settings
    }
}

impl MailScreen {
    pub(super) fn open_split_setup(&mut self, model: SetupWizard) -> Vec<Effect> {
        // Never drop an instance with a live session or a Begin still in flight.
        // Escape waits for the actual reply and sends the normal Cancel operation.
        if self.split.setup.is_some() {
            return Vec::new();
        }
        let instance = self.next_seq();
        let mut screen = JevSetupScreen::new(model, self.ctx.paths.clone());
        screen.set_field_keys(self.ctx.field_keys);
        let requests = screen.start();
        self.split.setup = Some(SetupFlow {
            instance,
            epoch: 0,
            screen,
            client: None,
            connecting: false,
            queued: Vec::new(),
            inflight: BTreeSet::new(),
        });
        self.chord.clear();
        self.setup_requests(requests)
    }

    pub(super) fn split_setup_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(setup) = self.split.setup.as_mut() else {
            return Vec::new();
        };
        setup.screen.set_field_keys(self.ctx.field_keys);
        let requests = setup.screen.handle_key(key);
        let mut effects = self.setup_requests(requests);
        effects.extend(self.finish_setup_navigation());
        effects
    }

    fn setup_requests(&mut self, requests: Vec<SetupEffect>) -> Vec<Effect> {
        let Some(setup) = self.split.setup.as_mut() else {
            return Vec::new();
        };
        setup.queued.extend(requests);
        if setup.queued.is_empty() {
            return Vec::new();
        }
        if setup.client.as_ref().is_some_and(DaemonClient::is_closed) && setup.inflight.is_empty() {
            setup.client = None;
        }
        if let Some(client) = &setup.client {
            return std::mem::take(&mut setup.queued)
                .into_iter()
                .filter_map(|request| {
                    setup.inflight.insert(request.id).then(|| {
                        setup_request(client.clone(), setup.instance, setup.epoch, request)
                    })
                })
                .collect();
        }
        if setup.connecting {
            return Vec::new();
        }
        setup.epoch += 1;
        setup.connecting = true;
        self.ctx
            .link
            .split_connect(setup.instance, setup.epoch)
            .into_iter()
            .collect()
    }

    pub(super) fn split_setup_connected(
        &mut self,
        instance: u64,
        epoch: u64,
        result: Result<DaemonClient, OpError>,
    ) -> Vec<Effect> {
        let Some(setup) = self
            .split
            .setup
            .as_mut()
            .filter(|setup| setup.instance == instance && setup.epoch == epoch)
        else {
            return Vec::new();
        };
        setup.connecting = false;
        match result {
            Ok(client) => setup.client = Some(client),
            Err(_) => {
                setup.queued.clear();
                setup.screen.apply(SetupEvent::Disconnected);
            }
        }
        let mut effects = self.setup_requests(Vec::new());
        effects.extend(self.finish_setup_navigation());
        effects
    }

    pub(super) fn split_setup_answer(
        &mut self,
        instance: u64,
        epoch: u64,
        event: SetupEvent,
    ) -> Vec<Effect> {
        let Some(setup) = self
            .split
            .setup
            .as_mut()
            .filter(|setup| setup.instance == instance && setup.epoch == epoch)
        else {
            return Vec::new();
        };
        if let SetupEvent::Response { id, reply } = &event {
            if !setup.inflight.remove(id) {
                return Vec::new();
            }
            match reply {
                SetupReply::Failed(SetupFailure::Disconnected) => {
                    // A later tick must not erase CommitUnknown by applying this disconnect again.
                    setup.client = None;
                }
                SetupReply::Committed(_) => self.ctx.split_setup_recorded = true,
                _ => {}
            }
        }
        let requests = setup.screen.apply(event);
        let awaiting_reconcile = setup.screen.model().step() == SetupStep::Done
            && setup.screen.model().commit_state() == Some(SplitApplyState::SavedPendingReconcile);
        let mut effects = self.setup_requests(requests);
        if awaiting_reconcile {
            // The ready notification can arrive before the commit response.
            effects.extend(self.read_split_snapshot());
        }
        effects.extend(self.finish_setup_navigation());
        effects
    }

    pub(super) fn split_tick(&mut self) -> Vec<Effect> {
        let Some(setup) = self.split.setup.as_mut() else {
            return Vec::new();
        };
        // A completed RPC may already be queued in the UI. Let its authoritative
        // answer win before observing a subsequently closed connection.
        if setup.inflight.is_empty() && setup.client.as_ref().is_some_and(DaemonClient::is_closed) {
            setup.client = None;
            setup.screen.apply(SetupEvent::Disconnected);
        }
        self.finish_setup_navigation()
    }

    fn finish_setup_navigation(&mut self) -> Vec<Effect> {
        let Some(setup) = self.split.setup.as_mut() else {
            return Vec::new();
        };
        if setup.screen.model().completed() {
            self.ctx.split_setup_recorded = true;
        }
        let navigation = setup.screen.take_navigation();
        if setup.screen.model().step() != SetupStep::Closed && navigation.is_none() {
            return Vec::new();
        }
        if let Some(error) = setup.screen.model().error() {
            self.status.notify(error.message(), self.tick);
        } else if setup.screen.model().cleanup_warning().is_some() {
            self.status.notify(
                "Setup closed. Temporary key cleanup needs attention.",
                self.tick,
            );
        }
        self.split.setup = None;
        self.split.intent =
            (navigation == Some(SetupNavigation::CreateSplit)).then_some(Intent::CreateAfterSetup);
        self.read_split_snapshot()
    }
}
