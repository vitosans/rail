//! Split inbox configuration, routing policy, and wire data types.

mod mail_evidence;
mod model;
mod normalize;
mod resolve;

pub use mail_evidence::MailEvidence;
pub use model::*;
pub(crate) use normalize::normalize_mailbox;
pub use normalize::{AddressError, normalize_sender};
pub use resolve::{remains_unsorted, resolve_split, resolve_with_filter_mode};

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod normalize_tests;
#[cfg(test)]
mod resolve_tests;
