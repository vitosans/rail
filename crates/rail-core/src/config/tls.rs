//! How an IMAP or SMTP connection uses TLS: the mode an account names (`imap_tls`,
//! `smtp_tls`) and what it means for a connection to a given port.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// TLS configuration mode for IMAP and SMTP connections.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    /// TLS is required and the port says how: implicit on 993 (IMAP) and 465 (SMTP),
    /// STARTTLS on any other.
    #[default]
    Required,
    /// TLS from the first byte, on whatever port is configured.
    Implicit,
    /// Connect in clear and upgrade with STARTTLS, on whatever port is configured. Never
    /// goes on without TLS.
    StartTls,
    /// Behaves like `Required`.
    Opportunistic,
    /// No TLS: the password and the mail travel in clear text.
    Off,
}

/// How a connection begins, once the mode and the port have been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsStart {
    /// TLS from the first byte.
    Implicit,
    /// In clear until the STARTTLS upgrade, which must succeed before any login.
    StartTls,
    /// In clear throughout (`off`).
    Clear,
}

impl TlsMode {
    /// Every mode, in the order the documentation lists them.
    pub const ALL: [Self; 5] = [
        Self::Required,
        Self::Implicit,
        Self::StartTls,
        Self::Opportunistic,
        Self::Off,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Implicit => "implicit",
            Self::StartTls => "starttls",
            Self::Opportunistic => "opportunistic",
            Self::Off => "off",
        }
    }

    /// The mode `text` names, or a refusal that lists the valid names.
    pub fn parse(text: &str) -> Result<Self, String> {
        let wanted = text.trim().to_ascii_lowercase();
        (Self::ALL.into_iter())
            .find(|mode| mode.as_str() == wanted)
            .ok_or_else(|| {
                let valid = Self::ALL.map(Self::as_str).join(", ");
                format!("unknown TLS mode; use one of: {valid}")
            })
    }

    /// How a connection to `port` begins. `implicit_port` is the protocol's implicit-TLS
    /// port (993 for IMAP, 465 for SMTP), which only `required` and `opportunistic` read.
    pub fn start(self, port: u16, implicit_port: u16) -> TlsStart {
        match self {
            Self::Implicit => TlsStart::Implicit,
            Self::StartTls => TlsStart::StartTls,
            Self::Off => TlsStart::Clear,
            Self::Required | Self::Opportunistic if port == implicit_port => TlsStart::Implicit,
            Self::Required | Self::Opportunistic => TlsStart::StartTls,
        }
    }

    /// Whether a connection with no port configured uses the implicit-TLS port.
    pub fn defaults_to_implicit_port(self) -> bool {
        matches!(self, Self::Required | Self::Implicit)
    }
}
