//! Label sheet rows of the Media panel: grid, gap, sheet and label margins,
//! the sizes they give one label, and a drawing of the sheet, since the
//! canvas shows one label only.

use eframe::egui::{
    self, Color32, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2,
    vec2,
};
use serde_json::json;
use stripsmith_model::{Axis, LabelSheetMedia, Padding, SheetGrid, floor_mm, format_mm};

use crate::inspector::{Form, grid, row_label};
use crate::template_panels::media_update;
use crate::theme;

/// Smallest usable label size the fields lead to, mm. Validation accepts
/// any positive size; below this the canvas shows no more than a line.
const MIN_USABLE_MM: f64 = 1.0;

/// Largest extent of the drawing, points.
const DRAWING: egui::Vec2 = vec2(220.0, 200.0);

/// Smallest label the drawing shows, points; smaller ones draw as one
/// area, which also bounds the shapes per frame.
const MIN_CELL: f32 = 4.0;

/// Returns the length on `axis` the labels of a sheet can lose together, in
/// mm. Not positive when none is left.
fn slack(s: &LabelSheetMedia, axis: Axis) -> f64 {
    f64::from(s.grid().count(axis).get()) * (s.usable_size(axis) - MIN_USABLE_MM)
}

/// Returns the largest number of labels along `axis` with the sheet margins,
/// gap and label margins of `s`.
fn max_count(s: &LabelSheetMedia, axis: Axis) -> u32 {
    let gap = s.gap.get(axis);
    let area = s.paper.outer(axis) - s.sheet_margins.across(axis) + gap;
    let label = s.label_margins.across(axis) + gap + MIN_USABLE_MM;
    // The cast saturates.
    ((area / label + 1e-9).floor() as u32).max(1)
}

/// Returns the largest gap along `axis`; `None` for one label, which has no
/// neighbour.
fn max_gap(s: &LabelSheetMedia, axis: Axis) -> Option<f64> {
    let gaps = s.grid().count(axis).get() - 1;
    (gaps > 0).then(|| floor_mm(s.gap.get(axis) + slack(s, axis) / f64::from(gaps)).max(0.0))
}

/// Returns the largest value of a sheet margin on `axis` that is `side` now.
fn max_sheet_margin(s: &LabelSheetMedia, axis: Axis, side: f64) -> f64 {
    floor_mm(side + slack(s, axis)).max(0.0)
}

/// Returns the largest value of a label margin on `axis` that is `side` now.
fn max_label_margin(s: &LabelSheetMedia, axis: Axis, side: f64) -> f64 {
    let labels = f64::from(s.grid().count(axis).get());
    floor_mm(side + slack(s, axis) / labels).max(0.0)
}

/// Returns `70 × 37.13 mm`.
pub fn size_text(width: f64, height: f64) -> String {
    format!("{} × {} mm", format_mm(width), format_mm(height))
}

/// Returns the size of one label, margins included.
pub fn label_size_text(s: &LabelSheetMedia) -> String {
    size_text(s.label_size(Axis::X), s.label_size(Axis::Y))
}

/// Returns `3 across and 8 down`.
pub fn grid_text(g: SheetGrid) -> String {
    format!("{} across and {} down", g.columns, g.rows)
}

/// Shows the rows of `s` and the drawing of the sheet.
pub(crate) fn show(ui: &mut Ui, form: &mut Form<'_>, s: &LabelSheetMedia) {
    theme::section_heading(ui, "Labels");
    grid("sheet-labels-grid").show(ui, |ui| {
        for (key, name, axis) in [
            ("columns", "Labels across", Axis::X),
            ("rows", "Labels down", Axis::Y),
        ] {
            let label = row_label(ui, name);
            form.count(
                ui,
                ("sheet-count", key),
                s.grid().count(axis).get(),
                1..=max_count(s, axis),
                |v| media_update(json!({ key: v })),
            )
            .labelled_by(label);
            ui.end_row();
        }
        for (key, name, axis, single) in [
            (
                "x",
                "Horizontal gap",
                Axis::X,
                "One label across has no gap",
            ),
            ("y", "Vertical gap", Axis::Y, "One label down has no gap"),
        ] {
            let label = row_label(ui, name);
            let max = max_gap(s, axis);
            ui.add_enabled_ui(max.is_some(), |ui| {
                form.number(
                    ui,
                    ("sheet-gap", key),
                    s.gap.get(axis),
                    0.0..=max.unwrap_or(0.0),
                    0.1,
                    " mm",
                    |v| media_update(json!({ "gap": { key: v } })),
                )
                .labelled_by(label)
                .on_disabled_hover_text(single);
            });
            ui.end_row();
        }
    });

    theme::section_heading(ui, "Margins");
    margin_rows(ui, form, s);

    theme::section_heading(ui, "Result");
    grid("sheet-size-grid").show(ui, |ui| {
        for (name, hover, size) in [
            (
                "Label size",
                "Size of one label, its margins included",
                [Axis::X, Axis::Y].map(|a| s.label_size(a)),
            ),
            (
                "Usable size",
                "Size of one label inside its margins: the area the canvas edits",
                [Axis::X, Axis::Y].map(|a| s.usable_size(a)),
            ),
        ] {
            let label = row_label(ui, name);
            let mut text = RichText::new(size_text(size[0], size[1]));
            if size.iter().any(|v| *v <= 0.0) {
                text = text.color(theme::current(ui).error_text);
            }
            ui.label(text).on_hover_text(hover).labelled_by(label);
            ui.end_row();
        }
    });
    ui.add_space(4.0);
    drawing(ui, s);
    ui.add_space(4.0);
}

/// Shows the margins as a table: one row per side, the margin of the sheet
/// and of every label side by side.
fn margin_rows(ui: &mut Ui, form: &mut Form<'_>, s: &LabelSheetMedia) {
    let weak = theme::current(ui).text_weak;
    let side = |m: &Padding, key: &str| match key {
        "top" => m.top,
        "bottom" => m.bottom,
        "left" => m.left,
        _ => m.right,
    };
    egui::Grid::new("sheet-margins-grid")
        .num_columns(3)
        .spacing([10.0, 8.0])
        .min_col_width(72.0)
        .show(ui, |ui| {
            ui.label("");
            ui.label(RichText::new("Sheet").color(weak))
                .on_hover_text("Space at the edges of the sheet outside all labels");
            ui.label(RichText::new("Label").color(weak))
                .on_hover_text("Unused space inside the edges of every label");
            ui.end_row();
            for (key, name, axis) in [
                ("top", "Top", Axis::Y),
                ("bottom", "Bottom", Axis::Y),
                ("left", "Left", Axis::X),
                ("right", "Right", Axis::X),
            ] {
                row_label(ui, name);
                let sheet = side(&s.sheet_margins, key);
                let label = side(&s.label_margins, key);
                for (group, what, value, max) in [
                    (
                        "sheet_margins",
                        "sheet",
                        sheet,
                        max_sheet_margin(s, axis, sheet),
                    ),
                    (
                        "label_margins",
                        "label",
                        label,
                        max_label_margin(s, axis, label),
                    ),
                ] {
                    let r = form.number(ui, (group, key), value, 0.0..=max, 0.1, " mm", |v| {
                        media_update(json!({ group: { key: v } }))
                    });
                    // Row and column name the field for the eye; screen
                    // readers and tests get both in one label.
                    ui.ctx().accesskit_node_builder(r.id, |n| {
                        n.set_label(format!("{name} {what} margin"));
                    });
                }
                ui.end_row();
            }
        });
}

/// Draws the sheet: the outline of every label, its usable area tinted.
fn drawing(ui: &mut Ui, s: &LabelSheetMedia) {
    let (width, height) = (s.paper.width as f32, s.paper.height as f32);
    if !(width > 0.0 && height > 0.0) {
        return;
    }
    let max = vec2(DRAWING.x.min(ui.available_width() - 2.0), DRAWING.y);
    let scale = (max.x / width).min(max.y / height);
    let size = vec2(width, height) * scale;
    // One point around the sheet for its outline.
    let (rect, response) = ui.allocate_exact_size(size + vec2(2.0, 2.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, "Label sheet drawing"));
    if ui.is_rect_visible(rect) {
        let p = theme::current(ui);
        let sheet = Rect::from_center_size(rect.center(), size);
        let painter = ui.painter();
        painter.rect_filled(sheet, CornerRadius::ZERO, p.surface);
        for shape in shapes(s, scale) {
            let on_screen = |r: Rect| {
                Rect::from_min_max(
                    sheet.min + r.min.to_vec2() * scale,
                    sheet.min + r.max.to_vec2() * scale,
                )
            };
            let outline = |r: Rect, color: Color32| {
                painter.rect_stroke(
                    r,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, color),
                    StrokeKind::Inside,
                );
            };
            if let Some(usable) = shape.usable {
                painter.rect_filled(on_screen(usable), CornerRadius::ZERO, p.accent_weak);
            }
            outline(on_screen(shape.label), p.bounds_outline);
        }
        painter.rect_stroke(
            sheet,
            CornerRadius::ZERO,
            Stroke::new(1.0, p.text_weak),
            StrokeKind::Outside,
        );
    }
    response.on_hover_text(format!(
        "Sheet with {} labels, {}\nTinted: usable area",
        s.grid().labels(),
        grid_text(s.grid())
    ));
}

/// Label on the drawing, in mm on the sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cell {
    label: Rect,
    /// Area inside the label margins; `None` when they leave none.
    usable: Option<Rect>,
}

/// Returns the labels of the sheet drawn at `scale` points per mm. Labels
/// too small to tell apart give one shape that covers them all; labels
/// without size give none.
fn shapes(s: &LabelSheetMedia, scale: f32) -> Vec<Cell> {
    let (w, h) = (s.label_size(Axis::X), s.label_size(Axis::Y));
    if !(w > 0.0 && h > 0.0) {
        return Vec::new();
    }
    let corner = |column, row| {
        s.cell_corner(column, row)
            .map(|c| pos2(c.x as f32, c.y as f32))
    };
    let size = vec2(w as f32, h as f32);
    if size.min_elem() * scale < MIN_CELL {
        let last = corner(s.columns.get() - 1, s.rows.get() - 1);
        return corner(0, 0)
            .zip(last)
            .map(|(first, last)| Rect::from_min_max(first, last + size))
            .map(|label| Cell {
                label,
                usable: Some(label),
            })
            .into_iter()
            .collect();
    }
    let m = &s.label_margins;
    (0..s.rows.get())
        .flat_map(|row| (0..s.columns.get()).map(move |column| (column, row)))
        .filter_map(|(column, row)| corner(column, row))
        .map(|corner| {
            let label = Rect::from_min_size(corner, size);
            let usable = Rect::from_min_max(
                label.min + vec2(m.left as f32, m.top as f32),
                label.max - vec2(m.right as f32, m.bottom as f32),
            );
            Cell {
                label,
                usable: usable.is_positive().then_some(usable),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use stripsmith_model::{LabelGap, PaperSpec};

    use super::*;

    fn n(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).unwrap()
    }

    fn sheet() -> LabelSheetMedia {
        LabelSheetMedia {
            gap: LabelGap { x: 2.0, y: 1.0 },
            sheet_margins: Padding {
                left: 4.0,
                right: 6.0,
                top: 10.0,
                bottom: 12.0,
            },
            label_margins: Padding::uniform(3.0),
            ..LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(3), n(8))
        }
    }

    /// Every field at its limit leaves the smallest usable size, up to the
    /// 0.01 mm the fields round to.
    #[test]
    fn limits_leave_a_usable_area() {
        let s = sheet();
        let left = |s: &LabelSheetMedia| {
            let v = s.usable_size(Axis::X);
            assert!(
                (MIN_USABLE_MM - 1e-9..MIN_USABLE_MM + 0.02).contains(&v),
                "{v}"
            );
        };
        let mut t = s.clone();
        t.gap.x = max_gap(&s, Axis::X).unwrap();
        left(&t);
        let mut t = s.clone();
        t.sheet_margins.left = max_sheet_margin(&s, Axis::X, 4.0);
        left(&t);
        let mut t = s.clone();
        t.label_margins.right = max_label_margin(&s, Axis::X, 3.0);
        left(&t);
        let mut t = s.clone();
        let max = max_count(&s, Axis::X);
        t.columns = n(max);
        assert!(t.usable_size(Axis::X) >= MIN_USABLE_MM - 1e-9);
        t.columns = n(max + 1);
        assert!(t.usable_size(Axis::X) < MIN_USABLE_MM);

        t.columns = n(1);
        assert_eq!(max_gap(&t, Axis::X), None);
        // No room left: a field can still go down to 0.
        t.label_margins = Padding::uniform(500.0);
        assert_eq!(max_label_margin(&t, Axis::X, 0.0), 0.0);
        assert_eq!(max_sheet_margin(&t, Axis::X, 4.0), 0.0);
        assert_eq!(max_count(&t, Axis::X), 1);
    }

    #[test]
    fn drawing_follows_the_cells() {
        let s = sheet();
        let cells = shapes(&s, 0.5);
        assert_eq!(cells.len(), 24);
        let last = cells.last().unwrap();
        assert!((last.label.max - pos2(204.0, 285.0)).length() < 1e-3);
        let usable = last.usable.unwrap();
        assert!((usable.max - pos2(201.0, 282.0)).length() < 1e-3);

        let dense = LabelSheetMedia {
            columns: NonZeroU32::MAX,
            gap: LabelGap::default(),
            ..s.clone()
        };
        assert_eq!(shapes(&dense, 0.5).len(), 1);
        let margins = LabelSheetMedia {
            label_margins: Padding::uniform(40.0),
            ..s.clone()
        };
        assert!(shapes(&margins, 0.5).iter().all(|c| c.usable.is_none()));
        let none = LabelSheetMedia {
            gap: LabelGap { x: 500.0, y: 0.0 },
            ..s
        };
        assert!(shapes(&none, 0.5).is_empty());
    }
}
