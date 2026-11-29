//! Full-screen views. The wizard now; the mail views in Phase 4.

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
pub mod wizard;
mod wizard_view;
