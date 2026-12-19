//! Cells the data rows of a label sheet print in. The allocator of the
//! print job decides them; panels read them from here and assume no order.

use std::collections::HashSet;
use std::num::NonZeroU32;
use std::sync::Arc;

use eframe::egui;
use eframe::egui::cache::{ComputerMut, FrameCache};
use stripsmith_app::SHEET_ALLOCATOR;
use stripsmith_model::SheetGrid;
use stripsmith_render::{SheetCell, allocate_cells};

/// Cell of each label, or the library message why there are none.
pub type Cells = Arc<Result<Vec<SheetCell>, String>>;

/// Number of labels, columns and rows.
type Key = (usize, NonZeroU32, NonZeroU32);

#[derive(Default)]
struct Allocate;

impl ComputerMut<Key, Cells> for Allocate {
    fn compute(&mut self, (labels, columns, rows): Key) -> Cells {
        let grid = SheetGrid { columns, rows };
        Arc::new(allocate_cells(labels, grid, &SHEET_ALLOCATOR).map_err(|e| e.to_string()))
    }
}

/// Returns the cell of each of `labels` labels on sheets of `grid`. Frames
/// that ask again for the same labels and grid share one allocation.
pub fn cells(ctx: &egui::Context, labels: usize, grid: SheetGrid) -> Cells {
    ctx.memory_mut(|m| {
        m.caches
            .cache::<FrameCache<Cells, Allocate>>()
            .get((labels, grid.columns, grid.rows))
            .clone()
    })
}

/// Returns the number of sheets that hold a label.
pub fn sheet_count(cells: &[SheetCell]) -> usize {
    let sheets: HashSet<usize> = cells.iter().map(|c| c.sheet).collect();
    sheets.len()
}

/// Returns the position of a cell for a table, e.g. `Sheet 1, column 2,
/// row 3`.
pub fn cell_text(cell: &SheetCell) -> String {
    let mut text = cell.to_string();
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

/// Returns `1 label`, `2 labels`.
pub fn counted(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// Returns `23 labels on 2 sheets`.
pub fn labels_on_sheets(labels: usize, sheets: usize) -> String {
    format!(
        "{} on {}",
        counted(labels, "label"),
        counted(sheets, "sheet")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_come_from_the_allocator() {
        let ctx = egui::Context::default();
        let n = |v| NonZeroU32::new(v).unwrap();
        let grid = SheetGrid {
            columns: n(3),
            rows: n(8),
        };
        let placed = cells(&ctx, 26, grid);
        let placed = placed.as_ref().as_ref().unwrap();
        assert_eq!(*placed, allocate_cells(26, grid, &SHEET_ALLOCATOR).unwrap());
        assert_eq!(sheet_count(placed), 2);
        assert_eq!(cell_text(&placed[4]), "Sheet 1, column 2, row 2");
        assert_eq!(labels_on_sheets(26, 2), "26 labels on 2 sheets");
        assert_eq!(labels_on_sheets(1, 1), "1 label on 1 sheet");
    }
}
