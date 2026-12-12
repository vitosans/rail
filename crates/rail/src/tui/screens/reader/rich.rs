//! An HTML body in rich mode (`rich_html`): the scanner's styled runs (`html_styled`, the same
//! text Rail stores) as reader lines, each stretch in its style. Quoted runs fold as a plain
//! body's do: a line is quoted when its first visible stretch is in a `blockquote` or its text
//! starts with `>`. Every outside string is escaped before it is measured or wrapped. With
//! images on, each picture (`pictures`) stands where the mail puts it, breaking the line it
//! falls in: its rows once it is decoded, `[image: alt]` until then (a remote one without alt
//! text, often a tracking pixel, takes no room). While a thread's remote pictures are held
//! back, a body that has some starts with a hint naming the keys that load them.

mod table;
#[cfg(test)]
mod table_nested_tests;
#[cfg(test)]
mod table_tests;

use std::collections::HashSet;
use std::fmt;

use rail_core::provider::gmail::TRUNCATED_MARKER;
use rail_core::provider::html::{Run, Style, html_styled};
use rail_core::store::view::MAX_SHOWN_BODY_CHARS;

use super::lines::{LineKind, ReaderLine, Tone, status, tag};
use super::pictures::{self, Inline, Picture, Pictures, Source};
use crate::tui::text::{QUOTE_FOLD_MIN, escape, fit, fold_label, wrap_markers};

/// For one table row: the cell of a wider row it is nested in, with the paint of the cell
/// directly holding it.
pub type Enclosing = Option<((u32, u8), Option<[u8; 3]>)>;

/// A message's HTML part as styled runs, cut to `MAX_SHOWN_BODY_CHARS` as the plain text is.
#[derive(Clone, PartialEq, Eq)]
pub struct RichBody {
    pub runs: Vec<Run>,
    /// Longer than `MAX_SHOWN_BODY_CHARS`.
    pub cut: bool,
    /// Its `cid:` pictures, in order, each before run `at`.
    pub pictures: Vec<Inline>,
    /// An unclosed hidden element suppressed text through the end of the HTML part.
    pub(super) hidden_text_at_eof: bool,
    /// For each table row, the column of a wider row it is nested in (`Styled::enclosing`),
    /// with the paint of the cell directly holding it (`Styled::holder_paint`).
    pub enclosing: Vec<Enclosing>,
}

/// Sizes only: the runs are mail text, which must never reach a log.
impl fmt::Debug for RichBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RichBody")
            .field("runs", &self.runs.len())
            .field("cut", &self.cut)
            .field("pictures", &self.pictures.len())
            .field("hidden_text_at_eof", &self.hidden_text_at_eof)
            .field("enclosing", &self.enclosing.len())
            .finish()
    }
}

/// `html` scanned for the reader.
pub fn from_html(html: &str) -> RichBody {
    let styled = html_styled(html);
    let mut runs = styled.runs;
    let (mut left, mut keep, mut cut) = (MAX_SHOWN_BODY_CHARS, runs.len(), false);
    for (index, run) in runs.iter_mut().enumerate() {
        let chars = run.text.chars().count();
        if chars <= left {
            left -= chars;
            continue;
        }
        if let Some((at, _)) = run.text.char_indices().nth(left) {
            run.text.truncate(at);
        }
        (keep, cut) = (index + 1, true);
        break;
    }
    runs.truncate(keep);
    runs.retain(|r| !r.text.is_empty());
    let mut pictures = pictures::inline(styled.images);
    pictures.retain(|p| p.at <= runs.len());
    let holder = |row: usize| styled.holder_paint.get(row).copied().flatten();
    let enclosing = (styled.enclosing.iter().enumerate())
        .map(|(row, cell)| cell.map(|cell| (cell, holder(row))))
        .collect();
    RichBody {
        runs,
        cut,
        pictures,
        hidden_text_at_eof: styled.hidden_text_at_eof,
        enclosing,
    }
}

/// What placing pictures takes: the pictures read so far by (message id, source), the
/// terminal cell's size in pixels, this message's id, and the hint while its remote pictures
/// are held back.
pub(super) struct Placing<'a> {
    pub states: &'a Pictures,
    pub font: (u16, u16),
    pub message_id: i64,
    pub remote_hint: Option<&'a str>,
}

impl RichBody {
    /// The body with the note that Rail kept only the first 10 MiB, unstyled, when the stored
    /// text `stored` ends with it: the scanner never writes it, and the runs joined stay the
    /// stored text.
    pub(super) fn noting_cut(mut self, stored: &str) -> Self {
        if !self.cut && stored.ends_with(TRUNCATED_MARKER) {
            self.runs.push(Run {
                text: TRUNCATED_MARKER.into(),
                style: Style::PLAIN,
            });
        }
        self
    }
}

/// One line of the body: its stretches, unescaped.
type Segments = Vec<(String, Style)>;

/// The stored lines drawn by a rich line. Hidden HTML may contain line breaks of its own.
type SourceRange = (usize, usize);
type Line = (Segments, SourceRange);

/// A line of the body, or picture `n` of `RichBody::pictures`.
enum Item {
    Line(Line),
    Picture(usize),
}

/// A line, a run of at least `QUOTE_FOLD_MIN` quoted lines (as `text::blocks`), or a picture.
enum Block {
    Line(Line),
    Quote(Vec<Line>),
    Picture(usize),
}

/// `body`'s lines at `width`, for message `index`; `unfolded` holds the open folds, and
/// `placing` is `None` with images off. Pictures are not counted as blocks, so turning images
/// on or off leaves the folds where they were.
pub(super) fn lines(
    out: &mut Vec<ReaderLine>,
    index: usize,
    body: &RichBody,
    unfolded: &HashSet<(usize, usize)>,
    width: usize,
    placing: Option<&Placing<'_>>,
) {
    let shown: &[Inline] = if placing.is_some() {
        &body.pictures
    } else {
        &[]
    };
    let held = placing
        .and_then(|p| p.remote_hint)
        .filter(|_| shown.iter().any(|p| matches!(p.source, Source::Remote(_))));
    if let Some(hint) = held {
        let hint = escape(hint);
        let kind = LineKind::Body { message: index };
        out.push(ReaderLine::one(kind, fit(&hint, width), Tone::Muted));
    }
    let layout = Layout {
        index,
        shown,
        unfolded,
        placing,
        enclosing: &body.enclosing,
    };
    table::render(out, &layout, blocks(&body.runs, shown), width);
    if body.hidden_text_at_eof {
        status(out, index, "Hidden text omitted", Tone::Muted, width);
    }
}

struct Layout<'a> {
    index: usize,
    shown: &'a [Inline],
    unfolded: &'a HashSet<(usize, usize)>,
    placing: Option<&'a Placing<'a>>,
    enclosing: &'a [Enclosing],
}

impl Layout<'_> {
    fn block(&self, out: &mut Vec<ReaderLine>, number: usize, block: &Block, width: usize) {
        if let Block::Picture(n) = block {
            if let Some(placing) = self.placing {
                picture(out, self.index, *n, &self.shown[*n], placing, width);
            }
        } else {
            text_block(out, self.index, number, block, self.unfolded, width);
        }
    }
}

fn text_block(
    out: &mut Vec<ReaderLine>,
    index: usize,
    block_index: usize,
    block: &Block,
    unfolded: &HashSet<(usize, usize)>,
    width: usize,
) {
    match block {
        Block::Line((segments, source)) => {
            push_rows(
                out,
                LineKind::Body { message: index },
                segments,
                width,
                *source,
            );
        }
        Block::Quote(rows) if unfolded.contains(&(index, block_index)) => {
            let kind = LineKind::Quote {
                message: index,
                block: block_index,
            };
            for (segments, source) in rows {
                push_rows(out, kind, segments, width, *source);
            }
        }
        Block::Quote(rows) => {
            let kind = LineKind::Fold {
                message: index,
                block: block_index,
            };
            let label = fit(&fold_label(rows.len()), width);
            out.push(ReaderLine::one(kind, label, Tone::Muted));
            if let (Some((_, first)), Some((_, last))) = (rows.first(), rows.last()) {
                let from = out.len() - 1;
                tag(&mut out[from..], first.0, last.1);
            }
        }
        Block::Picture(_) => {}
    }
}

/// Picture `n`: its rows once decoded (none for one too small to show), else its placeholder.
fn picture(
    out: &mut Vec<ReaderLine>,
    index: usize,
    n: usize,
    inline: &Inline,
    placing: &Placing<'_>,
    width: usize,
) {
    let key = (placing.message_id, inline.source.clone());
    if let Some(Picture::Ready(decoded)) = placing.states.get(&key) {
        let natural = decoded.natural;
        let declared = (inline.width, inline.height);
        let columns = u16::try_from(width).unwrap_or(u16::MAX);
        let Some((cols, rows)) = pictures::fit(natural, declared, columns, placing.font) else {
            return;
        };
        for row in 0..rows {
            let kind = LineKind::Picture {
                message: index,
                picture: n,
                row,
                cols,
                rows,
            };
            out.push(ReaderLine::one(kind, String::new(), Tone::Plain));
        }
        return;
    }
    let label = if matches!(placing.states.get(&key), Some(Picture::Failed))
        && matches!(inline.source, Source::Remote(_))
    {
        if inline.alt.is_empty() {
            "[image unavailable]".to_string()
        } else {
            format!("[image unavailable: {}]", inline.alt)
        }
    } else if inline.alt.is_empty() && matches!(inline.source, Source::Remote(_)) {
        return;
    } else if inline.alt.is_empty() {
        "[image]".to_string()
    } else {
        format!("[image: {}]", inline.alt)
    };
    let kind = LineKind::Body { message: index };
    out.push(ReaderLine::one(kind, fit(&label, width), Tone::Muted));
}

/// The runs split at line breaks and pictures, and grouped into blocks.
fn blocks(runs: &[Run], pictures: &[Inline]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut quoted: Vec<Line> = Vec::new();
    for item in split(runs, pictures) {
        let line = match item {
            Item::Line(line) => line,
            Item::Picture(n) => {
                end_quote(&mut out, &mut quoted);
                out.push(Block::Picture(n));
                continue;
            }
        };
        if is_quoted(&line.0) {
            quoted.push(line);
            continue;
        }
        end_quote(&mut out, &mut quoted);
        out.push(Block::Line(line));
    }
    end_quote(&mut out, &mut quoted);
    out
}

fn end_quote(out: &mut Vec<Block>, quoted: &mut Vec<Line>) {
    if quoted.len() >= QUOTE_FOLD_MIN {
        out.push(Block::Quote(std::mem::take(quoted)));
    } else {
        out.extend(quoted.drain(..).map(Block::Line));
    }
}

/// The runs as lines, with each picture where it stood: a picture inside a line ends it.
/// Hidden text takes no room. The scanner leaves visible only the line breaks the body has
/// without its hidden content (`html_styled`), so the visible runs alone make the lines.
fn split(runs: &[Run], pictures: &[Inline]) -> Vec<Item> {
    let mut lines = Splitting::default();
    let mut pending = pictures.iter().enumerate().peekable();
    for (k, run) in runs.iter().enumerate() {
        while let Some((index, picture)) = pending.next_if(|(_, p)| p.at <= k) {
            lines.picture(index, picture.cell);
        }
        for (n, piece) in run.text.split('\n').enumerate() {
            if n > 0 {
                lines.line_break(run.style);
            }
            if !piece.is_empty() {
                lines.text(piece, run.style);
            }
        }
    }
    for (index, picture) in pending {
        lines.picture(index, picture.cell);
    }
    lines.finish()
}

/// `split`'s state: the items so far, the line being built and the stored lines it spans
/// (`first` to `source`), whether the last text or break read was hidden, and the table cell
/// of the last visible text or picture.
#[derive(Default)]
struct Splitting {
    items: Vec<Item>,
    current: Segments,
    first: usize,
    source: usize,
    hidden: bool,
    cell: Option<(u32, u8)>,
}

impl Splitting {
    fn end_line(&mut self) {
        let range = (self.first, self.source + 1);
        let segments = std::mem::take(&mut self.current);
        self.items.push(Item::Line((segments, range)));
    }

    /// Picture `index`, in table cell `cell`, ending the line it falls in.
    fn picture(&mut self, index: usize, cell: Option<(u32, u8)>) {
        if !self.current.is_empty() {
            self.end_line();
        }
        self.items.push(Item::Picture(index));
        self.cell = cell;
    }

    /// A visible break, in `style`, ends the line, blank or not; a blank line inside a painted
    /// table cell, after text or a picture of that cell, keeps the break's style, so it still
    /// paints the cell's background. A hidden one only moves on a stored line: the line it
    /// falls in draws the stored lines on both sides, and a blank line after it the hidden ones
    /// before it.
    fn line_break(&mut self, style: Style) {
        self.hidden = style.hidden;
        if !self.hidden {
            if self.current.is_empty() && style.cell_background.is_some() && style.cell == self.cell
            {
                self.current.push((String::new(), style));
            }
            self.end_line();
            self.first = self.source + 1;
        }
        self.source += 1;
    }

    fn text(&mut self, piece: &str, style: Style) {
        self.hidden = style.hidden;
        if self.hidden {
            return;
        }
        if self.current.is_empty() {
            self.first = self.source;
        }
        self.cell = style.cell;
        self.current.push((piece.to_string(), style));
    }

    /// The items with the last line, unless a picture already ended it or it is only hidden
    /// text.
    fn finish(mut self) -> Vec<Item> {
        let after_picture = matches!(self.items.last(), Some(Item::Picture(_)));
        if !self.current.is_empty() || (!self.hidden && !after_picture) {
            self.end_line();
        }
        self.items
    }
}

/// The first visible stretch is in a `blockquote`, or the text starts with `>`.
fn is_quoted(line: &Segments) -> bool {
    line.iter()
        .map(|(text, style)| (text.trim_start_matches([' ', '\t']), style))
        .find(|(text, _)| !text.is_empty())
        .is_some_and(|(text, style)| style.quote || text.starts_with('>'))
}

/// `segments` escaped and wrapped to `width`, each row keeping each character's style.
/// `wrap` only drops spaces, so every character of a row is found, in order, in the line.
/// The rows draw the stored text's line `source`.
fn push_rows(
    out: &mut Vec<ReaderLine>,
    kind: LineKind,
    segments: &Segments,
    width: usize,
    source: SourceRange,
) {
    let from = out.len();
    let escaped: Vec<(String, Tone)> = segments
        .iter()
        .map(|(text, style)| {
            let mut style = *style;
            style.quote |= matches!(kind, LineKind::Quote { .. });
            (escape(text), tone(style))
        })
        .collect();
    let chars: Vec<(char, Tone)> = escaped
        .iter()
        .flat_map(|(text, tone)| text.chars().map(move |c| (c, *tone)))
        .collect();
    let line: String = escaped.iter().map(|(text, _)| text.as_str()).collect();
    let mut at = 0;
    for row in wrap_markers(&line, width) {
        let mut parts: Vec<(String, Tone)> = Vec::new();
        for c in row.chars() {
            while chars.get(at).is_some_and(|&(found, _)| found != c) {
                at += 1;
            }
            let tone = chars.get(at).map_or(Tone::Plain, |&(_, tone)| tone);
            at += 1;
            match parts.last_mut() {
                Some((text, last)) if *last == tone => text.push(c),
                _ => parts.push((c.to_string(), tone)),
            }
        }
        out.push(ReaderLine::of(kind, parts));
    }
    tag(&mut out[from..], source.0, source.1);
}

/// Plain text in the body's own tone, anything else in its style.
fn tone(style: Style) -> Tone {
    if style == Style::PLAIN {
        Tone::Plain
    } else {
        Tone::Rich(style)
    }
}
