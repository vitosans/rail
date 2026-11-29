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
