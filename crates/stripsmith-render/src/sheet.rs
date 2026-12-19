//! Places the labels of a data set on label sheets, in whole dots.
//!
//! [`SheetLayout`] gives the dots of every cell, a [`SheetAllocator`]
//! decides which label goes into which cell, and [`SheetLayout::compose`]
//! joins both into [`ComposedSheet`]s. [`SheetLayout::page`] turns a
//! composed sheet and the scenes of its labels into a [`ScenePage`], the one
//! input of bitmap, PDF and preview.
//!
//! Labels are placed by translation alone: nothing scales, and a landscape
//! sheet turns as a whole, like a landscape page.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use stripsmith_model::{LabelSheetMedia, Padding, SheetGrid, mm_to_dots};

use crate::issue::RenderError;
use crate::scene::{DotPoint, Scene, ScenePage};
use crate::{DOT_NOISE, PageArea, PageGeometry};

/// Cell of a label sheet, counted from 0 in the design view. Displays its
/// numbers counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SheetCell {
    pub sheet: usize,
    pub column: u32,
    pub row: u32,
}

impl fmt::Display for SheetCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "sheet {}, column {}, row {}",
            self.sheet as u128 + 1,
            u64::from(self.column) + 1,
            u64::from(self.row) + 1
        )
    }
}

/// Decides which label goes into which cell. An implementation carries the
/// data it needs, such as the first free cell of a used sheet or a map of
/// pre-printed pictures. [`allocate_cells`] runs it and checks the result.
pub trait SheetAllocator {
    /// Returns one cell per label, in label order, for `labels` labels on
    /// sheets of `grid`. Cells lie inside the grid, and no cell repeats.
    /// Sheets may stay empty (see [`SheetLayout::compose`]).
    fn allocate(&self, labels: usize, grid: SheetGrid) -> Vec<SheetCell>;
}

/// Fills every cell from the first one: left to right, then down, then the
/// next sheet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FillFromStart;

impl SheetAllocator for FillFromStart {
    fn allocate(&self, labels: usize, grid: SheetGrid) -> Vec<SheetCell> {
        let columns = u64::from(grid.columns.get());
        (0..labels)
            .map(|n| {
                let cell = n as u64 % grid.labels();
                // Both are below a `u32` count of the grid.
                SheetCell {
                    sheet: (n as u64 / grid.labels()) as usize,
                    column: (cell % columns) as u32,
                    row: (cell / columns) as u32,
                }
            })
            .collect()
    }
}

/// Runs `allocator` for `labels` labels and returns the cell of each label.
/// Fails when the allocator returns another number of cells, a cell outside
/// `grid` or a cell twice.
pub fn allocate_cells(
    labels: usize,
    grid: SheetGrid,
    allocator: &dyn SheetAllocator,
) -> Result<Vec<SheetCell>, RenderError> {
    let cells = allocator.allocate(labels, grid);
    if cells.len() != labels {
        return Err(RenderError::SheetCellCount {
            labels,
            cells: cells.len(),
        });
    }
    let mut used = HashMap::with_capacity(labels);
    for (label, &cell) in cells.iter().enumerate() {
        if cell.column >= grid.columns.get() || cell.row >= grid.rows.get() {
            return Err(RenderError::SheetCellOutsideGrid { label, cell, grid });
        }
        if let Some(first) = used.insert(cell, label) {
            return Err(RenderError::DuplicateSheetCell {
                first,
                second: label,
                cell,
            });
        }
    }
    Ok(cells)
}

/// Label on a [`ComposedSheet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedLabel {
    /// Index of the label in the data set, from 0.
    pub label: usize,
    /// Top-left corner of the label on the sheet in the design view.
    pub corner: DotPoint,
}

/// Sheet with at least one label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedSheet {
    /// Number the allocator gave the sheet, from 0.
    pub sheet: usize,
    /// Labels on the sheet, in label order.
    pub labels: Vec<PlacedLabel>,
}

/// Dot grid of a label sheet at one resolution, in the design view.
///
/// The corner of every cell rounds from mm to the nearest dot on its own, so
/// rounding errors do not add up over the sheet. The label size rounds down
/// and is the same for every cell ([`PageArea::SheetLabel`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SheetLayout {
    media: LabelSheetMedia,
    dpi: u32,
}

impl SheetLayout {
    /// Returns the layout of `media` at `dpi` dots per inch. Fails for a
    /// resolution of 0 and for labels without usable area.
    pub fn new(media: &LabelSheetMedia, dpi: u32) -> Result<Self, RenderError> {
        PageGeometry::sheet_label(media, dpi).checked()?;
        Ok(Self {
            media: media.clone(),
            dpi,
        })
    }

    /// Returns the number of labels along each axis.
    pub fn grid(&self) -> SheetGrid {
        self.media.grid()
    }

    /// Returns the geometry of the whole sheet, without margins: labels clip
    /// to their own.
    pub fn sheet(&self) -> PageGeometry {
        PageGeometry {
            width_mm: self.media.paper.width,
            height_mm: self.media.paper.height,
            margins: Padding::default(),
            orientation: self.media.paper.orientation(),
            dpi: self.dpi,
            area: PageArea::Page,
        }
    }

    /// Returns the geometry of one label, the one
    /// [`crate::Renderer::scene`] draws it with.
    pub fn label(&self) -> PageGeometry {
        PageGeometry::sheet_label(&self.media, self.dpi)
    }

    /// Returns the top-left corner of the cell at `column` and `row`, both
    /// from 0. `None` outside the grid.
    pub fn corner(&self, column: u32, row: u32) -> Option<DotPoint> {
        let mm = self.media.cell_corner(column, row)?;
        let dots = |mm: f64| (mm_to_dots(mm, self.dpi) + 0.5 + DOT_NOISE).floor() as usize;
        Some(DotPoint {
            x: dots(mm.x),
            y: dots(mm.y),
        })
    }

    /// Returns the sheets that hold `labels` labels where `allocator` puts
    /// them, ordered by sheet number. Sheets that get no label are left out,
    /// so a print wastes no blank label sheet and memory follows the number
    /// of labels, whatever the sheet numbers. Fails where [`allocate_cells`]
    /// fails.
    pub fn compose(
        &self,
        labels: usize,
        allocator: &dyn SheetAllocator,
    ) -> Result<Vec<ComposedSheet>, RenderError> {
        let grid = self.grid();
        let mut sheets: BTreeMap<usize, Vec<PlacedLabel>> = BTreeMap::new();
        for (label, cell) in allocate_cells(labels, grid, allocator)?
            .into_iter()
            .enumerate()
        {
            let corner = self
                .corner(cell.column, cell.row)
                .ok_or(RenderError::SheetCellOutsideGrid { label, cell, grid })?;
            sheets
                .entry(cell.sheet)
                .or_default()
                .push(PlacedLabel { label, corner });
        }
        Ok(sheets
            .into_iter()
            .map(|(sheet, labels)| ComposedSheet { sheet, labels })
            .collect())
    }

    /// Returns `sheet` with the scene of each of its labels in place, where
    /// `scenes` gives the scene of a label index. Fails for scenes of
    /// another resolution or orientation.
    pub fn page<'a>(
        &self,
        sheet: &ComposedSheet,
        scenes: impl Fn(usize) -> &'a Scene,
    ) -> Result<ScenePage<'a>, RenderError> {
        let mut page = ScenePage::new(self.sheet());
        for placed in &sheet.labels {
            page.place(scenes(placed.label), placed.corner)?;
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests;
