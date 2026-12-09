//! Compose adjacent cells of one HTML table row. The stored text still supplies every
//! source line and link marker. A missing column never allocates space of its own. A row
//! nested in one column of a wider row is composed inside that column.

use super::{Block, Enclosing, Layout, Line, LineKind, ReaderLine, Style, Tone, tag};
use crate::tui::screens::reader::lines::RowPicture;
use crate::tui::text;

/// Below this measure a column of mail prose is easier to read stacked. Keep the combined
/// measure bounded even on exceptionally wide terminals: empty space between distant cells
/// would otherwise be repeated in every line of a long column.
const MIN_COLUMN: usize = 16;
const MAX_TABLE_WIDTH: usize = 160;
const GUTTER: usize = 2;
/// Columns a spacer painted unlike the content beside it takes (`Size::Bar`). Mail draws accent
/// bars and coloured gutters a few pixels wide, less than one terminal column: one column of
/// paint reads as a bar, where two would read as a block. Without true colour it is blank.
const BAR: usize = 1;
/// Rows nested deeper than this stack inside the deepest column kept, which bounds the
/// composing and measuring hostile mail can ask for.
const MAX_NESTING: usize = 4;

type Address = (u32, u8);
type Paint = Option<[u8; 3]>;

struct Fragment {
    /// The cells it stands in, outermost first: one for each wider row around it.
    path: Vec<Address>,
    number: usize,
    block: Block,
}

impl Fragment {
    fn new(layout: &Layout<'_>, cell: Option<Address>, number: usize, block: Block) -> Self {
        Self {
            path: path(layout.enclosing, cell),
            number,
            block,
        }
    }

    fn cell_at(&self, depth: usize) -> Option<Address> {
        self.path.get(depth).copied()
    }

    fn row_at(&self, depth: usize) -> Option<u32> {
        self.cell_at(depth).map(|(row, _)| row)
    }

    fn blank(&self) -> bool {
        matches!(&self.block, Block::Line((parts, _)) if parts.is_empty())
    }

    /// A picture, a fold, or text that is not all `invisible` (`&nbsp;` alone shows nothing).
    fn shows(&self) -> bool {
        match &self.block {
            Block::Line((parts, _)) => parts.iter().any(|(text, _)| !invisible(text)),
            Block::Picture(_) | Block::Quote(_) => true,
        }
    }
}

/// Text that draws nothing: white space (`&nbsp;` included), zero-width and format characters
/// and the combining grapheme joiner (`&#847;`), which mail pads spacer cells with. The scanner
/// already drops format characters; the joiner is a mark, so it reaches the reader.
fn invisible(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{ad}' | '\u{34f}'
            )
    })
}

/// `cell` and the cells of the wider rows around it, outermost first, at most `MAX_NESTING`.
/// An outer row always starts before the rows inside it.
fn path(enclosing: &[Enclosing], cell: Option<Address>) -> Vec<Address> {
    let mut path: Vec<Address> = cell.into_iter().collect();
    while let Some(&(row, _)) = path.last()
        && let Some(&Some((outer, _))) = (row as usize)
            .checked_sub(1)
            .and_then(|index| enclosing.get(index))
        && outer.0 < row
    {
        path.push(outer);
    }
    path.reverse();
    path.truncate(MAX_NESTING);
    path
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
            Block::Line(line) => split_line(&mut fragments, layout, line, number),
            Block::Picture(n) => {
                let cell = layout.shown[n].cell;
                fragments.push(Fragment::new(layout, cell, number, block));
            }
            Block::Quote(_) => fragments.push(Fragment::new(layout, None, number, block)),
        }
        number += usize::from(counted);
    }
    assign_blanks(&mut fragments);
    compose(out, layout, &fragments, width, 0);
}

/// Each table row at nesting `depth` composed; every other part drawn in order.
fn compose(
    out: &mut Vec<ReaderLine>,
    layout: &Layout<'_>,
    parts: &[Fragment],
    width: usize,
    depth: usize,
) {
    for row in parts.chunk_by(|a, b| a.row_at(depth) == b.row_at(depth)) {
        if row[0].row_at(depth).is_some() {
            table_row(out, layout, row, width, depth);
        } else {
            render_column(out, layout, row, width);
        }
    }
}

/// The plain scanner's inter-cell space is replaced by a gutter or a line break. Ordinary
/// whitespace within a cell, and all lines outside tables, retain their original wrapping.
fn split_line(out: &mut Vec<Fragment>, layout: &Layout<'_>, (parts, source): Line, number: usize) {
    if !parts.iter().any(|(_, style)| style.cell.is_some()) {
        out.push(Fragment::new(
            layout,
            None,
            number,
            Block::Line((parts, source)),
        ));
        return;
    }
    let mut parts = parts.into_iter().peekable();
    while let Some((text, style)) = parts.next() {
        let cell = style.cell;
        let mut group = vec![(text, style)];
        while let Some(part) = parts.next_if(|(_, style)| style.cell == cell) {
            group.push(part);
        }
        if cell.is_some() || group.iter().any(|(text, _)| !invisible(text)) {
            let block = Block::Line((group, source));
            out.push(Fragment::new(layout, cell, number, block));
        }
    }
}

/// Painted blank lines already carry their cell. The remaining line breaks have no HTML
/// style: blank lines between fragments of the same table row still belong to that row,
/// including paragraph breaks within a multi-line cell.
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
        let path = match (start.checked_sub(1).map(|i| &parts[i]), parts.get(at)) {
            (Some(before), Some(after)) => shared_path(&before.path, &after.path),
            _ => continue,
        };
        for part in &mut parts[start..at] {
            part.path.clone_from(&path);
        }
    }
}

/// The deepest cell two neighbours share: the cells they both stand in, then the left one's
/// next cell when both go on in the same row.
fn shared_path(left: &[Address], right: &[Address]) -> Vec<Address> {
    let common = left.iter().zip(right).take_while(|(a, b)| a == b).count();
    let mut path = left[..common].to_vec();
    if let (Some(&next), Some(&(row, _))) = (left.get(common), right.get(common))
        && next.0 == row
    {
        path.push(next);
    }
    path
}

fn render_column(out: &mut Vec<ReaderLine>, layout: &Layout<'_>, parts: &[Fragment], width: usize) {
    for part in parts {
        layout.block(out, part.number, &part.block, width);
    }
}

/// The paint of the cell a fragment stands in.
fn paint(layout: &Layout<'_>, part: &Fragment) -> Paint {
    match &part.block {
        Block::Line((segments, _)) => segments.iter().find_map(|(_, style)| style.cell_background),
        Block::Picture(n) => layout.shown[*n].cell_background,
        Block::Quote(_) => None,
    }
}

/// The paint of the cell directly holding nested row `row`.
fn holder(layout: &Layout<'_>, row: u32) -> Paint {
    let index = (row as usize).checked_sub(1)?;
    layout.enclosing.get(index).copied().flatten()?.1
}

/// The paint of a cell at nesting `depth` itself, which shows below its last line: as the
/// parts standing directly in it carry it (`Style::column_background`, also where wrappers
/// collapsed into the cell paint their own lines otherwise), or when rows nested in it hold
/// all of it, that of the cell holding the first of them.
fn column_paint(layout: &Layout<'_>, parts: &[Fragment], depth: usize) -> Paint {
    let direct = parts.iter().find_map(|part| match &part.block {
        _ if part.row_at(depth + 1).is_some() => None,
        Block::Line((segments, _)) => segments.first().map(|(_, style)| style.column_background),
        Block::Picture(n) => Some(layout.shown[*n].column_background),
        Block::Quote(_) => None,
    });
    direct.unwrap_or_else(|| {
        let nested = parts.iter().find_map(|part| part.row_at(depth + 1));
        nested.and_then(|row| holder(layout, row))
    })
}

/// Draw the parts of a cell at nesting `depth`, composing the rows nested in it; the paint
/// of each line drawn, and the cell's own paint (`column_paint`). Single-column wrappers
/// collapsed into the cell keep their own bands: text takes its own cell's paint and a nested
/// row that of the cell holding it, never the band of a wrapper above (`Bands`).
fn draw(
    out: &mut Vec<ReaderLine>,
    layout: &Layout<'_>,
    parts: &[Fragment],
    width: usize,
    depth: usize,
) -> (Vec<Paint>, Paint) {
    let start = out.len();
    let mut bands = Bands::new(column_paint(layout, parts, depth));
    for chunk in parts.chunk_by(|a, b| a.row_at(depth + 1) == b.row_at(depth + 1)) {
        if let Some(row) = chunk[0].row_at(depth + 1) {
            bands.band(holder(layout, row));
            table_row(out, layout, chunk, width, depth + 1);
        } else {
            for part in chunk {
                if part.blank() {
                    bands.gap();
                } else {
                    bands.band(paint(layout, part));
                }
                layout.block(out, part.number, &part.block, width);
                bands.fill(out.len() - start);
            }
        }
        bands.fill(out.len() - start);
    }
    bands.finish()
}

/// The paint of each line `draw` draws. A blank line with no style of its own continues the
/// band around it rather than leaving a stripe, where the lines on both sides share one;
/// elsewhere it shows the cell's own paint, as do the lines before the first band and after
/// the last. A painted blank line carries its cell's paint itself (`assign_blanks`).
struct Bands {
    paints: Vec<Paint>,
    /// The paint of the cell itself (`column_paint`).
    below: Paint,
    /// The band of the last line that is not an unstyled blank; the cell's own before any.
    band: Paint,
    /// Where, among `paints`, the unstyled blank lines since that line start.
    gap: Option<usize>,
}

impl Bands {
    fn new(below: Paint) -> Self {
        Self {
            paints: Vec::new(),
            below,
            band: below,
            gap: None,
        }
    }

    /// Unstyled blank lines follow.
    fn gap(&mut self) {
        self.gap.get_or_insert(self.paints.len());
    }

    /// A line painted `band` follows, which settles the blank lines before it.
    fn band(&mut self, band: Paint) {
        self.settle(band);
        self.band = band;
    }

    /// The blank lines since the last band take it when `after`, the band below them, is the
    /// same; else the cell's own paint.
    fn settle(&mut self, after: Paint) {
        if let Some(from) = self.gap.take() {
            let paint = if self.band == after {
                after
            } else {
                self.below
            };
            self.paints[from..].fill(paint);
        }
    }

    /// The lines drawn up to `len` take the current band, until blank ones settle.
    fn fill(&mut self, len: usize) {
        self.paints.resize(len, self.band);
    }

    fn finish(mut self) -> (Vec<Paint>, Paint) {
        self.settle(self.below);
        (self.paints, self.below)
    }
}

/// A spacer cell (only invisible text, such as `&nbsp;`) beside content takes no column, unless
/// it is painted unlike the content cell on each side of it: then it is a bar of its paint. A
/// painted table, row or outer cell paints the spacers in it as the content, so they take none.
/// A row made only of spacers keeps them, so its vertical padding and painted band remain.
fn cells<'a>(
    layout: &Layout<'_>,
    row: &'a [Fragment],
    measure: usize,
    depth: usize,
) -> Vec<Cell<'a>> {
    let cells: Vec<_> = row
        .chunk_by(|a, b| a.cell_at(depth) == b.cell_at(depth))
        .filter_map(|parts| Cell::new(layout, parts, measure, depth))
        .collect();
    if cells.iter().all(|cell| cell.blank) {
        return cells;
    }
    let grounds: Vec<_> = (cells.iter().enumerate())
        .filter(|(_, cell)| !cell.blank)
        .map(|(at, cell)| (at, ground(layout, cell, depth)))
        .collect();
    (cells.into_iter().enumerate())
        .filter_map(|(at, cell)| {
            if !cell.blank {
                return Some(cell);
            }
            bar(layout, &cell, at, &grounds)
        })
        .collect()
}

/// The paint a content cell lies on: its first line's, or when it opens with a nested row, that
/// of the cell holding the row.
fn ground(layout: &Layout<'_>, cell: &Cell<'_>, depth: usize) -> Paint {
    let part = cell.parts.iter().find(|part| !part.blank())?;
    match part.row_at(depth + 1) {
        Some(row) => holder(layout, row),
        None => paint(layout, part),
    }
}

/// Spacer `cell`, at `at` in its row, as a bar of its paint; nothing when it has no paint or
/// the nearest content cell on either side lies on the same (`grounds`, by place in the row).
fn bar<'a>(
    layout: &Layout<'_>,
    cell: &Cell<'a>,
    at: usize,
    grounds: &[(usize, Paint)],
) -> Option<Cell<'a>> {
    let color = cell.parts.iter().find_map(|part| paint(layout, part))?;
    let next = grounds.partition_point(|&(content, _)| content < at);
    let beside = &grounds[next.saturating_sub(1)..grounds.len().min(next + 1)];
    if beside.iter().any(|&(_, ground)| ground == Some(color)) {
        return None;
    }
    Some(Cell {
        size: Size::Bar(color),
        ..*cell
    })
}

/// The narrowest measure, plus one gutter, that sets `cells` side by side: `BAR` for a bar and
/// `MIN_COLUMN` for any other cell, each with its gutter.
fn needed(cells: &[Cell<'_>]) -> usize {
    let column = |cell: &Cell<'_>| match cell.size {
        Size::Bar(_) => BAR,
        Size::Share | Size::Picture(_) => MIN_COLUMN,
    };
    cells.iter().map(|cell| column(cell) + GUTTER).sum()
}

/// Compose `row` at nesting `depth`, or stack its cells when they do not fit side by side. Bars
/// are all kept or all dropped: a row whose bars do not fit beside its content is composed, or
/// stacked, as it is without them, so a bar never costs the row its columns.
fn table_row(
    out: &mut Vec<ReaderLine>,
    layout: &Layout<'_>,
    row: &[Fragment],
    width: usize,
    depth: usize,
) {
    let measure = width.min(MAX_TABLE_WIDTH);
    let fits = |cells: &[Cell<'_>]| needed(cells) <= measure + GUTTER;
    let mut cells = cells(layout, row, measure, depth);
    if !fits(&cells) {
        cells.retain(|cell| !matches!(cell.size, Size::Bar(_)));
    }
    if cells.is_empty() {
        return;
    }
    if cells.len() == 1 || !fits(&cells) {
        stack(out, layout, &cells, width, depth);
        return;
    }
    let widths = column_widths(&cells, measure);
    let columns: Vec<_> = cells
        .iter()
        .zip(widths)
        .map(|(cell, width)| Column::of(layout, cell, width, depth))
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

/// Cells one below another, each line painted across the full width beneath the paint of
/// any row nested in it. `table_row` drops a row's bars before stacking it: a bar has no line
/// of its own to paint.
fn stack(
    out: &mut Vec<ReaderLine>,
    layout: &Layout<'_>,
    cells: &[Cell<'_>],
    width: usize,
    depth: usize,
) {
    let cols = u16::try_from(width).unwrap_or(u16::MAX);
    for cell in cells {
        let start = out.len();
        let (paints, _) = draw(out, layout, cell.parts, width, depth);
        for (line, paint) in out[start..].iter_mut().zip(paints) {
            if let Some(color) = paint {
                line.fills.insert(0, (0, cols, color));
            }
        }
    }
}

struct Cell<'a> {
    parts: &'a [Fragment],
    size: Size,
    /// Nothing but invisible text: a spacer.
    blank: bool,
}

/// How wide a cell's column is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    /// An equal share of the room the other columns leave.
    Share,
    /// The widest picture's rendered width, at most an equal share.
    Picture(usize),
    /// A spacer painted unlike the content beside it: `BAR` columns of this paint, its text not
    /// drawn.
    Bar([u8; 3]),
}

impl<'a> Cell<'a> {
    /// A cell of pictures (and their link markers) takes the widest one's width, and no column
    /// when none is drawn. One holding a nested row of them shares the room as prose does: the
    /// row is composed side by side, wider than any one picture.
    fn new(
        layout: &Layout<'_>,
        parts: &'a [Fragment],
        measure: usize,
        depth: usize,
    ) -> Option<Self> {
        let mut cell = Self {
            parts,
            size: Size::Share,
            blank: !parts.iter().any(Fragment::shows),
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
            let nested = parts.iter().any(|part| part.path.len() > depth + 1);
            if !nested {
                cell.size = Size::Picture(width);
            }
        }
        Some(cell)
    }
}

/// Give a bar `BAR` columns and a picture-only cell its rendered width; divide the remaining
/// room among prose cells. A header made solely of images places the last image at the far
/// edge. `table_row` composes only rows for which `needed` fits the measure.
fn column_widths(cells: &[Cell<'_>], measure: usize) -> Vec<usize> {
    let bars = cells
        .iter()
        .filter(|c| matches!(c.size, Size::Bar(_)))
        .count();
    let gutters = (cells.len() - 1) * GUTTER;
    let usable = measure - gutters - bars * BAR;
    let share = usable / (cells.len() - bars).max(1);
    let mut widths: Vec<_> = cells
        .iter()
        .map(|c| match c.size {
            Size::Share => None,
            Size::Picture(width) => Some(width.min(share)),
            Size::Bar(_) => Some(BAR),
        })
        .collect();
    let mut room = measure - gutters - widths.iter().flatten().sum::<usize>();
    let mut flexible = widths.iter().filter(|width| width.is_none()).count();
    let first_picture = cells
        .iter()
        .position(|c| matches!(c.size, Size::Picture(_)));
    if flexible == 0
        && let Some(width) = first_picture.and_then(|at| widths[at].as_mut())
    {
        *width += room;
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
    /// One per line.
    paints: Vec<Paint>,
    /// The paint of the cell itself, below its last line (`column_paint`).
    below: Paint,
}

impl Column {
    /// `cell` drawn `width` wide. A bar draws no line: its paint fills every row of the row.
    fn of(layout: &Layout<'_>, cell: &Cell<'_>, width: usize, depth: usize) -> Self {
        let mut lines = Vec::new();
        let (paints, below) = match cell.size {
            Size::Bar(color) => (Vec::new(), Some(color)),
            Size::Share | Size::Picture(_) => draw(&mut lines, layout, cell.parts, width, depth),
        };
        Self {
            lines,
            width,
            paints,
            below,
        }
    }

    /// The paint at row `y`; rows below a short column show the cell's own paint, as a
    /// browser shows a cell's background below a shorter table nested in it.
    fn paint(&self, y: usize) -> Paint {
        self.paints.get(y).copied().unwrap_or(self.below)
    }
}

/// Text keeps its real terminal offset so the same numbered marker works with the keyboard
/// and OSC 8. Pictures use offsets directly and never require a row of placeholder spaces.
fn join(columns: &[Column], message: usize, y: usize) -> ReaderLine {
    let mut joined = Joined::default();
    let last_text = columns
        .iter()
        .rposition(|col| col.lines.get(y).is_some_and(|line| !line.text().is_empty()));
    let mut x = 0;
    for (i, column) in columns.iter().enumerate() {
        let at = u16::try_from(x).unwrap_or(u16::MAX);
        let paint = column.paint(y);
        let shared = paint.is_some()
            && columns
                .get(i + 1)
                .is_some_and(|next| next.paint(y) == paint);
        if let Some(color) = paint {
            let width = column.width + if shared { GUTTER } else { 0 };
            let width = u16::try_from(width).unwrap_or(u16::MAX);
            joined.fills.push((at, width, color));
        }
        let used = column.lines.get(y).map_or(0, |line| joined.take(line, at));
        if last_text.is_some_and(|last| i < last) {
            padding(&mut joined.parts, column.width.saturating_sub(used), paint);
            padding(&mut joined.parts, GUTTER, paint.filter(|_| shared));
        }
        x += column.width + GUTTER;
    }
    joined.finish(message)
}

/// A composed line in the making, from its columns' lines.
#[derive(Default)]
struct Joined {
    parts: Vec<(String, Tone)>,
    images: Vec<RowPicture>,
    fills: Vec<(u16, u16, [u8; 3])>,
    sources: Vec<(usize, usize)>,
}

impl Joined {
    /// A column's line at offset `x`: its text, with its pictures, its paint (over the
    /// column's own) and its stored lines moved along. The text's width.
    fn take(&mut self, line: &ReaderLine, x: u16) -> usize {
        self.images
            .extend(line.pictures().map(|picture| RowPicture {
                x: picture.x.saturating_add(x),
                ..picture
            }));
        self.fills.extend(
            line.fills
                .iter()
                .map(|&(from, cols, color)| (from.saturating_add(x), cols, color)),
        );
        self.parts.extend_from_slice(line.segments());
        for range in line
            .source()
            .into_iter()
            .chain(line.extra_sources.iter().copied())
        {
            if !self.sources.contains(&range) {
                self.sources.push(range);
            }
        }
        text::width(line.text())
    }

    fn finish(self, message: usize) -> ReaderLine {
        let mut line = ReaderLine::of(LineKind::Body { message }, self.parts);
        if let Some(&(a, b)) = self.sources.first() {
            tag(std::slice::from_mut(&mut line), a, b);
            line.extra_sources.extend_from_slice(&self.sources[1..]);
        }
        line.images = self.images;
        line.fills = self.fills;
        line
    }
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
