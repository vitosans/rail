//! Optional local deletion, offered only after the daemon reports that sorting is off.

use rail_core::ops::OpError;
use rail_core::ops::splits::{
    SplitCleanupRequest, SplitErrorCode, SplitFeatureState, SplitListResponse,
};
use rail_core::splits::ConfigRevision;

use super::{MailScreen, Pending};
use crate::tui::app::Effect;
use crate::tui::data::splits_link::{SplitCommand, SplitReply, split_error_code};
use crate::tui::modals::{Modal, SplitCleanup};
use crate::tui::screens::mail::splits::error_message;

impl MailScreen {
    pub(super) fn offer_cleanup_after_disable(&mut self, snapshot: &SplitListResponse) {
        if !self.split.snapshot_current || self.split.cleanup_after_disable.is_none() {
            return;
        }
        if self.split.cleanup_after_disable.as_ref() != Some(&snapshot.revision) {
            self.split.cleanup_after_disable = None;
        } else if snapshot.feature_state == SplitFeatureState::Disabled {
            self.split.cleanup_after_disable = None;
            self.offer_split_cleanup(snapshot);
        }
    }

    pub(super) fn offer_split_cleanup(&mut self, snapshot: &SplitListResponse) {
        if snapshot.feature_state == SplitFeatureState::Disabled
            && self.modal.is_none()
            && self.compose.is_none()
            && !self.split_overlay_open()
        {
            self.modal = Some(Modal::SplitCleanup(SplitCleanup::new(
                snapshot.revision.clone(),
            )));
        }
    }

    pub(in crate::tui::screens::mail) fn clean_splits(
        &mut self,
        expected_revision: ConfigRevision,
        delete_key: bool,
        delete_data: bool,
    ) -> Vec<Effect> {
        if !(delete_data || delete_key) {
            return Vec::new();
        }
        self.split_send(
            SplitCommand::Cleanup(SplitCleanupRequest {
                expected_revision,
                delete_key,
                delete_data,
                confirm: true,
            }),
            Pending::Cleanup { delete_key },
        )
    }

    pub(super) fn split_cleanup_reply(
        &mut self,
        delete_key: bool,
        result: Result<SplitReply, OpError>,
    ) -> Vec<Effect> {
        const UNKNOWN: &str =
            "Cleanup was not confirmed. Check saved split settings before trying again.";
        let notice = match result {
            Ok(SplitReply::Cleanup) => {
                if delete_key {
                    self.ctx.split_setup_recorded = false;
                }
                "Selected split items deleted."
            }
            Err(error) => match split_error_code(&error) {
                Some(
                    code @ (SplitErrorCode::SchemaInUse
                    | SplitErrorCode::SchemaTooNew
                    | SplitErrorCode::DamagedSchema),
                ) => error_message(code),
                _ => UNKNOWN,
            },
            Ok(_) => UNKNOWN,
        };
        self.status.notify(notice, self.tick);
        self.read_split_snapshot()
    }
}
