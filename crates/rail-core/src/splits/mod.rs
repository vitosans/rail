//! Split inbox configuration, routing policy, and wire data types.

pub mod hosted_consent;
pub mod input;
pub mod jev;
mod mail_evidence;
mod model;
mod normalize;
pub mod personalization;
mod resolve;
pub mod service;
pub mod setup;

pub use input::{canonical_input, definition_hash, question_hash};
pub use mail_evidence::MailEvidence;
pub use model::*;
pub(crate) use normalize::normalize_mailbox;
pub use normalize::{AddressError, normalize_sender};
pub(crate) use resolve::resolve_with_filter_mode;
pub use resolve::{remains_unsorted, resolve_split};

#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod jev_tests;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod normalize_tests;
#[cfg(test)]
mod resolve_tests;
#[cfg(test)]
mod service_test_support;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod setup_tests;
