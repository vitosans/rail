//! The reader's line types and the parts of an open message at one width: its header fields,
//! its body (wrapped, quote runs folded, link markers as written) and its attachments line;
//! `cards.rs` puts the thread together. Every outside string is escaped (by `fit`, `wrap` of
//! escaped text, or `escape`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rail_core::config::ThreadOrder;
use rail_core::provider::Mailbox;
use rail_core::provider::html::Style;
use rail_core::store::view::{BodyState, MessageView, ThreadDetail};

use super::ReaderAccount;
use super::pictures::{Pictures, trusts};
use super::rich::{self, Placing, RichBody};
use crate::tui::clock::Clock;
use crate::tui::screens::mail::Glyphs;
use crate::tui::text::{Block, blocks, escape, expand_tabs, fit, fold_label, wrap};

/// What a line belongs to, for the cursor's keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// A thread-wide note: the left-out count, or an empty thread's subject.
    Note,
    /// The title block's subject, sender and recipients lines, on the newest message.
    Title {
        message: usize,
    },
    /// An older message's card line.
    Card {
        message: usize,
    },
    /// A collapsed message's preview.
    Preview {
        message: usize,
    },
    Field {
        message: usize,
    },
    /// A row of the invitation an open message carries, above its body.
    Invitation {
        message: usize,
    },
    Body {
        message: usize,
    },
    Fold {
        message: usize,
        block: usize,
    },
    Quote {
        message: usize,
        block: usize,
    },
    Status {
        message: usize,
    },
    /// Row `row` of picture `picture` of a rich body, `cols` by `rows` cells; the view draws
    /// the picture over these rows.
    Picture {
        message: usize,
        picture: usize,
        row: u16,
        cols: u16,
        rows: u16,
    },
    /// A rule between the title block, the newest message and the cards.
    Rule,
    Gap,
}

impl LineKind {
    pub fn message(self) -> Option<usize> {
        match self {
            Self::Title { message }
            | Self::Card { message }
            | Self::Preview { message }
            | Self::Field { message }
            | Self::Invitation { message }
            | Self::Body { message }
            | Self::Fold { message, .. }
            | Self::Quote { message, .. }
            | Self::Status { message }
            | Self::Picture { message, .. } => Some(message),
            Self::Note | Self::Rule | Self::Gap => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Strong,
    Muted,
    Quote,
    Error,
    /// The subject: the accent colour, bold.
    Accent,
    /// The account's badge: black on the account's colour.
    Badge,
    /// A card's number: the text colour on the border colour.
    Number,
    /// A stretch of an HTML body in rich mode, in its style.
    Rich(Style),
}

/// A picture crossing this body row, in terminal cells relative to the reader pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RowPicture {
    pub(super) picture: usize,
    pub(super) x: u16,
    pub(super) row: u16,
    pub(super) cols: u16,
    pub(super) rows: u16,
}

/// One line, escaped and at most the width it was built for: segments, each drawn in its tone,
/// and their concatenation (what `fit`, `markers` and the tests read). `one` and `of` are the
/// only builders, so the text cannot drift from the segments. It holds mail text, so it is
/// never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ReaderLine {
    pub kind: LineKind,
    text: String,
    segments: Vec<(String, Tone)>,
    /// The body lines it draws, as `source` says.
    source: Option<(usize, usize)>,
    /// Other stored lines appearing alongside the primary source in adjacent cells.
    pub(super) extra_sources: Vec<(usize, usize)>,
    pub(super) images: Vec<RowPicture>,
    /// Solid backgrounds under the text, as (column, width, RGB).
    pub(super) fills: Vec<(u16, u16, [u8; 3])>,
}

impl ReaderLine {
    /// A line in one tone.
    pub fn one(kind: LineKind, text: String, tone: Tone) -> Self {
        Self {
            kind,
            segments: vec![(text.clone(), tone)],
            text,
            source: None,
            extra_sources: Vec::new(),
            images: Vec::new(),
            fills: Vec::new(),
        }
    }

    /// A line of segments, the empty ones dropped; `text` is their concatenation.
    pub fn of(kind: LineKind, segments: Vec<(String, Tone)>) -> Self {
        let segments: Vec<(String, Tone)> = segments
            .into_iter()
            .filter(|(text, _)| !text.is_empty())
            .collect();
        let text = segments.iter().map(|(text, _)| text.as_str()).collect();
        Self {
            kind,
            text,
            segments,
            source: None,
            extra_sources: Vec::new(),
            images: Vec::new(),
            fills: Vec::new(),
        }
    }

    /// The segments joined.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Each segment and its tone.
    pub fn segments(&self) -> &[(String, Tone)] {
        &self.segments
    }

    /// The standalone picture on its own row or every picture in a composed table row.
    pub(super) fn pictures(&self) -> impl Iterator<Item = RowPicture> + '_ {
        let standalone = match self.kind {
            LineKind::Picture {
                picture,
                row,
                cols,
                rows,
                ..
            } => Some(RowPicture {
                picture,
                x: 0,
                row,
                cols,
                rows,
            }),
            _ => None,
        };
        standalone.into_iter().chain(self.images.iter().copied())
    }

    /// For a body line, the stored text's lines it draws, `(first, end)`: a wrapped row its
    /// line's, a fold the run it hides. The same text in plain and rich mode, so the cursor
    /// finds its place again when the layout changes.
    pub fn source(&self) -> Option<(usize, usize)> {
        self.source
    }

    /// Whether this visual row includes the given stored body line.
    pub(super) fn draws_source(&self, line: usize) -> bool {
        self.source
            .iter()
            .chain(&self.extra_sources)
            .any(|&(start, end)| (start..end).contains(&line))
    }
}

/// Every line in `lines` drawn from the stored text's lines `first..end`.
pub(super) fn tag(lines: &mut [ReaderLine], first: usize, end: usize) {
    for line in lines {
        line.source = Some((first, end));
    }
}

impl std::fmt::Debug for ReaderLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tones: Vec<Tone> = self.segments.iter().map(|(_, tone)| *tone).collect();
        f.debug_struct("ReaderLine")
            .field("kind", &self.kind)
            .field("tones", &tones)
            .finish_non_exhaustive()
    }
}

/// What the lines depend on besides the thread.
pub(super) struct State<'a> {
    pub expanded: &'a [bool],
    pub unfolded: &'a HashSet<(usize, usize)>,
    pub fetching: &'a HashSet<i64>,
    pub errors: &'a HashMap<i64, String>,
    /// Message ids unread when the thread was opened: their cards' senders are bold.
    pub unread: &'a HashSet<i64>,
    pub clock: &'a Clock,
    pub glyphs: &'a Glyphs,
    /// The thread's account, for the title block's badge and label.
    pub account: &'a ReaderAccount,
    /// `h`: every open message shows its header fields.
    pub headers: bool,
    /// How the older messages run.
    pub order: ThreadOrder,
    /// A failed re-read's error (escaped), drawn in place of the subject.
    pub read_error: Option<&'a str>,
    /// In rich mode, the HTML bodies read so far by message id; `None` in plain mode.
    pub rich: Option<&'a HashMap<i64, Rc<RichBody>>>,
    /// With images on, the pictures read so far by (message id, source) and the terminal
    /// cell's size in pixels; `None` with images off.
    pub pictures: Option<(&'a Pictures, (u16, u16))>,
    /// While the thread's remote pictures are held back: the hint, and the senders whose
    /// messages need none.
    pub remote_held: Option<HeldPictures<'a>>,
    /// What follows an invitation's waiting answer, in parentheses; nothing when `None`.
    pub answer_hint: Option<&'a super::invitation::AnswerHint>,
}

#[derive(Clone, Copy)]
pub(super) struct HeldPictures<'a> {
    pub hint: &'a str,
    pub trusted: &'a HashSet<String>,
    pub released: &'a HashSet<i64>,
}

fn line(kind: LineKind, text: String, tone: Tone) -> ReaderLine {
    ReaderLine::one(kind, text, tone)
}

/// A mailbox's name, or its address when it has none.
pub(super) fn display_name(mailbox: &Mailbox) -> String {
    match mailbox.name.as_deref() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => mailbox.address.clone(),
    }
}

/// `Name <address>` (or the address) for each mailbox, joined.
fn mailboxes(people: &[Mailbox]) -> String {
    people
        .iter()
        .map(|p| match display_name(p) {
            name if name == p.address => name,
            name => format!("{name} <{}>", p.address),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn sender(message: &MessageView) -> String {
    message
        .from
        .first()
        .map_or_else(|| "(no sender)".to_string(), display_name)
}

/// An open message's header fields: `From:`, `To:` and `Cc:` (each when not empty), `Date:`,
/// and `Subject:` when it differs from the thread's; muted, cut to the width.
pub(super) fn fields(
    out: &mut Vec<ReaderLine>,
    index: usize,
    m: &MessageView,
    detail: &ThreadDetail,
    state: &State<'_>,
    width: usize,
) {
    let field = |text: String| {
        line(
            LineKind::Field { message: index },
            fit(&text, width),
            Tone::Muted,
        )
    };
    for (label, people) in [("From", &m.from), ("To", &m.to), ("Cc", &m.cc)] {
        if !people.is_empty() {
            out.push(field(format!("{label}: {}", mailboxes(people))));
        }
    }
    out.push(field(format!("Date: {}", state.clock.long(m.date))));
    if m.subject != detail.subject {
        out.push(field(format!("Subject: {}", m.subject)));
    }
}

/// An open message's text: a gap, its invitation's rows, the body, the attachments line, a gap.
pub(super) fn content(
    out: &mut Vec<ReaderLine>,
    index: usize,
    m: &MessageView,
    state: &State<'_>,
    width: usize,
) {
    out.push(line(LineKind::Gap, String::new(), Tone::Plain));
    super::invitation::rows(out, index, m, state, width);
    body(out, index, m, state, width);
    if !m.attachments.is_empty() {
        let names: Vec<&str> = m.attachments.iter().map(|a| a.filename.as_str()).collect();
        let text = format!(
            "{} {}",
            state.glyphs.attachment.trim_end(),
            names.join(", ")
        );
        out.push(line(
            LineKind::Field { message: index },
            fit(&text, width),
            Tone::Muted,
        ));
    }
    out.push(line(LineKind::Gap, String::new(), Tone::Plain));
}

pub(super) fn status(
    out: &mut Vec<ReaderLine>,
    index: usize,
    text: &str,
    tone: Tone,
    width: usize,
) {
    for row in wrap(text, width) {
        out.push(line(LineKind::Status { message: index }, row, tone));
    }
}

fn body(out: &mut Vec<ReaderLine>, index: usize, m: &MessageView, state: &State<'_>, width: usize) {
    if let Some(error) = state.errors.get(&m.id) {
        status(out, index, error, Tone::Error, width);
        return;
    }
    match &m.body {
        BodyState::NotFetched if state.fetching.contains(&m.id) => {
            status(out, index, "fetching…", Tone::Muted, width);
        }
        BodyState::NotFetched => status(out, index, "Not fetched yet.", Tone::Muted, width),
        BodyState::Unreadable => {
            status(
                out,
                index,
                &escape(rail_core::sync::UNREADABLE_BODY),
                Tone::Muted,
                width,
            );
        }
        BodyState::Text { text, cut } => {
            let cut = match state.rich.and_then(|bodies| bodies.get(&m.id)) {
                Some(body) => {
                    let placing = state.pictures.map(|(states, font)| Placing {
                        states,
                        font,
                        message_id: m.id,
                        remote_hint: state
                            .remote_held
                            .filter(|held| {
                                !held.released.contains(&m.id) && !trusts(held.trusted, m)
                            })
                            .map(|held| held.hint),
                    });
                    rich::lines(out, index, body, state.unfolded, width, placing.as_ref());
                    body.cut
                }
                None => {
                    text_lines(out, index, text, state, width);
                    *cut
                }
            };
            if cut {
                let note = "[Rail shows the first 500,000 characters of this message.]";
                status(out, index, note, Tone::Muted, width);
            }
        }
    }
}

fn text_lines(
    out: &mut Vec<ReaderLine>,
    index: usize,
    text: &str,
    state: &State<'_>,
    width: usize,
) {
    let mut at = 0;
    for (block_index, block) in blocks(text).into_iter().enumerate() {
        let from = out.len();
        match block {
            Block::Line(raw) => {
                for row in wrap(&escape(&expand_tabs(raw)), width) {
                    out.push(line(LineKind::Body { message: index }, row, Tone::Plain));
                }
                tag(&mut out[from..], at, at + 1);
                at += 1;
            }
            Block::Quote(rows) if state.unfolded.contains(&(index, block_index)) => {
                for raw in rows {
                    let from = out.len();
                    for row in wrap(&escape(&expand_tabs(raw)), width) {
                        let kind = LineKind::Quote {
                            message: index,
                            block: block_index,
                        };
                        out.push(line(kind, row, Tone::Quote));
                    }
                    tag(&mut out[from..], at, at + 1);
                    at += 1;
                }
            }
            Block::Quote(rows) => {
                let kind = LineKind::Fold {
                    message: index,
                    block: block_index,
                };
                out.push(line(kind, fit(&fold_label(rows.len()), width), Tone::Muted));
                tag(&mut out[from..], at, at + rows.len());
                at += rows.len();
            }
        }
    }
}
