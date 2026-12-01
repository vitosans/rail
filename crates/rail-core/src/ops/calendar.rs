//! The calendar's operations: `calendar.enable.begin` and `calendar.disable` turn an account's
//! calendar on and off.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::yes;

/// `calendar.enable.begin`: sign the account in again with the calendar permissions added,
/// then turn its calendar on. Answers a `BeginResponse`; the outcome is a `LoggedIn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarEnableRequest {
    /// The account's name or address, matched without regard to case.
    pub account: String,
    /// Try to open the sign-in page in the browser. The URL is returned either way.
    #[serde(default = "yes")]
    pub open_browser: bool,
}

/// `calendar.disable`: turn an account's calendar off and remove its stored calendars and
/// events. The tokens and the provider's grant stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarDisableRequest {
    /// The account's name or address, matched without regard to case.
    pub account: String,
}

/// The account whose calendar is now off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarDisableResponse {
    /// The account's name, as `config.toml` has it.
    pub account: String,
}
