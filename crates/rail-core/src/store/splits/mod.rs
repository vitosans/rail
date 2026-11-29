//! Split persistence. All writes are composed inside the existing store writer transaction.

mod common;
mod consent;
mod input;
mod jobs;
mod lifecycle;
pub(crate) mod mail_evidence;
mod mail_tracking;
mod personal;
pub(crate) mod personal_review;
pub(crate) mod prediction_version;
mod recovery;
pub(crate) mod reward;
mod rules;
mod schema;
mod status;
mod types;
pub mod view;
mod write;

pub use common::{runtime, thread_ref};
pub use consent::consent_covers;
pub(in crate::store) use consent::current_sql;
pub use input::raw_conversation;
pub use jobs::{
    claim, complete, due_threads, due_threads_for_account, fail, lease_is_current,
    preparation_failed, reserve_request, retry,
};
pub(crate) use lifecycle::target_ready;
pub use lifecycle::{begin_reconcile, finish_reconcile, reconcile_page};
pub(crate) use mail_tracking::{invalidate_mail_tracking, mail_tracking_observed};
pub use rules::{BulkAdmission, BulkUndoAdmission, teach_bulk_read};
pub(crate) use rules::{bulk_undo_deadline, expire_bulk_undo};
#[cfg(test)]
pub(crate) use rules::{prepare_bulk_feedback, prepare_bulk_undo, prepare_feedback};
pub use rules::{
    preview_route, reset_rules, route, rules_list, rules_list_with_versions, teach_read, undo,
};
pub use schema::{mark_dirty, prepare, reconcile};
pub use status::{dispatch_status, repair_context, repair_verified};
pub use types::{
    BudgetReservation, DirtyReason, DispatchPause, DispatchStatus, FailureKind, ReconcilePhase,
    ReconcileProgress, ReconcileToken, RepairContext, RequestReservation, RuleChange, RuntimeState,
    SplitStoreError,
};
pub use write::{SplitWrite, SplitWriteOutcome, apply};

#[cfg(test)]
mod jobs_eligibility_tests;
#[cfg(test)]
mod jobs_tests;
#[cfg(test)]
mod lifecycle_bounds_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod mail_evidence_tests;
#[cfg(test)]
mod projection_suspend_tests;
#[cfg(test)]
mod teach_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod transaction_tests;
