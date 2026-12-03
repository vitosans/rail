//! The calendar: the types its providers, store and operations share.

pub mod change;
pub(crate) mod ics;
#[cfg(test)]
mod ics_tests;
pub mod invitation;
pub mod model;
