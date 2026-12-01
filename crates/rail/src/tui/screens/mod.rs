//! Full-screen views: the wizard, and the session holding the mail and calendar screens.

pub mod calendar;
pub mod compose;
pub mod mail;
pub mod reader;
pub mod session;
#[cfg(test)]
mod session_tests;
pub mod wizard;
mod wizard_view;
