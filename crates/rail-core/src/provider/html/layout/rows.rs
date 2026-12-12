//! Table rows and cells for the reader's layout: each row's id and next column, the cell
//! holding it, and once the scan ends, the column of a wider row each single-cell wrapper
//! shares.

use super::{Image, Layout, Style};

/// Later rows still expose their own cells, without collapsing single-column wrappers.
const MAX_WRAPPER_ROWS: usize = 4096;

/// An open row: its id, and the column its next cell takes.
pub(super) struct Row {
    id: u32,
    next_column: Option<u8>,
}

pub(super) struct RowShape {
    /// The cell directly holding the row, with that cell's paint; once wrappers collapse, the
    /// column of a wider row it shares, with that column's paint.
    parent: Option<(u32, u8, Option<[u8; 3]>)>,
    /// The paint of the cell directly holding the row.
    paint: Option<[u8; 3]>,
    has_siblings: bool,
}

impl Layout {
    /// A row or cell named `tag`, opening in `style`, takes its row id or column, and its
    /// style the cell it is; the row a row starts.
    pub(super) fn lay_out(&mut self, tag: &[u8], style: &mut Style) -> Option<Row> {
        match tag {
            b"tr" => {
                let row = self.start_row(style);
                style.cell = None;
                style.cell_background = None;
                style.column_background = None;
                row
            }
            b"th" | b"td" => {
                style.cell = self.next_cell();
                style.cell_background = style.cell.and(style.background);
                style.column_background = style.cell_background;
                None
            }
            _ => None,
        }
    }

    /// A row opening in the cell `holder`'s style names, with that cell's paint.
    fn start_row(&mut self, holder: &Style) -> Option<Row> {
        self.rows = self.rows.checked_add(1)?;
        if self.shapes.len() < MAX_WRAPPER_ROWS {
            self.shapes.push(RowShape {
                parent: holder
                    .cell
                    .map(|(row, col)| (row, col, holder.cell_background)),
                paint: holder.cell_background,
                has_siblings: false,
            });
        }
        Some(Row {
            id: self.rows,
            next_column: Some(0),
        })
    }

    /// The next cell of the innermost row inside the innermost table.
    fn next_cell(&mut self) -> Option<(u32, u8)> {
        let at = self.scopes.last()?.row_at?;
        let row = self.scopes.get_mut(at)?.row.as_mut()?;
        let column = row.next_column?;
        row.next_column = column.checked_add(1);
        if column == 1
            && let Some(shape) = self.shapes.get_mut(row.id as usize - 1)
        {
            shape.has_siblings = true;
        }
        Some((row.id, column))
    }

    /// A single-cell wrapper in one column of a wider table shares that column's layout and
    /// lies on that column's paint (`Style::column_background`). Row IDs follow document order,
    /// so each parent's own effective column is already known. A wider row keeps its own cells;
    /// the column it sits in is returned, by row ID - 1.
    pub(in super::super) fn collapse_wrappers(
        &mut self,
        runs: &mut [(usize, Style)],
        images: &mut [(usize, Image)],
    ) -> Vec<Option<(u32, u8)>> {
        if !self.shapes.iter().any(|s| s.parent.is_some()) {
            return Vec::new();
        }
        let mut enclosing = vec![None; self.shapes.len()];
        for index in 0..self.shapes.len() {
            let shape = &self.shapes[index];
            let has_siblings = shape.has_siblings;
            let column = shape.parent.and_then(|parent @ (row, _, _)| {
                let outer = &self.shapes[row as usize - 1];
                if outer.has_siblings {
                    Some(parent)
                } else {
                    outer.parent
                }
            });
            if has_siblings {
                enclosing[index] = column.map(|(row, col, _)| (row, col));
            }
            self.shapes[index].parent = column.filter(|_| !has_siblings);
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
        enclosing
    }

    /// For each layout row, by row ID - 1, the paint of the cell directly holding it. Empty
    /// when no row sits in a painted cell.
    pub(in super::super) fn holder_paints(&self) -> Vec<Option<[u8; 3]>> {
        if self.shapes.iter().all(|s| s.paint.is_none()) {
            return Vec::new();
        }
        self.shapes.iter().map(|s| s.paint).collect()
    }

    /// A blank line inside a painted cell belongs to that cell. Between nested rows the
    /// nearest open cell is the one holding the row, even while the row itself has no address.
    pub(in super::super) fn line_break(&self) -> Style {
        let style = self.style();
        let plain = Style {
            hidden: style.hidden,
            ..Style::PLAIN
        };
        if style.hidden || style.background.is_none() {
            return plain;
        }
        let (cell, paint, column) = if style.cell.is_some() {
            (style.cell, style.cell_background, style.column_background)
        } else {
            match self.holding_cell() {
                Some((row, col, paint)) => (Some((row, col)), paint, paint),
                None => return plain,
            }
        };
        match paint {
            Some(_) => Style {
                cell,
                cell_background: paint,
                column_background: column,
                ..plain
            },
            None => plain,
        }
    }

    /// The cell holding the innermost row, inside which the innermost scope stands outside
    /// any cell, with that cell's paint.
    fn holding_cell(&self) -> Option<(u32, u8, Option<[u8; 3]>)> {
        let at = self.scopes.last()?.row_at?;
        let row = self.scopes.get(at)?.row.as_ref()?;
        self.shapes.get(row.id as usize - 1)?.parent
    }
}
