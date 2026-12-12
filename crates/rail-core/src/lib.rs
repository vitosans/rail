//! Rail core: everything that is not the terminal UI.

pub mod accounts;
pub mod actions;
pub mod auth;
pub mod calendar;
pub mod config;
pub mod daemon;
pub mod doctor;
pub mod error;
pub mod guarded;
pub mod guide;
pub mod onboarding;
pub mod ops;
pub mod paths;
pub mod provider;
pub mod splits;
pub mod store;
pub mod sync;

#[cfg(test)]
pub(crate) mod test_support;
