//! Refresh split definitions and counters from correlated daemon snapshots and notices.

use rail_core::ops::{OpError, splits::*};

use super::{Intent, MailScreen, Pending};
use crate::tui::app::Effect;
use crate::tui::data::splits_link::{SplitCommand, SplitReply};

impl MailScreen {
    fn invalidate_split_snapshot(&mut self) {
        if std::mem::take(&mut self.split.snapshot_current) {
            self.rebuild_split_rows();
        }
        self.refresh_palette_split_actions();
    }

    pub(in crate::tui::screens::mail) fn read_split_snapshot(&mut self) -> Vec<Effect> {
        self.split.status_after_capture = None;
        self.invalidate_split_snapshot();
        if let Some((_, manager)) = self.split.manager.as_mut() {
            manager.refresh_view();
        }
        let pending = self.split.pending.values().any(
            |pending| matches!(pending, Pending::List { epoch } if *epoch == self.split.epoch),
        );
        self.split.snapshot_due = pending;
        let effects = if pending {
            Vec::new()
        } else {
            self.split_send(
                SplitCommand::List(SplitListRequest::default()),
                Pending::List {
                    epoch: self.split.epoch,
                },
            )
        };
        if (pending || !effects.is_empty())
            && let Some((_, manager)) = self.split.manager.as_mut()
        {
            manager.snapshot_refreshing();
        }
        effects
    }

    pub(in crate::tui::screens::mail) fn refresh_split_snapshot(&mut self) -> Vec<Effect> {
        if self.split.snapshot_due {
            self.read_split_snapshot()
        } else {
            Vec::new()
        }
    }

    fn retire_split_connection(&mut self) {
        self.retire_opening_teach_read();
        self.split.epoch = self.split.epoch.wrapping_add(1);
        self.split.definitions_current = false;
        self.split.status_after_capture = None;
        self.split.capture = None;
        self.invalidate_split_snapshot();
        if let Some((_, manager)) = self.split.manager.as_mut() {
            manager.require_snapshot();
        }
        self.split.pending.retain(|_, pending| {
            !matches!(
                pending,
                Pending::List { .. } | Pending::Rules { .. } | Pending::PublicRetry { .. }
            )
        });
        self.split.last_status = None;
    }

    pub(in crate::tui::screens::mail) fn split_reconnected(&mut self) -> Vec<Effect> {
        self.retire_split_connection();
        self.split.snapshot_due = true;
        self.dirty()
    }

    pub(in crate::tui::screens::mail) fn split_disconnected(&mut self) {
        self.retire_split_connection();
        self.split.snapshot_due = false;
        self.split.intent = None;
        if let Some(opening) = &mut self.split.opening_teach {
            opening.read_notice = Some("Connection lost. Waiting to reconnect.");
        }
        if let Some((_, manager)) = self.split.manager.as_mut() {
            manager.connection_lost();
        }
    }

    pub(in crate::tui::screens::mail) fn split_changed(
        &mut self,
        notice: SplitChangedNotice,
    ) -> Vec<Effect> {
        if notice.view_revision.0 <= self.split.known_revision {
            return Vec::new();
        }
        self.split.known_revision = notice.view_revision.0;
        self.split.status_after_capture = None;
        self.invalidate_view_capture();
        self.invalidate_split_snapshot();
        if let Some((_, manager)) = self.split.manager.as_mut() {
            manager.observe_changed(notice.view_revision);
            manager.refresh_view();
        }
        self.split.snapshot_due = true;
        self.dirty()
    }

    pub(in crate::tui::screens::mail) fn split_status_changed(
        &mut self,
        notice: SplitStatusNotice,
    ) -> Vec<Effect> {
        // A counter update does not change the captured targets or any routing revision.
        // Apply its normal list refresh after the correlated local and Rules reads finish.
        if self.split.capture.is_some()
            && self.split.snapshot_current
            && self
                .split
                .snapshot
                .as_ref()
                .is_some_and(|s| s.feature_state == notice.state)
        {
            self.split.status_after_capture = Some(notice);
            return Vec::new();
        }
        self.split.status_after_capture = None;
        let status = (
            notice.state,
            notice.pending_count,
            notice.error_count,
            notice.next_retry_at,
        );
        if self.split.last_status == Some(status) {
            return Vec::new();
        }
        let counters_only = self.split.last_status.map(|(state, ..)| state).or_else(|| {
            self.split
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.feature_state)
        }) == Some(notice.state);
        self.split.last_status = Some(status);
        self.invalidate_status_snapshot(notice.state, counters_only);
        self.split.snapshot_due = true;
        if counters_only {
            self.schedule_requery()
        } else {
            self.dirty()
        }
    }

    fn invalidate_status_snapshot(&mut self, state: SplitFeatureState, counters_only: bool) {
        if counters_only {
            self.invalidate_view_capture();
        } else {
            self.split.definitions_current = false;
            self.invalidate_public_capture();
        }
        self.invalidate_split_snapshot();
        if let Some(snapshot) = self.split.snapshot.as_mut() {
            snapshot.feature_state = state;
        }
        if let Some((_, manager)) = self.split.manager.as_mut() {
            // A notice can pause routing immediately. Counts still come from the full list.
            manager.snapshot.feature_state = state;
            if counters_only {
                manager.invalidate_route_preview();
                manager.refresh_view();
            } else {
                manager.require_snapshot();
            }
        }
    }

    pub(in crate::tui::screens::mail) fn apply_status_after_capture(&mut self) -> Vec<Effect> {
        if self.split.capture.is_none()
            && let Some(notice) = self.split.status_after_capture.take()
        {
            return self.split_status_changed(notice);
        }
        Vec::new()
    }

    pub(super) fn split_list_answer(
        &mut self,
        seq: u64,
        epoch: u64,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        if epoch != self.split.epoch || seq != self.split.latest_list {
            return Vec::new();
        }
        let mut effects = match result {
            Ok(SplitReply::List(snapshot)) => {
                if snapshot.view_revision.0 >= self.split.known_revision
                    && let Some((_, manager)) = self.split.manager.as_mut()
                {
                    manager.snapshot_refreshing();
                }
                self.split_listed(snapshot)
            }
            _ => {
                if !self.split.snapshot_due {
                    self.split.definitions_current = false;
                    if let Some(opening) = &mut self.split.opening_teach {
                        opening.read_notice =
                            Some("Could not refresh split choices. Close and reopen to try again.");
                    }
                    if let Some((_, manager)) = self.split.manager.as_mut() {
                        manager.snapshot_failed();
                    }
                }
                if self.split.intent.take().is_some() {
                    self.status.notify(
                        "Split inboxes could not be read. Try again when connected.",
                        self.tick,
                    );
                }
                Vec::new()
            }
        };
        if self.split.snapshot_due {
            // The outstanding work here is a split read. Any concurrent mail change has
            // already marked its own list/sidebar refresh on the same debounce timer.
            effects.extend(self.schedule_requery());
        }
        effects
    }

    pub(super) fn split_listed(&mut self, snapshot: SplitListResponse) -> Vec<Effect> {
        // The inactive daemon serves configuration without opening the split store. Its
        // snapshot has no store revision. A concurrent notification still forces a reread.
        let inactive = snapshot.feature_state == SplitFeatureState::Disabled
            && snapshot.view_revision.0 == 0
            && !self.split.snapshot_due;
        if !inactive && snapshot.view_revision.0 < self.split.known_revision {
            self.split.snapshot_due = true;
            return self.open_from_sorting_list(snapshot);
        }
        if !self.split.snapshot_due
            && let Some(setup) = self.split.setup.as_mut()
        {
            setup.screen.observe_saved_status(&snapshot);
        }
        self.split.last_status = Some((
            snapshot.feature_state,
            snapshot.service_status.pending_count,
            snapshot.service_status.error_count,
            snapshot.service_status.next_retry_at,
        ));
        self.split.known_revision = snapshot.view_revision.0;
        // A lost setup reply does not make a completed wizard. A later authoritative
        // feature state does establish that its saved setup/settings entry exists.
        self.ctx.split_setup_recorded |= matches!(
            snapshot.feature_state,
            SplitFeatureState::Ready | SplitFeatureState::Paused
        );
        if let Some((_, manager)) = self.split.manager.as_mut() {
            manager.refresh_list(snapshot.clone(), self.split.snapshot_due);
        }
        self.split.snapshot_current = !self.split.snapshot_due;
        self.split.definitions_current |= self.split.snapshot_current;
        self.offer_cleanup_after_disable(&snapshot);
        self.split.snapshot = Some(snapshot);
        if let Some(opening) = &mut self.split.opening_teach {
            opening.read_notice = None;
        }
        let mut effects = self.refresh_split_rows();
        effects.extend(self.read_opening_teach());
        effects.extend(self.refresh_teach_membership());
        self.refresh_palette_split_actions();
        if let Some(intent) = self.split.intent.take() {
            effects.extend(self.apply_split_intent(intent));
        }
        effects
    }

    // Sorting can advance after every List read. Its definitions can seed a guarded
    // creation without presenting the superseded counts or authorizing routing.
    fn open_from_sorting_list(&mut self, mut snapshot: SplitListResponse) -> Vec<Effect> {
        if !matches!(
            self.split.intent,
            Some(Intent::Create(_) | Intent::Manage | Intent::TeachBulk { .. })
        ) {
            return Vec::new();
        }
        let Some((state, pending, errors, retry_at)) = self.split.last_status else {
            return Vec::new();
        };
        if state != snapshot.feature_state
            || !matches!(state, SplitFeatureState::Ready | SplitFeatureState::Paused)
        {
            return Vec::new();
        }
        snapshot.counts.unsorted = None;
        snapshot.counts.splits.clear();
        snapshot.service_status.pending_count = pending;
        snapshot.service_status.error_count = errors;
        snapshot.service_status.next_retry_at = retry_at;
        let mut navigation = if self.split.snapshot.is_none() {
            self.split.snapshot = Some(snapshot.clone());
            self.refresh_split_rows()
        } else {
            Vec::new()
        };
        let intent = self
            .split
            .intent
            .take()
            .expect("pending creation or manager");
        navigation.extend(self.open_split_manager(intent, snapshot));
        if let Some((_, manager)) = self.split.manager.as_mut() {
            manager.refresh_view();
        }
        navigation
    }
}
