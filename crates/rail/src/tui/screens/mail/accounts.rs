//! The configured accounts as the screens show them: label, address, kind and colour.

use rail_core::config::{AccountKind, Config};
use ratatui::style::Color;
use unicode_segmentation::UnicodeSegmentation;

/// One configured account, in `config.toml`'s order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountEntry {
    pub name: String,
    /// What the screen calls the account: `label` from config when set and not blank, else
    /// `name`. Outside text (the user's config): escaped when drawn.
    pub label: String,
    pub address: String,
    pub kind: AccountKind,
    /// `None` takes the theme's colour by position.
    pub color: Option<Color>,
}

impl AccountEntry {
    /// The sidebar badge's letter: the label's first character, upper-cased, escaped and cut to
    /// one cell.
    pub fn badge(&self) -> String {
        let first = self.label.graphemes(true).next().unwrap_or_default();
        crate::tui::text::fit(&first.to_uppercase(), 1)
    }

    /// The configured accounts; `color` read as a ratatui colour name or `#rrggbb`, else `None`
    /// (the theme's colour by position).
    pub fn from_config(config: &Config) -> Vec<AccountEntry> {
        config
            .accounts
            .iter()
            .map(|account| AccountEntry {
                name: account.name.clone(),
                label: account
                    .label
                    .clone()
                    .filter(|l| !l.trim().is_empty())
                    .unwrap_or_else(|| account.name.clone()),
                address: account.address.to_ascii_lowercase(),
                kind: account.kind,
                color: account
                    .color
                    .as_deref()
                    .and_then(|c| c.parse::<Color>().ok()),
            })
            .collect()
    }
}
