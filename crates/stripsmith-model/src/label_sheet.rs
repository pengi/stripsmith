//! Label sheet media: paper on a page printer holding a grid of equal
//! labels. The design is one label.
//!
//! Everything is in the design view of the paper: columns run across
//! `width`, rows down `height`, margins and gaps are horizontal and
//! vertical there. Sizes and positions of the labels follow from the paper,
//! the grid, the gap and the margins; none is stored.

use std::num::NonZeroU32;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::element::Padding;
use crate::error::ModelError;
use crate::media::{PageMedia, PaperSpec};
use crate::placement::{Axis, Point};

/// Columns of the label sheet a portrait page converts to.
pub const DEFAULT_SHEET_COLUMNS: NonZeroU32 = NonZeroU32::new(3).unwrap();

/// Rows of the label sheet a portrait page converts to.
pub const DEFAULT_SHEET_ROWS: NonZeroU32 = NonZeroU32::new(8).unwrap();

/// Blank space between neighbouring labels of a sheet, in mm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LabelGap {
    /// Horizontal space between columns in the design view.
    pub x: f64,
    /// Vertical space between rows in the design view.
    pub y: f64,
}

impl LabelGap {
    /// Returns the gap along `axis`.
    pub fn get(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.x,
            Axis::Y => self.y,
        }
    }
}

/// Number of labels of a sheet along each axis of the design view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetGrid {
    /// Labels across the width.
    pub columns: NonZeroU32,
    /// Labels down the height.
    pub rows: NonZeroU32,
}

impl SheetGrid {
    /// Returns the number of labels along `axis`.
    pub fn count(&self, axis: Axis) -> NonZeroU32 {
        match axis {
            Axis::X => self.columns,
            Axis::Y => self.rows,
        }
    }

    /// Returns the number of labels on one sheet.
    pub fn labels(&self) -> u64 {
        u64::from(self.columns.get()) * u64::from(self.rows.get())
    }
}

/// Sheet of white paper on a page printer with a grid of equal labels,
/// printed in black. The design canvas is the usable area of one label; the
/// sheet, not the label, gives the feed direction
/// ([`PaperSpec::orientation`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LabelSheetMedia {
    pub paper: PaperSpec,
    /// Labels across the width in the design view.
    pub columns: NonZeroU32,
    /// Labels down the height in the design view.
    pub rows: NonZeroU32,
    pub gap: LabelGap,
    /// Space at the edges of the sheet outside the label area, mm.
    pub sheet_margins: Padding,
    /// Unused space inside every label, mm.
    pub label_margins: Padding,
}

/// Geometry of a label sheet without the print settings: the part that
/// layouts of different templates share and that a named preset stores.
/// Paper `resolution` and `output` belong to the template.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetGridLayout {
    /// Paper width in the design view, mm.
    pub width: f64,
    /// Paper height in the design view, mm.
    pub height: f64,
    pub columns: NonZeroU32,
    pub rows: NonZeroU32,
    pub gap: LabelGap,
    /// Space at the edges of the sheet outside the label area, mm.
    pub sheet_margins: Padding,
    /// Unused space inside every label, mm.
    pub label_margins: Padding,
}

/// Largest length difference that still counts as the same, in mm. Lengths
/// read from JSON can differ from the stored value by one unit in the last
/// place.
const SAME_LENGTH_MM: f64 = 0.001;

impl SheetGridLayout {
    /// Returns whether `other` is the same layout: equal counts, lengths
    /// within [`SAME_LENGTH_MM`].
    pub fn matches(&self, other: &Self) -> bool {
        let close = |a: f64, b: f64| (a - b).abs() <= SAME_LENGTH_MM;
        let pad = |a: &Padding, b: &Padding| {
            a.values()
                .into_iter()
                .zip(b.values())
                .all(|(a, b)| close(a, b))
        };
        self.columns == other.columns
            && self.rows == other.rows
            && close(self.width, other.width)
            && close(self.height, other.height)
            && close(self.gap.x, other.gap.x)
            && close(self.gap.y, other.gap.y)
            && pad(&self.sheet_margins, &other.sheet_margins)
            && pad(&self.label_margins, &other.label_margins)
    }

    /// Returns the problems that make the layout invalid, in the wording
    /// of the template validation; empty for a valid layout.
    pub fn problems(&self) -> Vec<String> {
        let media = LabelSheetMedia::new(
            PaperSpec::new(
                self.width,
                self.height,
                crate::media::DEFAULT_PAGE_RESOLUTION,
            ),
            self.columns,
            self.rows,
        )
        .with_layout(self);
        crate::validate::label_sheet_problems(&media)
    }
}

impl LabelSheetMedia {
    /// Returns the layout of the sheet.
    pub fn layout(&self) -> SheetGridLayout {
        SheetGridLayout {
            width: self.paper.width,
            height: self.paper.height,
            columns: self.columns,
            rows: self.rows,
            gap: self.gap,
            sheet_margins: self.sheet_margins,
            label_margins: self.label_margins,
        }
    }

    /// Returns the sheet with `layout` in place of its own, keeping the
    /// resolution and output of the paper.
    pub fn with_layout(&self, layout: &SheetGridLayout) -> Self {
        Self {
            paper: PaperSpec {
                width: layout.width,
                height: layout.height,
                ..self.paper
            },
            columns: layout.columns,
            rows: layout.rows,
            gap: layout.gap,
            sheet_margins: layout.sheet_margins,
            label_margins: layout.label_margins,
        }
    }

    /// Returns a sheet of `columns` × `rows` labels that cover `paper`:
    /// no gap, no margins.
    pub fn new(paper: PaperSpec, columns: NonZeroU32, rows: NonZeroU32) -> Self {
        Self {
            paper,
            columns,
            rows,
            gap: LabelGap::default(),
            sheet_margins: Padding::default(),
            label_margins: Padding::default(),
        }
    }

    /// Returns the number of labels along each axis.
    pub fn grid(&self) -> SheetGrid {
        SheetGrid {
            columns: self.columns,
            rows: self.rows,
        }
    }

    /// Returns the size of the sheet on `axis` that no label covers, in mm:
    /// both sheet margins and the gaps.
    pub(crate) fn blank(&self, axis: Axis) -> f64 {
        let gaps = self.grid().count(axis).get() - 1;
        self.sheet_margins.across(axis) + f64::from(gaps) * self.gap.get(axis)
    }

    /// Returns the size of one label on `axis` in mm, its margins included.
    pub fn label_size(&self, axis: Axis) -> f64 {
        (self.paper.outer(axis) - self.blank(axis)) / f64::from(self.grid().count(axis).get())
    }

    /// Returns the size of one label inside its margins on `axis` in mm:
    /// the design canvas.
    pub fn usable_size(&self, axis: Axis) -> f64 {
        self.label_size(axis) - self.label_margins.across(axis)
    }

    /// Returns the top-left corner of the label at `column` and `row`, both
    /// counted from 0, in mm from the top-left corner of the sheet in the
    /// design view. `None` outside the grid.
    pub fn cell_corner(&self, column: u32, row: u32) -> Option<Point> {
        if column >= self.columns.get() || row >= self.rows.get() {
            return None;
        }
        let at = |axis, start: f64, index: u32| {
            start + f64::from(index) * (self.label_size(axis) + self.gap.get(axis))
        };
        Some(Point::new(
            at(Axis::X, self.sheet_margins.left, column),
            at(Axis::Y, self.sheet_margins.top, row),
        ))
    }

    /// Returns the margins from the sheet's edges to the usable area of the
    /// outermost labels, in mm: sheet margin plus label margin per side.
    pub fn total_margins(&self) -> Padding {
        let (s, l) = (&self.sheet_margins, &self.label_margins);
        Padding {
            left: s.left + l.left,
            right: s.right + l.right,
            top: s.top + l.top,
            bottom: s.bottom + l.bottom,
        }
    }

    /// Returns the sheet with label margins that keep the usable area of
    /// every label inside `printer`, the margins of the printer in the
    /// design view in mm: per side, the part of the printer's margin that
    /// the sheet margin does not cover. Sheet margins, gap and grid stay.
    /// Fails when a label has no usable area left.
    pub fn with_printer_margins(&self, printer: &Padding) -> Result<Self, ModelError> {
        let s = &self.sheet_margins;
        let next = Self {
            label_margins: Padding {
                left: (printer.left - s.left).max(0.0),
                right: (printer.right - s.right).max(0.0),
                top: (printer.top - s.top).max(0.0),
                bottom: (printer.bottom - s.bottom).max(0.0),
            },
            ..self.clone()
        };
        for axis in [Axis::X, Axis::Y] {
            let usable = next.usable_size(axis);
            if !(usable.is_finite() && usable > 0.0) {
                return Err(ModelError::NoUsableLabelArea {
                    axis,
                    margins: next.label_margins.across(axis),
                    label: next.label_size(axis),
                });
            }
        }
        Ok(next)
    }

    /// Returns the sheet turned to the other orientation: the paper, the
    /// grid and the gap swap their axes, and the margins turn with the
    /// design, so each stays on the same edge of the sheet. Square paper
    /// has one orientation and stays as it is.
    pub fn turned(&self) -> Self {
        if self.paper.is_square() {
            return self.clone();
        }
        Self {
            paper: self.paper.turned(),
            columns: self.rows,
            rows: self.columns,
            gap: LabelGap {
                x: self.gap.y,
                y: self.gap.x,
            },
            sheet_margins: self.paper.turned_margins(&self.sheet_margins),
            label_margins: self.paper.turned_margins(&self.label_margins),
        }
    }

    /// Returns a page on the same paper, with the total margins of the
    /// sheet ([`LabelSheetMedia::total_margins`]).
    pub fn to_page(&self) -> PageMedia {
        PageMedia {
            paper: self.paper,
            margins: self.total_margins(),
        }
    }
}

impl PageMedia {
    /// Returns a label sheet on the same paper without sheet margins or
    /// gap, the page's margins inside every label. Portrait paper gets
    /// [`DEFAULT_SHEET_COLUMNS`] × [`DEFAULT_SHEET_ROWS`] labels, landscape
    /// paper the same grid turned, so converting and turning give the same
    /// sheet in either order.
    pub fn to_label_sheet(&self) -> LabelSheetMedia {
        let (columns, rows) = if self.paper.is_landscape() {
            (DEFAULT_SHEET_ROWS, DEFAULT_SHEET_COLUMNS)
        } else {
            (DEFAULT_SHEET_COLUMNS, DEFAULT_SHEET_ROWS)
        };
        LabelSheetMedia {
            label_margins: self.margins,
            ..LabelSheetMedia::new(self.paper, columns, rows)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::media::{Enforce, Media, Orientation, PageOutput};
    use crate::tape::MaterialType;

    fn n(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).unwrap()
    }

    fn padding(left: f64, right: f64, top: f64, bottom: f64) -> Padding {
        Padding {
            left,
            right,
            top,
            bottom,
        }
    }

    /// Returns a sheet with another value in every key.
    fn sheet() -> LabelSheetMedia {
        LabelSheetMedia {
            gap: LabelGap { x: 2.0, y: 1.0 },
            sheet_margins: padding(4.0, 6.0, 10.0, 12.0),
            label_margins: padding(1.0, 2.0, 3.0, 4.0),
            ..LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(3), n(8))
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn layouts_match_within_float_noise() {
        let a = sheet().layout();
        let mut b = a;
        b.sheet_margins.left += 1e-12;
        b.width = 210.0000000000001;
        assert_ne!(a, b);
        assert!(a.matches(&b));
        b.gap.x += 0.01;
        assert!(!a.matches(&b));
        let mut c = a;
        c.columns = n(a.columns.get() + 1);
        assert!(!a.matches(&c));
    }

    #[test]
    fn label_sizes() {
        let plain = LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(3), n(8));
        assert_eq!(plain.label_size(Axis::X), 70.0);
        assert_eq!(plain.label_size(Axis::Y), 37.125);
        assert_eq!(plain.usable_size(Axis::X), 70.0);
        assert_eq!(plain.grid().labels(), 24);

        let s = sheet();
        // (210 - 10 - 2 * 2) / 3 and (297 - 22 - 7 * 1) / 8.
        assert!(near(s.label_size(Axis::X), 196.0 / 3.0));
        assert!(near(s.label_size(Axis::Y), 33.5));
        assert!(near(s.usable_size(Axis::X), 196.0 / 3.0 - 3.0));
        assert!(near(s.usable_size(Axis::Y), 26.5));
        assert_eq!(s.total_margins(), padding(5.0, 8.0, 13.0, 16.0));
    }

    #[test]
    fn cell_corners() {
        let s = sheet();
        assert_eq!(s.cell_corner(0, 0), Some(Point::new(4.0, 10.0)));
        let p = s.cell_corner(1, 2).unwrap();
        assert!(near(p.x, 4.0 + 196.0 / 3.0 + 2.0));
        assert!(near(p.y, 10.0 + 2.0 * 34.5));
        // The last label ends at the right and bottom sheet margins.
        let p = s.cell_corner(2, 7).unwrap();
        assert!(near(p.x + s.label_size(Axis::X), 204.0));
        assert!(near(p.y + s.label_size(Axis::Y), 285.0));
        assert_eq!(s.cell_corner(3, 0), None);
        assert_eq!(s.cell_corner(0, 8), None);
    }

    #[test]
    fn media_accessors_describe_one_label() {
        let m = Media::LabelSheet(sheet());
        assert_eq!(m.type_name(), "label_sheet");
        assert_eq!(m.paper(), Some(&sheet().paper));
        assert_eq!(m.resolution(), 300);
        assert_eq!(m.material().r#type, MaterialType::Paper);
        assert_eq!(m.enforce(), &Enforce::none());
        assert!(m.common().is_none() && m.system().is_none());
        assert!(m.as_tape().is_none() && m.as_page().is_none());
        assert_eq!(m.as_label_sheet(), Some(&sheet()));
        assert!(m.brother_tape().is_err());
        // The labels are wide, the portrait sheet feeds its top edge first.
        assert_eq!(m.orientation(), Orientation::Vertical);
        assert!(near(m.canvas(Axis::X).unwrap(), 196.0 / 3.0 - 3.0));
        assert!(near(m.canvas(Axis::Y).unwrap(), 26.5));
        assert!(near(m.printable_across(), 196.0 / 3.0 - 3.0));
        assert!(near(m.fixed_length().unwrap(), 33.5));
        assert!(near(m.length_for(1.0), 33.5));
        assert_eq!(m.leading(), 3.0);
    }

    #[test]
    fn wire_form() {
        let json = json!({
            "type": "label_sheet", "width": 210.0, "height": 297.0,
            "columns": 3, "rows": 8,
            "gap": {"x": 2.0, "y": 1.0},
            "sheet_margins": {"left": 4.0, "right": 6.0, "top": 10.0, "bottom": 12.0},
            "label_margins": {"left": 1.0, "right": 2.0, "top": 3.0, "bottom": 4.0},
            "resolution": 300, "output": "vector"
        });
        let media = Media::LabelSheet(sheet());
        assert_eq!(serde_json::to_value(&media).unwrap(), json);
        assert_eq!(serde_json::from_value::<Media>(json).unwrap(), media);

        let short: Media = serde_json::from_value(json!(
            {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}
        ))
        .unwrap();
        let expected = LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(3), n(8));
        assert_eq!(expected.paper.output, PageOutput::Vector);
        assert_eq!(short, Media::LabelSheet(expected));
        // One key of a pair leaves the other at 0.
        let gap: Media = serde_json::from_value(json!(
            {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8,
             "gap": {"y": 2}}
        ))
        .unwrap();
        assert_eq!(
            gap.as_label_sheet().unwrap().gap,
            LabelGap { x: 0.0, y: 2.0 }
        );
    }

    #[test]
    fn wire_form_refuses_bad_keys() {
        let full = json!(
            {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}
        );
        let error = |change: &dyn Fn(&mut serde_json::Map<String, serde_json::Value>)| {
            let mut v = full.clone();
            change(v.as_object_mut().unwrap());
            serde_json::from_value::<Media>(v).unwrap_err().to_string()
        };
        for key in ["columns", "rows"] {
            let e = error(&|v| {
                v.insert(key.into(), json!(0));
            });
            assert_eq!(e, "invalid value: integer `0`, expected a nonzero u32");
        }
        for key in ["width", "height", "columns", "rows"] {
            let e = error(&|v| {
                v.remove(key);
            });
            assert_eq!(e, format!("missing field `{key}`"));
        }
        for key in ["margins", "orientation", "label_width"] {
            let e = error(&|v| {
                v.insert(key.into(), json!(1));
            });
            assert!(e.contains(&format!("unknown field `{key}`")), "{e}");
        }
    }

    #[test]
    fn label_margins_from_printer() {
        let printer = padding(6.35, 6.35, 4.0, 12.5);
        let mut s = LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(3), n(8));
        s.label_margins = Padding::uniform(9.0);
        assert_eq!(
            s.with_printer_margins(&printer).unwrap().label_margins,
            printer
        );

        s.sheet_margins = padding(7.0, 0.0, 0.0, 10.0);
        s.gap = LabelGap { x: 1.0, y: 1.0 };
        let next = s.with_printer_margins(&printer).unwrap();
        assert_eq!(next.label_margins, padding(0.0, 6.35, 4.0, 2.5));
        assert_eq!(
            LabelSheetMedia {
                label_margins: s.label_margins,
                ..next
            },
            s
        );
    }

    #[test]
    fn printer_margins_without_usable_area() {
        // Labels of 10 × 37.125 mm.
        let s = LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(21), n(8));
        let e = s
            .with_printer_margins(&Padding::uniform(6.35))
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "[media error]: Missing usable area in label: margins across width 12.7 mm, label width 10 mm"
        );
        assert!(s.with_printer_margins(&Padding::uniform(5.0)).is_err());
        assert!(s.with_printer_margins(&Padding::uniform(4.9)).is_ok());
    }

    #[test]
    fn turning_keeps_the_sheet_edges() {
        let s = sheet();
        let t = s.turned();
        assert_eq!((t.paper.width, t.paper.height), (297.0, 210.0));
        assert_eq!((t.columns, t.rows), (n(8), n(3)));
        assert_eq!(t.gap, LabelGap { x: 1.0, y: 2.0 });
        // The top edge of the portrait sheet is the left edge of the
        // landscape design, the left edge its bottom edge.
        assert_eq!(t.sheet_margins, padding(10.0, 12.0, 6.0, 4.0));
        assert_eq!(t.label_margins, padding(3.0, 4.0, 2.0, 1.0));
        assert_eq!(t.label_size(Axis::X), s.label_size(Axis::Y));
        assert_eq!(t.label_size(Axis::Y), s.label_size(Axis::X));
        assert_eq!(t.turned(), s);

        let square = LabelSheetMedia {
            paper: PaperSpec::new(100.0, 100.0, 300),
            ..s
        };
        assert_eq!(square.turned(), square);
    }

    #[test]
    fn pages_and_label_sheets_convert() {
        let page = PageMedia {
            paper: PaperSpec {
                output: PageOutput::Raster,
                ..PaperSpec::new(297.0, 210.0, 600)
            },
            margins: padding(1.0, 2.0, 3.0, 4.0),
        };
        let s = page.to_label_sheet();
        assert_eq!(s.paper, page.paper);
        assert_eq!((s.columns.get(), s.rows.get()), (8, 3));
        assert_eq!(s.gap, LabelGap::default());
        assert!(s.sheet_margins.is_zero());
        assert_eq!(s.label_margins, page.margins);
        assert_eq!(s.to_page(), page);
        assert_eq!(sheet().to_page().margins, padding(5.0, 8.0, 13.0, 16.0));
    }

    #[test]
    fn converting_and_turning_commute() {
        let page = PageMedia::new(210.0, 297.0, padding(1.0, 2.0, 3.0, 4.0), 300);
        assert_eq!(
            page.turned().to_label_sheet(),
            page.to_label_sheet().turned()
        );
    }
}
