//! The rich text of an HTML body: runs of one style each, the addresses of its link markers
//! and the images beside them (see the parent module's documentation).

use std::fmt;

use super::{Image, render, tree};

/// How a stretch of text is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub strong: bool,
    pub emphasis: bool,
    pub link: bool,
    pub quote: bool,
    /// Layout row (document order, starting at 1) and zero-based column. A singleton
    /// wrapper inside a wider row shares its enclosing column.
    pub cell: Option<(u32, u8)>,
    /// Solid paint of the cell, before any descendant overrides.
    pub cell_background: Option<[u8; 3]>,
    /// Solid paint of the enclosing layout column, including below a shorter nested table.
    pub column_background: Option<[u8; 3]>,
    pub background: Option<[u8; 3]>,
    pub foreground: Option<[u8; 3]>,
    /// Hidden text stays in the runs, marked, and in the link numbering: the reader drops it.
    pub hidden: bool,
}

impl Style {
    pub const PLAIN: Self = Self {
        strong: false,
        emphasis: false,
        link: false,
        quote: false,
        cell: None,
        cell_background: None,
        column_background: None,
        background: None,
        foreground: None,
        hidden: false,
    };

    /// A collapsed space shares only the styling that continues across it.
    pub(super) fn shared(self, next: Self) -> Self {
        Self {
            strong: self.strong && next.strong,
            emphasis: self.emphasis && next.emphasis,
            link: self.link && next.link,
            quote: self.quote && next.quote,
            cell: self.cell.filter(|_| self.cell == next.cell),
            cell_background: self.cell_background.filter(|_| self.cell == next.cell),
            column_background: self.column_background.filter(|_| self.cell == next.cell),
            background: self
                .background
                .filter(|_| self.background == next.background),
            foreground: self
                .foreground
                .filter(|_| self.foreground == next.foreground),
            hidden: self.hidden && next.hidden,
        }
    }
}

/// A stretch of text in one style.
#[derive(Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

/// Why an HTML body has no rich text: the reader shows its stored plain text and says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// A cost cap was passed: bytes, attributes on one tag, nodes, depth or work.
    Cap,
    /// The HTML parser panicked.
    Panic,
    /// The parser is known to differ from browsers at a tag of this body.
    Deviation,
}

/// A body's rich text as styled runs, with the addresses its own `[n]` markers stand for
/// (link `n` is `links[n - 1]`, numbered by first appearance in these runs) and its images.
/// It is not the stored body text: malformed HTML may read differently in the two.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Styled {
    pub runs: Vec<Run>,
    pub links: Vec<String>,
    pub images: Vec<Image>,
    /// A hidden element still open at the end of the body has nonblank text in it.
    pub hidden_text_at_eof: bool,
    /// Set when the rich text could not be trusted; `runs`, `links` and `images` are empty.
    pub fallback: Option<Fallback>,
}

/// Its length and style only: the text is mail, which must never reach a log.
impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Run")
            .field("len", &self.text.len())
            .field("style", &self.style)
            .finish()
    }
}

/// Counts, styles and places only, as `Run`'s and `Image`'s.
impl fmt::Debug for Styled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Styled")
            .field("runs", &self.runs)
            .field("links", &self.links.len())
            .field("images", &self.images)
            .field("hidden_text_at_eof", &self.hidden_text_at_eof)
            .field("fallback", &self.fallback)
            .finish()
    }
}

/// `html` as the rich reader shows it (see the module documentation): control and format
/// characters removed as from stored body text, hidden text marked, hidden pictures left out.
pub fn html_styled(html: &str) -> Styled {
    match tree::parse(html) {
        Ok(tree) => render::render(&tree),
        Err(why) => Styled {
            fallback: Some(why),
            ..Styled::default()
        },
    }
}
