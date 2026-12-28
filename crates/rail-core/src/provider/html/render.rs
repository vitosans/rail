//! The rich text of a finished tree (`tree`): one walk in document order, no recursion.
//!
//! The text follows the plain scan's rules, so ordinary mail reads the same in both:
//!
//! - white space collapses to one space, none leading; control and format characters are
//!   dropped (as `clean` drops them from stored text) and leave pending white space pending;
//! - a block element breaks the line where it starts and where it ends (`br` and `hr` once),
//!   at most two breaks in a row and none at either end; a cell makes a space;
//! - what a browser draws none of is dropped, whatever its inline style (`UNDRAWN`): the
//!   content of `script`, `style`, `title`, `head`, `noscript`, `template`, `noembed`,
//!   `noframes`, `datalist` and `rp`, which a browser's own sheet does not display, and of
//!   `iframe`, `audio`, `video` and `canvas`, whose children are only what a browser that
//!   could not show the element would show instead. A `dialog` without `open` is hidden by
//!   the tree. `textarea`, `xmp` and `plaintext` content is text, tags and all;
//! - an `a` with an address Rail keeps gets a marker after its content, only if that content
//!   showed something (text or a picture). Links are numbered by their first marker, the same
//!   address the same number, so an empty or hidden link takes none. The list is the rich
//!   text's own: the stored list numbers every link and may differ;
//! - what stands in an element hidden by `hidden` or `display: none` is not walked: no text,
//!   no line break, no picture, no link. A hidden element still open at the end of the body,
//!   with text in it, sets `hidden_text_at_eof`.

use super::paint::{Unboxed, Winning};
use super::tree::{DOCUMENT, Element, Kind, Tree, unboxed};
use super::{Fallback, Image, MAX_IMAGES, MAX_NEWLINES, Run, Style, Styled};
use crate::config::is_format_char;
use crate::provider::links::Numbering;

/// Later rows still expose their own cells, without collapsing single-column wrappers.
const MAX_WRAPPER_ROWS: usize = 4096;
const BLOCK: &[&str] = &[
    "p",
    "div",
    "br",
    "li",
    "tr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "pre",
    "table",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "hr",
    "section",
    "article",
    "header",
    "footer",
];
const STRONG: &[&str] = &["b", "strong", "h1", "h2", "h3", "h4", "h5", "h6"];
/// Elements whose content a browser does not draw: its own sheet gives them
/// `display: none`, or (the last four) their children are fallback content. An inline
/// `display` can show one of the first kind in a browser; here it cannot, which shows less.
const UNDRAWN: &[&str] = &[
    "script", "style", "title", "head", "noscript", "template", "noembed", "noframes", "datalist",
    "rp", "iframe", "audio", "video", "canvas",
];

/// Whether a child of `element` that inherits its display gets `contents`, given whether
/// `element`'s own parent hands that down. A browser's own sheet makes a `slot` `contents`,
/// and a `details` puts its children in slots of its own that the tree does not have. Both
/// count whatever other display they declare, which can only hide more than a browser.
fn hands_down_contents(element: &Element, inherited: bool) -> bool {
    let html = element.name.ns == html5ever::ns!(html);
    match (&*element.name.local, element.display) {
        ("details", _) if html => true,
        (_, Winning::Contents) => true,
        (_, Winning::Inherit) => inherited,
        ("slot", Winning::Other) => html,
        (_, Winning::Other) => false,
    }
}

/// The nearest enclosing cell: its address, its paint and its column's paint.
type CellPaint = (Option<(u32, u8)>, Option<[u8; 3]>, Option<[u8; 3]>);

struct Row {
    id: u32,
    next_column: Option<u8>,
}

struct RowShape {
    parent: Option<(u32, u8, Option<[u8; 3]>)>,
    has_siblings: bool,
}

/// An element being walked.
struct Frame<'a> {
    node: u32,
    next: usize,
    local: &'a str,
    style: Style,
    cell: CellPaint,
    row: Option<Row>,
    /// A link's address, and how much had been shown when it opened.
    link: Option<(&'a str, u64)>,
    /// A child that inherits its display gets `contents` (`hands_down_contents`).
    contents: bool,
}

#[derive(Default)]
struct Text {
    runs: Vec<Run>,
    /// White space seen since the last text.
    space: bool,
    /// Line breaks at the end of the text.
    newlines: usize,
    /// An image was met since the last run started: the next run starts afresh.
    split: bool,
    /// Pieces of text and pictures shown so far.
    shown: u64,
}

impl Text {
    /// The run to write `style`d text in: the last one, or a new one.
    fn run(&mut self, style: Style) -> &mut String {
        if self.split || self.runs.last().is_none_or(|last| last.style != style) {
            let text = String::new();
            self.runs.push(Run { text, style });
            self.split = false;
        }
        let last = self.runs.len() - 1;
        &mut self.runs[last].text
    }

    /// `text`, which holds no white space, after the pending space in the styles shared by
    /// the text on both sides of it.
    fn write(&mut self, text: &str, style: Style) {
        if let Some(before) = self.runs.last().map(|last| last.style)
            && self.space
            && self.newlines == 0
        {
            self.run(before.shared(style)).push(' ');
        }
        self.space = false;
        self.run(style).push_str(text);
        self.newlines = 0;
        self.shown += 1;
    }

    fn characters(&mut self, text: &str, style: Style) {
        let mut from = None;
        for (at, c) in text.char_indices() {
            let space = matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
            let line = matches!(c, '\u{2028}' | '\u{2029}');
            if !space && !line && !c.is_control() && !is_format_char(c) {
                from.get_or_insert(at);
                continue;
            }
            if let Some(start) = from.take() {
                self.write(&text[start..at], style);
            }
            self.space |= space;
            if line {
                self.write("\n", style);
            }
        }
        if let Some(start) = from {
            self.write(&text[start..], style);
        }
    }

    fn newline(&mut self, style: Style) {
        self.space = false;
        if !self.runs.is_empty() && self.newlines < MAX_NEWLINES {
            self.run(style).push('\n');
            self.newlines += 1;
        }
    }

    fn finish(mut self) -> Vec<Run> {
        while let Some(last) = self.runs.last_mut() {
            match last.text.strip_suffix('\n') {
                Some(kept) => last.text.truncate(kept.len()),
                None if last.text.is_empty() => drop(self.runs.pop()),
                None => break,
            }
        }
        self.runs
    }
}

struct Walk<'a> {
    tree: &'a Tree,
    text: Text,
    links: Numbering,
    images: Vec<Image>,
    rows: u32,
    shapes: Vec<RowShape>,
    hidden_text_at_eof: bool,
    /// An SVG or MathML element inherits `display: contents`, of which Rail cannot say what
    /// it draws there: the body falls back.
    unreadable: bool,
}

/// `tree` as the rich reader shows it (see the module documentation).
pub(super) fn render(tree: &Tree) -> Styled {
    let mut walk = Walk {
        tree,
        text: Text::default(),
        links: Numbering::default(),
        images: Vec::new(),
        rows: 0,
        shapes: Vec::new(),
        hidden_text_at_eof: false,
        unreadable: false,
    };
    let mut stack = vec![Frame {
        node: DOCUMENT,
        next: 0,
        local: "",
        style: Style::PLAIN,
        cell: (None, None, None),
        row: None,
        link: None,
        contents: false,
    }];
    while let Some(frame) = stack.last_mut() {
        match tree.0[frame.node as usize].children.get(frame.next) {
            Some(&child) => {
                frame.next += 1;
                if let Some(inner) = walk.enter(child, frame) {
                    stack.push(inner);
                }
            }
            None => {
                walk.leave(frame);
                stack.pop();
            }
        }
    }
    if walk.unreadable {
        return Styled {
            fallback: Some(Fallback::Deviation),
            ..Styled::default()
        };
    }
    let mut runs = walk.text.finish();
    collapse_wrappers(&mut walk.shapes, &mut runs, &mut walk.images);
    for image in &mut walk.images {
        image.at = image.at.min(runs.len());
    }
    Styled {
        runs,
        links: walk.links.into_links(),
        images: walk.images,
        hidden_text_at_eof: walk.hidden_text_at_eof,
        fallback: None,
    }
}

impl<'a> Walk<'a> {
    /// Meet `node` inside `parent`: its frame when it is an element to walk into.
    fn enter(&mut self, node: u32, parent: &mut Frame<'a>) -> Option<Frame<'a>> {
        let element = match &self.tree.0[node as usize].kind {
            Kind::Root => return None,
            Kind::Text(text) => {
                self.text.characters(text, parent.style);
                return None;
            }
            Kind::Element(element) => element,
        };
        let local = &*element.name.local;
        if UNDRAWN.contains(&local) {
            return None;
        }
        // `inherit` takes the display of the parent in the finished tree, which the frame
        // holds: a `contents` handed down draws nothing of what cannot be unboxed.
        let inherited = !element.paint.2 && element.display == Winning::Inherit && parent.contents;
        let unboxed = if inherited {
            unboxed(&element.name)
        } else {
            Unboxed::Children
        };
        self.unreadable |= unboxed == Unboxed::Unknown;
        if element.paint.2 || unboxed != Unboxed::Children {
            let open = self.tree.0[node as usize].open;
            self.hidden_text_at_eof |= open && self.has_text(node);
            // A hidden cell still takes its column, so the cells after it keep theirs.
            if matches!(local, "td" | "th")
                && let Some(row) = parent.row.as_mut()
            {
                self.next_cell(row);
            }
            return None;
        }
        if let Some(image) = &element.image {
            self.image(image, parent.style);
        }
        let mut frame = self.frame(node, element, parent);
        if BLOCK.contains(&local) {
            self.text.newline(line_break(&frame));
        } else if matches!(local, "td" | "th") {
            self.text.space = true;
        }
        frame.local = if matches!(local, "br" | "hr") {
            ""
        } else {
            local
        };
        Some(frame)
    }

    /// The frame of `element`: its style from `parent`'s, and its row or cell.
    fn frame(&mut self, node: u32, element: &'a Element, parent: &mut Frame<'a>) -> Frame<'a> {
        let local = &*element.name.local;
        let link = element.href.as_deref();
        let link = link.filter(|address| self.links.accepts(address));
        let mut style = Style {
            strong: parent.style.strong || STRONG.contains(&local),
            emphasis: parent.style.emphasis || matches!(local, "i" | "em"),
            quote: parent.style.quote || local == "blockquote",
            link: parent.style.link || link.is_some(),
            background: element.paint.0.or(parent.style.background),
            foreground: element.paint.1.or(parent.style.foreground),
            ..parent.style
        };
        let mut row = None;
        match local {
            "tr" => {
                row = self.start_row(style);
                style.cell = None;
            }
            "td" | "th" => style.cell = parent.row.as_mut().and_then(|row| self.next_cell(row)),
            _ => {}
        }
        if matches!(local, "tr" | "td" | "th") {
            style.cell_background = style.cell.and(style.background);
            style.column_background = style.cell_background;
        }
        let own = (style.cell, style.cell_background, style.column_background);
        Frame {
            node,
            next: 0,
            local,
            style,
            cell: if style.cell.is_some() {
                own
            } else {
                parent.cell
            },
            row,
            link: link.map(|address| (address, self.text.shown)),
            contents: hands_down_contents(element, parent.contents),
        }
    }

    /// The end of an element: its last line break or space, and its link's marker.
    fn leave(&mut self, frame: &Frame<'_>) {
        if BLOCK.contains(&frame.local) {
            self.text.newline(line_break(frame));
        } else if matches!(frame.local, "td" | "th") {
            self.text.space = true;
        }
        if let Some((address, before)) = frame.link
            && self.text.shown > before
            && let Some(number) = self.links.number(address)
        {
            self.text.write(&format!("[{number}]"), frame.style);
        }
    }

    /// A picture where its `img` stands, up to `MAX_IMAGES`, in the cell around it.
    fn image(&mut self, image: &Image, around: Style) {
        self.text.shown += 1;
        if self.images.len() < MAX_IMAGES {
            self.images.push(Image {
                at: self.text.runs.len(),
                cell: around.cell,
                cell_background: around.cell_background,
                column_background: around.column_background,
                ..image.clone()
            });
            self.text.split = true;
        }
    }

    fn start_row(&mut self, parent: Style) -> Option<Row> {
        self.rows = self.rows.checked_add(1)?;
        if self.shapes.len() < MAX_WRAPPER_ROWS {
            let around = parent
                .cell
                .map(|(row, col)| (row, col, parent.cell_background));
            self.shapes.push(RowShape {
                parent: around,
                has_siblings: false,
            });
        }
        Some(Row {
            id: self.rows,
            next_column: Some(0),
        })
    }

    fn next_cell(&mut self, row: &mut Row) -> Option<(u32, u8)> {
        let column = row.next_column?;
        row.next_column = column.checked_add(1);
        if column == 1
            && let Some(shape) = self.shapes.get_mut(row.id as usize - 1)
        {
            shape.has_siblings = true;
        }
        Some((row.id, column))
    }

    /// Whether the hidden element `root` holds text a browser would otherwise draw.
    fn has_text(&self, root: u32) -> bool {
        let mut todo = vec![root];
        while let Some(node) = todo.pop() {
            let node = &self.tree.0[node as usize];
            let blank = |c: char| c.is_whitespace() || c.is_control() || is_format_char(c);
            match &node.kind {
                Kind::Text(text) if !text.chars().all(blank) => return true,
                Kind::Element(element) if UNDRAWN.contains(&&*element.name.local) => {}
                Kind::Root | Kind::Text(_) | Kind::Element(_) => todo.extend(&node.children),
            }
        }
        false
    }
}

/// A blank line inside a painted cell belongs to that cell. Between nested rows the nearest
/// cell is the enclosing one, even while the row itself has no address.
fn line_break(frame: &Frame<'_>) -> Style {
    match frame.cell {
        (cell @ Some(_), cell_background @ Some(_), column_background)
            if frame.style.background.is_some() =>
        {
            Style {
                cell,
                cell_background,
                column_background,
                ..Style::PLAIN
            }
        }
        _ => Style::PLAIN,
    }
}

/// A single-cell wrapper in one column of a wider table shares that column's layout.
/// Row IDs follow document order, so each parent's own effective column is already known.
fn collapse_wrappers(shapes: &mut [RowShape], runs: &mut [Run], images: &mut [Image]) {
    if !shapes.iter().any(|s| s.parent.is_some()) {
        return;
    }
    for index in 0..shapes.len() {
        let shape = &shapes[index];
        shapes[index].parent = if shape.has_siblings {
            None
        } else {
            shape.parent.and_then(|parent @ (row, _, _)| {
                let outer = &shapes[row as usize - 1];
                if outer.has_siblings {
                    Some(parent)
                } else {
                    outer.parent
                }
            })
        };
    }
    let parent = |(row, _)| shapes.get(row as usize - 1).and_then(|s| s.parent);
    for style in runs.iter_mut().map(|run| &mut run.style) {
        if let Some((row, col, background)) = style.cell.and_then(parent) {
            style.cell = Some((row, col));
            style.column_background = background;
        }
    }
    for image in images {
        if let Some((row, col, background)) = image.cell.and_then(parent) {
            image.cell = Some((row, col));
            image.column_background = background;
        }
    }
}
