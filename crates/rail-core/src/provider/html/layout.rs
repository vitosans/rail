//! Presentation metadata for the reader. Keep bounded open scopes and a capped row index.
//! The plain scan never enters this module's tag handler.

use super::{HIDDEN, Image, Name, Style, paint};

const MAX_DEPTH: usize = 64;
/// Later rows still expose their own cells, without collapsing single-column wrappers.
const MAX_WRAPPER_ROWS: usize = 4096;
const VOID: &[&[u8]] = &[
    b"area", b"base", b"br", b"col", b"embed", b"hr", b"img", b"input", b"link", b"meta", b"param",
    b"source", b"track", b"wbr",
];
/// Common block starts which close an open paragraph before inheriting presentation.
const ENDS_PARAGRAPH: &[&[u8]] = &[
    b"address",
    b"article",
    b"aside",
    b"blockquote",
    b"details",
    b"div",
    b"dl",
    b"fieldset",
    b"figcaption",
    b"figure",
    b"footer",
    b"form",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"header",
    b"hgroup",
    b"hr",
    b"li",
    b"main",
    b"menu",
    b"nav",
    b"ol",
    b"p",
    b"pre",
    b"search",
    b"section",
    b"table",
    b"ul",
];

struct Row {
    id: u32,
    next_column: Option<u8>,
}

struct RowShape {
    parent: Option<(u32, u8, Option<[u8; 3]>)>,
    has_siblings: bool,
}

struct Scope {
    name: Name,
    style: Style,
    row: Option<Row>,
}

#[derive(Default)]
pub(super) struct Layout {
    scopes: Vec<Scope>,
    rows: u32,
    shapes: Vec<RowShape>,
    // Beyond the cap, fall back to ordinary text and remember only nesting and visibility.
    excess: usize,
    excess_hidden_from: Option<usize>,
    /// Output byte offset where the current outermost hidden element opened.
    hidden_start: usize,
}

impl Layout {
    pub(super) fn style(&self) -> Style {
        if self.excess > 0 {
            return Style {
                hidden: self.excess_hidden_from.is_some()
                    || self.scopes.last().is_some_and(|s| s.style.hidden),
                ..Style::PLAIN
            };
        }
        self.scopes.last().map_or(Style::PLAIN, |s| s.style)
    }

    pub(super) fn tag(&mut self, name: &Name, closing: bool, attrs: &[u8], offset: usize) {
        let Some(tag) = name.get() else { return };
        // An unstyled paragraph still bounds the presentation of any unclosed descendants.
        let structural = matches!(tag, b"p" | b"table" | b"tr" | b"td" | b"th");
        if !closing && self.scopes.is_empty() && attrs == b">" && !structural {
            return;
        }
        if !closing && self.excess == 0 && !self.scopes.is_empty() {
            self.close_sibling(tag);
        }
        if HIDDEN.contains(&tag) || VOID.contains(&tag) {
            return;
        }
        if closing {
            self.close(tag);
            return;
        }
        let (bg, fg, hidden) = if attrs.len() <= 1 {
            (None, None, false)
        } else {
            paint::properties(attrs)
        };
        let parent = self.style();
        if hidden && !parent.hidden {
            self.hidden_start = offset;
        }
        if self.scopes.len() == MAX_DEPTH {
            self.excess = self.excess.saturating_add(1);
            if hidden {
                self.excess_hidden_from.get_or_insert(self.excess);
            }
            return;
        }
        if self.scopes.is_empty() && bg.is_none() && fg.is_none() && !hidden && !structural {
            return;
        }
        let style = Style {
            background: bg.or(parent.background),
            foreground: fg.or(parent.foreground),
            hidden: parent.hidden || hidden,
            ..parent
        };
        self.push(*name, style);
    }

    fn close(&mut self, tag: &[u8]) {
        if self.excess > 0 {
            if self.excess_hidden_from == Some(self.excess) {
                self.excess_hidden_from = None;
            }
            self.excess -= 1;
        } else {
            self.pop_matching(&[tag], tag);
        }
    }

    /// Whether an unclosed hidden element suppressed any displayable text through EOF.
    pub(super) fn hidden_text_at_eof(&self, output: &[u8]) -> bool {
        self.style().hidden
            && String::from_utf8_lossy(&output[self.hidden_start..])
                .chars()
                .any(|c| !c.is_whitespace() && !c.is_control() && !crate::config::is_format_char(c))
    }

    fn push(&mut self, name: Name, mut style: Style) {
        let mut row = None;
        match name.get() {
            Some(b"tr") => {
                row = self.start_row(style);
                style.cell = None;
                style.cell_background = None;
                style.column_background = None;
            }
            Some(b"th" | b"td") => {
                style.cell = self.next_cell();
                style.cell_background = style.cell.and(style.background);
                style.column_background = style.cell_background;
            }
            _ => {}
        }
        self.scopes.push(Scope { name, style, row });
    }

    fn start_row(&mut self, parent: Style) -> Option<Row> {
        self.rows = self.rows.checked_add(1)?;
        if self.shapes.len() < MAX_WRAPPER_ROWS {
            self.shapes.push(RowShape {
                parent: parent
                    .cell
                    .map(|(row, col)| (row, col, parent.cell_background)),
                has_siblings: false,
            });
        }
        Some(Row {
            id: self.rows,
            next_column: Some(0),
        })
    }

    fn next_cell(&mut self) -> Option<(u32, u8)> {
        let row = self
            .scopes
            .iter_mut()
            .rev()
            .take_while(|s| s.name.get() != Some(b"table"))
            .find_map(|s| s.row.as_mut())?;
        let column = row.next_column?;
        row.next_column = column.checked_add(1);
        if column == 1
            && let Some(shape) = self.shapes.get_mut(row.id as usize - 1)
        {
            shape.has_siblings = true;
        }
        Some((row.id, column))
    }

    /// A single-cell wrapper in one column of a wider table shares that column's layout.
    /// Row IDs follow document order, so each parent's own effective column is already known.
    pub(super) fn collapse_wrappers(
        &mut self,
        runs: &mut [(usize, Style)],
        images: &mut [(usize, Image)],
    ) {
        if !self.shapes.iter().any(|s| s.parent.is_some()) {
            return;
        }
        for index in 0..self.shapes.len() {
            let shape = &self.shapes[index];
            self.shapes[index].parent = if shape.has_siblings {
                None
            } else {
                shape.parent.and_then(|parent @ (row, _, _)| {
                    let outer = &self.shapes[row as usize - 1];
                    if outer.has_siblings {
                        Some(parent)
                    } else {
                        outer.parent
                    }
                })
            };
        }
        let parent = |(row, _)| self.shapes.get(row as usize - 1).and_then(|s| s.parent);
        for (_, style) in runs {
            if let Some((row, col, background)) = style.cell.and_then(parent) {
                style.cell = Some((row, col));
                style.column_background = background;
            }
        }
        for (_, image) in images {
            if let Some((row, col, background)) = image.cell.and_then(parent) {
                image.cell = Some((row, col));
                image.column_background = background;
            }
        }
    }

    /// A blank line inside a painted cell belongs to that cell. Between nested rows the
    /// nearest open cell is the enclosing one, even while the row itself has no address.
    pub(super) fn line_break(&self) -> Style {
        let style = self.style();
        let plain = Style {
            hidden: style.hidden,
            ..Style::PLAIN
        };
        if style.hidden || style.background.is_none() {
            return plain;
        }
        match self
            .scopes
            .iter()
            .rev()
            .map(|scope| scope.style)
            .find(|s| s.cell.is_some())
        {
            Some(cell) if cell.cell_background.is_some() => Style {
                cell: cell.cell,
                cell_background: cell.cell_background,
                column_background: cell.column_background,
                ..plain
            },
            _ => plain,
        }
    }

    // A following block or sibling can implicitly end an HTML element.
    fn close_sibling(&mut self, tag: &[u8]) {
        if ENDS_PARAGRAPH.contains(&tag) {
            self.pop_matching(&[b"p"], b"p");
        }
        let siblings: &[&[u8]] = match tag {
            b"td" | b"th" => &[b"td", b"th"],
            b"tr" => &[b"tr"],
            b"a" => &[b"a"],
            b"li" => &[b"li"],
            _ => return,
        };
        self.pop_matching(siblings, tag);
    }

    fn pop_matching(&mut self, names: &[&[u8]], target: &[u8]) {
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            let Some(tag) = scope.name.get() else {
                continue;
            };
            if names.contains(&tag) {
                self.scopes.truncate(i);
                break;
            }
            // A stray end tag inside a cell cannot close an outer table's cell or paint.
            if tag == b"table"
                || (target == b"li" && matches!(tag, b"ul" | b"ol" | b"menu"))
                || (tag == b"tr" && !matches!(target, b"table" | b"tbody" | b"thead" | b"tfoot"))
                || (matches!(tag, b"td" | b"th")
                    && !matches!(target, b"table" | b"tbody" | b"thead" | b"tfoot" | b"tr"))
            {
                break;
            }
        }
    }
}
