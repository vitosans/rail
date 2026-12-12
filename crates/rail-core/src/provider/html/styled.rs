//! The styled scan's output: the text as runs of one style each, and the images beside them
//! (see the parent module's documentation).

use std::fmt;

use super::{Image, Scanned, scan};
use crate::provider::gmail::body::clean;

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
    /// Hidden text remains in the stored body and in the link numbering.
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

/// A body's text as styled runs, with the addresses its `[n]` markers stand for (link `n` is
/// `links[n - 1]`) and its images. The runs joined are the body text Rail stores for the same
/// HTML.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Styled {
    pub runs: Vec<Run>,
    pub links: Vec<String>,
    pub images: Vec<Image>,
    /// An unclosed hidden element suppressed nonblank text through the end of the body.
    pub hidden_text_at_eof: bool,
    /// For layout row `n`, entry `n - 1`: the cell of a wider row that this wider row sits
    /// in, single-cell wrappers between them skipped. Empty when no table nests in another.
    pub enclosing: Vec<Option<(u32, u8)>>,
    /// For layout row `n`, entry `n - 1`: the paint of the cell directly holding the row (its
    /// `Style::cell_background`), a single-cell wrapper's own where `enclosing` skips it.
    /// Empty when no row sits in a painted cell.
    pub holder_paint: Vec<Option<[u8; 3]>>,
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
            .field("enclosing", &self.enclosing.len())
            .field("holder_paint", &self.holder_paint.len())
            .finish()
    }
}

/// `html` as styled runs (see the module documentation), each cleaned of control and format
/// characters as stored body text is.
pub fn html_styled(html: &str) -> Styled {
    let Scanned {
        out,
        links,
        starts,
        images,
        hidden_text_at_eof,
        enclosing,
        holder_paint,
    } = scan(html, true);
    let mut runs: Vec<Run> = Vec::with_capacity(starts.len());
    let mut images = images.into_iter().peekable();
    let mut placed = Vec::new();
    for (index, &(start, style)) in starts.iter().enumerate() {
        // An image splits the runs where it stood, so it lands before this run's text.
        while let Some((_, image)) = images.next_if(|&(at, _)| at <= start) {
            placed.push(Image {
                at: runs.len(),
                ..image
            });
        }
        let end = starts.get(index + 1).map_or(out.len(), |&(next, _)| next);
        let text = clean(&String::from_utf8_lossy(&out[start.min(end)..end]));
        if !text.is_empty() {
            runs.push(Run { text, style });
        }
    }
    let end = runs.len();
    placed.extend(images.map(|(_, image)| Image { at: end, ..image }));
    Styled {
        runs,
        links,
        images: placed,
        hidden_text_at_eof,
        enclosing,
        holder_paint,
    }
}
