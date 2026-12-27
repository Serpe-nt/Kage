//! Where the cells of a table stand when some of them span columns or rows
//! (F692). Markdown has no spans: a cell keeps its column by the empty cells
//! written where a span covers.

use scraper::node::Element;

use super::MAX_COLUMNS;
use crate::dom::integer;

/// How far a cell reaches, itself counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
    columns: usize,
    rows: usize,
}

impl Default for Span {
    fn default() -> Self {
        Self {
            columns: 1,
            rows: 1,
        }
    }
}

impl Span {
    /// What a cell says of itself, as a browser reads it: 1 to 1000 columns;
    /// a `rowspan` of 0 reaches to the end of its group of rows.
    pub(super) fn of(cell: &Element) -> Self {
        let named = |name| {
            cell.attr(name)
                .and_then(integer)
                .and_then(|span| usize::try_from(span).ok())
        };
        Self {
            columns: named("colspan").unwrap_or(1).clamp(1, MAX_COLUMNS),
            rows: match named("rowspan") {
                None => 1,
                Some(0) => usize::MAX,
                Some(rows) => rows,
            },
        }
    }
}

/// What the cells of a table that were written cover of the rows after them.
#[derive(Debug, Default)]
pub(super) struct Covered {
    /// The row being written.
    row: usize,
    /// For every column, the first row that no cell above reaches into.
    free_from: Vec<usize>,
}

impl Covered {
    /// A row ended, one without cells too.
    pub(super) const fn next_row(&mut self) {
        self.row = self.row.saturating_add(1);
    }

    /// A group of rows (`thead`, `tbody`, `tfoot`) ended: no span leaves it.
    pub(super) fn end_group(&mut self) {
        self.free_from.clear();
    }

    /// The first column from `column` on that no cell above reaches into, at
    /// most the last a table is written with.
    pub(super) fn free_column(&self, column: usize) -> usize {
        let taken = self
            .free_from
            .iter()
            .skip(column)
            .take_while(|free_from| **free_from > self.row)
            .count();
        (column + taken).min(MAX_COLUMNS - 1)
    }

    /// A cell was written in `column`. Returns the column after it.
    pub(super) fn write(&mut self, column: usize, span: Span) -> usize {
        let end = (column + span.columns).min(MAX_COLUMNS);
        if span.rows > 1 {
            let free_from = self.row.saturating_add(span.rows);
            if self.free_from.len() < end {
                self.free_from.resize(end, 0);
            }
            for covered in &mut self.free_from[column..end] {
                *covered = free_from.max(*covered);
            }
        }
        end
    }
}
