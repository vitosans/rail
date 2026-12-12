//! The calendar: the types its providers, store and operations share.

pub mod change;
#[cfg(test)]
mod change_event_tests;
#[cfg(test)]
mod change_tests;
pub mod event;
pub mod event_rules;
#[cfg(test)]
mod event_rules_guest_tests;
#[cfg(test)]
mod event_rules_tests;
#[cfg(test)]
mod event_tests;
pub mod field_check;
#[cfg(test)]
mod field_check_tests;
pub(crate) mod ics;
#[cfg(test)]
mod ics_tests;
pub(crate) mod imip;
#[cfg(test)]
mod imip_tests;
pub mod invitation;
pub mod model;
pub mod provider_rules;
#[cfg(test)]
mod provider_rules_tests;
