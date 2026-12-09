//! Every operation the daemon serves.

mod actions;
mod attachment_image;
pub(super) mod attachments;
#[cfg(all(test, target_os = "macos"))]
mod attachments_quarantine_tests;
#[cfg(test)]
mod attachments_sweep_tests;
mod body;
mod calendar_access;
#[cfg(test)]
mod calendar_access_tests;
#[cfg(test)]
mod calendar_disable_tests;
mod calendar_edit;
mod calendar_edit_checks;
#[cfg(test)]
mod calendar_edit_field_tests;
mod calendar_edit_guests;
#[cfg(test)]
mod calendar_edit_refusal_tests;
#[cfg(test)]
mod calendar_edit_tests;
#[cfg(test)]
mod calendar_edit_update_tests;
mod calendar_invitations;
#[cfg(test)]
mod calendar_invitations_tests;
mod calendar_invite;
#[cfg(test)]
mod calendar_invite_already_tests;
#[cfg(test)]
mod calendar_invite_check_tests;
#[cfg(test)]
mod calendar_invite_tests;
mod calendar_notes;
#[cfg(test)]
mod calendar_notes_budget_tests;
#[cfg(test)]
mod calendar_notes_tests;
#[cfg(test)]
mod calendar_outbox_tests;
mod calendar_read;
#[cfg(test)]
mod calendar_read_event_tests;
#[cfg(test)]
mod calendar_read_tests;
mod calendar_respond;
#[cfg(test)]
mod calendar_respond_check_tests;
#[cfg(test)]
mod calendar_respond_tests;
mod calendar_write;
#[cfg(test)]
mod calendar_write_tests;
pub(super) mod draft_files;
mod drafts;
mod drafts_gmail;
mod guide;
#[cfg(test)]
mod image_cache_tests;
pub(super) mod inline_refresh;
mod login;
mod pending;
mod presets;
mod remote_image;
mod remove;
mod reply_budget;
#[cfg(test)]
mod reply_budget_tests;
mod saved;
mod secrets;
mod snooze;
pub(crate) mod splits;
mod splits_cleanup;
pub(crate) mod splits_setup;
mod status;
mod sync;

use super::registry::Registry;
use crate::ops::op;

/// The registry with every handler.
pub(crate) fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register::<op::Hello, _, _>(status::hello);
    registry.register::<op::DaemonInfoOp, _, _>(status::daemon_info);
    registry.register::<op::DaemonStop, _, _>(status::daemon_stop);
    registry.register::<op::Status, _, _>(status::status);
    registry.register::<op::AccountsList, _, _>(status::accounts_list);
    registry.register::<op::SecretsConfigure, _, _>(secrets::configure);
    registry.register::<op::AccountAddBegin, _, _>(login::add_begin);
    registry.register::<op::AccountLoginBegin, _, _>(login::login_begin);
    registry.register::<op::ConsentBegin, _, _>(login::consent_begin);
    registry.register::<op::PendingWait, _, _>(pending::wait);
    registry.register::<op::PendingCancel, _, _>(pending::cancel);
    registry.register::<op::PresetsList, _, _>(presets::presets_list);
    registry.register::<op::PresetFetch, _, _>(presets::preset_fetch);
    registry.register::<op::AccountRemove, _, _>(remove::remove);
    registry.register::<op::GuideProvider, _, _>(guide::provider);
    registry.register::<op::SyncStatus, _, _>(sync::status);
    registry.register::<op::SyncNow, _, _>(sync::now);
    registry.register::<op::Search, _, _>(sync::search);
    registry.register::<op::BodyFetch, _, _>(body::fetch);
    registry.register::<op::ActionApply, _, _>(actions::apply);
    registry.register::<op::ActionUndo, _, _>(actions::undo);
    registry.register::<op::ActionRetry, _, _>(actions::retry);
    registry.register::<op::DraftSave, _, _>(drafts::save);
    registry.register::<op::DraftSend, _, _>(drafts::send);
    registry.register::<op::DraftDiscard, _, _>(drafts::discard);
    registry.register::<op::DraftPush, _, _>(drafts_gmail::push);
    registry.register::<op::DraftImport, _, _>(drafts_gmail::import);
    registry.register::<op::SnoozeSet, _, _>(snooze::set);
    registry.register::<op::SnoozeClear, _, _>(snooze::clear);
    registry.register::<op::AttachmentSave, _, _>(attachments::save);
    registry.register::<op::AttachmentOpen, _, _>(attachments::open);
    registry.register::<op::AttachmentImage, _, _>(attachment_image::image);
    registry.register::<op::ImageRemote, _, _>(remote_image::image);
    registry.register::<op::SavedSearchPut, _, _>(saved::put);
    registry.register::<op::SavedSearchRemove, _, _>(saved::remove);
    calendar(&mut registry);
    register_splits(&mut registry);
    registry
}

/// The calendar's handlers.
fn calendar(registry: &mut Registry) {
    registry.register::<op::CalendarEnableBegin, _, _>(calendar_access::enable_begin);
    registry.register::<op::CalendarDisable, _, _>(calendar_access::disable);
    registry.register::<op::CalendarList, _, _>(calendar_read::list);
    registry.register::<op::CalendarEvents, _, _>(calendar_read::events);
    registry.register::<op::CalendarEvent, _, _>(calendar_read::event);
    registry.register::<op::CalendarWrites, _, _>(calendar_write::writes);
    registry.register::<op::CalendarUndo, _, _>(calendar_write::undo);
    registry.register::<op::CalendarRetry, _, _>(calendar_write::retry);
    registry.register::<op::CalendarRespond, _, _>(calendar_respond::respond);
    registry.register::<op::CalendarInvitations, _, _>(calendar_invitations::invitations);
    registry.register::<op::CalendarCreate, _, _>(calendar_edit::create);
    registry.register::<op::CalendarUpdate, _, _>(calendar_edit::update);
    registry.register::<op::CalendarDelete, _, _>(calendar_edit::delete);
    registry.register::<op::CalendarChangeRead, _, _>(calendar_edit::change);
    registry.register::<op::CalendarNotes, _, _>(calendar_notes::notes);
    registry.register::<op::CalendarNote, _, _>(calendar_notes::note);
    registry.register::<op::CalendarNoteSet, _, _>(calendar_notes::note_set);
}

fn register_splits(registry: &mut Registry) {
    registry.register::<op::SplitList, _, _>(splits::list);
    registry.register::<op::SplitEnable, _, _>(splits::enable);
    registry.register::<op::SplitCleanup, _, _>(splits_cleanup::cleanup);
    registry.register::<op::SplitPut, _, _>(splits::put);
    registry.register::<op::SplitDelete, _, _>(splits::delete);
    registry.register::<op::SplitReorder, _, _>(splits::reorder);
    registry.register::<op::SplitRoute, _, _>(splits::route);
    registry.register::<op::SplitRoutePreview, _, _>(splits::preview);
    registry.register::<op::SplitRulesList, _, _>(splits::rules_list);
    registry.register::<op::SplitRulesReset, _, _>(splits::reset);
    registry.register::<op::SplitTeachRead, _, _>(splits::teach_read);
    registry.register::<op::SplitTeachApply, _, _>(splits::teach_apply);
    registry.register::<op::SplitTeachFeedback, _, _>(splits::teach_feedback);
    registry.register::<op::SplitTeachUndo, _, _>(splits::teach_undo);
    registry.register::<op::SplitTeachBulkRead, _, _>(splits::teach_bulk_read);
    registry.register::<op::SplitTeachBulkApply, _, _>(splits::teach_bulk_apply);
    registry.register::<op::SplitTeachBulkUndo, _, _>(splits::teach_bulk_undo);
    registry.register::<op::SplitUndo, _, _>(splits::undo);
    registry.register::<op::SplitRetry, _, _>(splits::retry);
    registry.register::<op::SplitSetupBegin, _, _>(splits_setup::begin);
    registry.register::<op::SplitSetupVerify, _, _>(splits_setup::verify);
    registry.register::<op::SplitSetupCommit, _, _>(splits_setup::commit);
    registry.register::<op::SplitSetupCancel, _, _>(splits_setup::cancel);
}
