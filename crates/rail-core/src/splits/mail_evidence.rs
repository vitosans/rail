//! Factual categories for a received message.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MailEvidence {
    ActiveIncident = 1,
    Drill = 2,
    Recovery = 3,
    Promotion = 4,
    Publication = 5,
    Transactional = 6,
    Personal = 7,
    #[default]
    Unknown = 0,
}

impl MailEvidence {
    pub(crate) const ALL: [Self; 8] = [
        Self::ActiveIncident,
        Self::Drill,
        Self::Recovery,
        Self::Promotion,
        Self::Publication,
        Self::Transactional,
        Self::Personal,
        Self::Unknown,
    ];

    /// Stable ID shared by the SQLite cache and the compact local feature encoding.
    pub(crate) const fn code(self) -> u8 {
        self as u8
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.code() == code)
    }
}
