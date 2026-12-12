//! Full-screen views: the wizard, and the session holding the mail and calendar screens.

pub mod calendar;
pub mod compose;
pub mod jev_setup;
pub(crate) mod jev_setup_effects;
#[cfg(test)]
pub(crate) mod jev_setup_ipc_transport;
#[cfg(test)]
mod jev_setup_tests;
mod jev_setup_view;
pub mod mail;
pub mod reader;
pub mod session;
#[cfg(test)]
mod session_tests;
pub mod wizard;
mod wizard_view;
