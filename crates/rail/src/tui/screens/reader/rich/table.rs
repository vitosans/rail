//! Compose adjacent cells of one HTML table row. The stored text still supplies every
//! source line and link marker. A missing column never allocates space of its own.

use std::collections::HashMap;

use super::{Block, Layout, Line, LineKind, ReaderLine, Style, Tone, tag};
use crate::tui::screens::reader::lines::RowPicture;
use crate::tui::text;

/// Below this measure a column of mail prose is easier to read stacked. Keep the combined
/// measure bounded even on exceptionally wide terminals: empty space between distant cells
/// would otherwise be repeated in every line of a long column.
const MIN_COLUMN: usize = 16;
const MAX_TABLE_WIDTH: usize = 160;
const GUTTER: usize = 2;

type Address = (u32, u8);
type Background = Option<[u8; 3]>;

struct Fragment {
    cell: Option<Address>,
    number: usize,
    block: Block,
}

impl Fragment {
    fn row(&self) -> Option<u32> {
        self.cell.map(|(row, _)| row)
    }

    fn blank(&self) -> bool {
        matches!(&self.block, Block::Line((parts, _)) if parts.is_empty())
    }

    fn backgrounds(&self, layout: &Layout<'_>) -> Option<(Background, Background)> {
        match &self.block {
            Block::Line((parts, _)) => parts
                .first()
                .map(|(_, s)| (s.cell_background, s.column_background)),
            Block::Picture(n) => {
                let image = &layout.shown[*n];
                Some((image.cell_background, image.column_background))
            }
            Block::Quote(rows) => rows
                .first()
                .and_then(|(parts, _)| parts.first())
                .map(|(_, s)| (s.cell_background, s.column_background)),
        }
    }
}

/// The one cell every stretch of a quote stands in. A quote outside any table, or one that
/// spans several cells, has none and keeps the full width (see also `stack_shared_quotes`).
fn quote_cell(rows: &[Line]) -> Option<Address> {
    let mut cells = rows
        .iter()
        .flat_map(|(parts, _)| parts)
        .map(|(_, s)| s.cell);
    let first = cells.next()??;
    cells.all(|cell| cell == Some(first)).then_some(first)
}

pub(super) fn render(
    out: &mut Vec<ReaderLine>,
    layout: &Layout<'_>,
    blocks: Vec<Block>,
    width: usize,
) {
    let mut fragments = Vec::new();
    let mut number = 0;
    for block in blocks {
        let counted = !matches!(block, Block::Picture(_));
        match block {
            Block::Line(line) => split_line(&mut fragments, line, number),
            Block::Picture(n) => fragments.push(Fragment {
                cell: layout.shown[n].cell,
                number,
                block,
            }),
            Block::Quote(ref rows) => fragments.push(Fragment {
                cell: quote_cell(rows),
                number,
                block,
            }),
        }
        number += usize::from(counted);
    }
    stack_shared_quotes(&mut fragments);
    assign_blanks(&mut fragments);
    for row in fragments.chunk_by(|a, b| a.row() == b.row()) {
        if row[0].cell.is_some() {
            table_row(out, layout, row, width);
        } else {
            render_column(out, layout, row, width);
        }
    }
}

/// A joined row has one kind, so it can be the fold line of one quote only. A row with
/// several quotes gives each the full width, on a line of its own, as a quote outside a table.
fn stack_shared_quotes(fragments: &mut [Fragment]) {
    let mut quotes: HashMap<u32, usize> = HashMap::new();
    let quote_row = |part: &Fragment| match part.block {
        Block::Quote(_) => part.row(),
        _ => None,
    };
    for row in fragments.iter().filter_map(quote_row) {
        *quotes.entry(row).or_default() += 1;
    }
    for part in fragments {
        if quote_row(part).is_some_and(|row| quotes[&row] > 1) {
            part.cell = None;
        }
    }
}

/// The plain scanner's inter-cell space is replaced by a gutter or a line break. Ordinary
/// whitespace within a cell, and all lines outside tables, retain their original wrapping.
fn split_line(out: &mut Vec<Fragment>, (parts, source): Line, number: usize) {
    if !parts.iter().any(|(_, style)| style.cell.is_some()) {
        out.push(Fragment {
            cell: None,
            number,
            block: Block::Line((parts, source)),
        });
        return;
    }
    let mut parts = parts.into_iter().peekable();
    while let Some((text, style)) = parts.next() {
        let cell = style.cell;
        let mut group = vec![(text, style)];
        while let Some(part) = parts.next_if(|(_, style)| style.cell == cell) {
            group.push(part);
        }
        if cell.is_some() || group.iter().any(|(text, _)| !text.trim().is_empty()) {
            out.push(Fragment {
                cell,
                number,
                block: Block::Line((group, source)),
            });
        }
    }
}

/// Painted blank lines already carry their cell. Assign the remaining unstyled breaks
/// between fragments of the same row so they keep the surrounding column's layout.
fn assign_blanks(parts: &mut [Fragment]) {
    let mut at = 0;
    while at < parts.len() {
        if !parts[at].blank() {
            at += 1;
            continue;
        }
        let start = at;
        while at < parts.len() && parts[at].blank() {
            at += 1;
        }
        let before = start.checked_sub(1).and_then(|i| parts[i].cell);
        let after = parts.get(at).and_then(|part| part.cell);
        if let (Some(left), Some(right)) = (before, after)
            && left.0 == right.0
        {
            for part in &mut parts[start..at] {
                part.cell = Some(left);
            }
        }
    }
}

fn render_column(out: &mut Vec<ReaderLine>, layout: &Layout<'_>, parts: &[Fragment], width: usize) {
    for part in parts {
        layout.block(out, part.number, &part.block, width);
    }
}

fn table_row(out: &mut Vec<ReaderLine>, layout: &Layout<'_>, row: &[Fragment], width: usize) {
    let measure = width.min(MAX_TABLE_WIDTH);
    let cells: Vec<_> = row
        .chunk_by(|a, b| a.cell == b.cell)
        .filter_map(|parts| Cell::new(layout, parts, measure))
        .collect();
    if cells.is_empty() {
        return;
    }
    if cells.len() == 1 || measure + GUTTER < cells.len() * (MIN_COLUMN + GUTTER) {
        for cell in cells {
            cell.render(out, layout, width, |_, rows, background| {
                if let Some(color) = background {
                    for line in rows {
                        line.fills
                            .push((0, u16::try_from(width).unwrap_or(u16::MAX), color));
                    }
                }
            });
        }
        return;
    }
    let widths = column_widths(&cells, measure);
    let columns: Vec<_> = cells
        .iter()
        .zip(widths)
        .map(|(cell, width)| Column::new(cell, layout, width))
        .collect();
    let height = columns
        .iter()
        .map(|column| column.lines.len())
        .max()
        .unwrap_or(0);
    for y in 0..height {
        out.push(join(&columns, layout.index, y));
    }
}

struct Cell<'a> {
    parts: &'a [Fragment],
    picture_width: Option<usize>,
    background: Background,
}

impl<'a> Cell<'a> {
    fn new(layout: &Layout<'_>, parts: &'a [Fragment], measure: usize) -> Option<Self> {
        let mut cell = Self {
            parts,
            picture_width: None,
            background: parts
                .iter()
                .find_map(|p| p.backgrounds(layout))
                .and_then(|(_, outer)| outer),
        };
        if parts.iter().all(picture_or_marker)
            && parts
                .iter()
                .any(|part| matches!(part.block, Block::Picture(_)))
        {
            let mut lines = Vec::new();
            render_column(&mut lines, layout, parts, measure);
            let width = lines
                .iter()
                .map(|line| match line.kind {
                    LineKind::Picture { cols, .. } => usize::from(cols),
                    _ => text::width(line.text()),
                })
                .max()
                .unwrap_or(0);
            if width == 0 {
                return None;
            }
            cell.picture_width = Some(width);
        }
        Some(cell)
    }

    fn render(
        &self,
        out: &mut Vec<ReaderLine>,
        layout: &Layout<'_>,
        width: usize,
        mut paint: impl FnMut(usize, &mut [ReaderLine], Background),
    ) {
        for part in self.parts {
            let from = out.len();
            layout.block(out, part.number, &part.block, width);
            let background = part
                .backgrounds(layout)
                .map_or(self.background, |(inner, _)| inner);
            paint(from, &mut out[from..], background);
        }
    }
}

/// Give a picture-only cell its rendered width; divide the remaining room among prose cells.
/// A header made solely of images places the last image at the far edge.
fn column_widths(cells: &[Cell<'_>], measure: usize) -> Vec<usize> {
    let usable = measure - (cells.len() - 1) * GUTTER;
    let share = usable / cells.len();
    let mut widths: Vec<_> = cells
        .iter()
        .map(|c| c.picture_width.map(|w| w.min(share)))
        .collect();
    let mut room = usable - widths.iter().flatten().sum::<usize>();
    let mut flexible = widths.iter().filter(|width| width.is_none()).count();
    if flexible == 0 {
        *widths[0].get_or_insert(0) += room;
    }
    for width in &mut widths {
        if width.is_none() {
            let assigned = room / flexible;
            *width = Some(assigned);
            room -= assigned;
            flexible -= 1;
        }
    }
    widths.into_iter().flatten().collect()
}

fn picture_or_marker(part: &Fragment) -> bool {
    match &part.block {
        Block::Picture(_) => true,
        Block::Line((segments, _)) => segments.iter().all(|(text, style)| {
            text.is_empty()
                || style.link
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'[' | b']' | b' '))
        }),
        Block::Quote(_) => false,
    }
}

struct Column {
    lines: Vec<ReaderLine>,
    width: usize,
    background: Background,
    /// Allocated only up to the last visual row whose nested cell overrides the column.
    row_backgrounds: Vec<Background>,
}

impl Column {
    fn new(cell: &Cell<'_>, layout: &Layout<'_>, width: usize) -> Self {
        let mut lines = Vec::new();
        let mut row_backgrounds = Vec::new();
        cell.render(&mut lines, layout, width, |from, rows, background| {
            if background != cell.background && !rows.is_empty() {
                row_backgrounds.resize(from, cell.background);
                row_backgrounds.resize(from + rows.len(), background);
            }
        });
        Self {
            lines,
            width,
            background: cell.background,
            row_backgrounds,
        }
    }

    fn paint(&self, y: usize) -> Background {
        self.row_backgrounds
            .get(y)
            .copied()
            .unwrap_or(self.background)
    }
}

/// Text keeps its real terminal offset so the same numbered marker works with the keyboard
/// and OSC 8. Pictures use offsets directly and never require a row of placeholder spaces.
fn join(columns: &[Column], message: usize, y: usize) -> ReaderLine {
    let mut parts = Vec::new();
    let mut images = Vec::new();
    let mut fills = Vec::new();
    let mut sources = Vec::new();
    let mut kind = LineKind::Body { message };
    let last_text = columns
        .iter()
        .rposition(|col| col.lines.get(y).is_some_and(|line| !line.text().is_empty()));
    let mut x = 0;
    for (i, column) in columns.iter().enumerate() {
        let background = column.paint(y);
        let shared = background.is_some()
            && columns
                .get(i + 1)
                .is_some_and(|next| next.paint(y) == background);
        if let Some(color) = background {
            let width = column.width + if shared { GUTTER } else { 0 };
            fills.push((x as u16, width as u16, color));
        }
        let mut used = 0;
        if let Some(line) = column.lines.get(y) {
            kind = quote_kind(kind, line.kind);
            images.extend(at_column(line.kind, x as u16));
            parts.extend_from_slice(line.segments());
            used = text::width(line.text());
            if let Some(range) = line.source()
                && !sources.contains(&range)
            {
                sources.push(range);
            }
        }
        if last_text.is_some_and(|last| i < last) {
            padding(&mut parts, column.width.saturating_sub(used), background);
            padding(&mut parts, GUTTER, background.filter(|_| shared));
        }
        x += column.width + GUTTER;
    }
    let mut line = ReaderLine::of(kind, parts);
    if let Some(&(a, b)) = sources.first() {
        tag(std::slice::from_mut(&mut line), a, b);
        line.extra_sources.extend_from_slice(&sources[1..]);
    }
    line.images = images;
    line.fills = fills;
    line
}

/// A joined row stays the fold or quote line of the first column that holds one, so the fold
/// key still opens and closes a quote drawn beside other cells.
fn quote_kind(row: LineKind, cell: LineKind) -> LineKind {
    match (row, cell) {
        (LineKind::Body { .. }, LineKind::Fold { .. } | LineKind::Quote { .. }) => cell,
        _ => row,
    }
}

fn at_column(kind: LineKind, x: u16) -> Option<RowPicture> {
    let LineKind::Picture {
        picture,
        row,
        cols,
        rows,
        ..
    } = kind
    else {
        return None;
    };
    Some(RowPicture {
        picture,
        x,
        row,
        cols,
        rows,
    })
}

fn padding(parts: &mut Vec<(String, Tone)>, count: usize, background: Option<[u8; 3]>) {
    if count > 0 {
        let tone = super::tone(Style {
            background,
            ..Style::PLAIN
        });
        parts.push((" ".repeat(count), tone));
    }
}
