//! The calendar: the types its providers, store and operations share.

pub mod change;
#[cfg(test)]
mod change_tests;
pub(crate) mod ics;
#[cfg(test)]
mod ics_tests;
pub(crate) mod imip;
#[cfg(test)]
mod imip_tests;
pub mod invitation;
pub mod model;
