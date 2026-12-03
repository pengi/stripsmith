//! Bottom data panel: rows of field values with one column per template
//! field, CSV and JSON import, CSV export and a batch preview strip.
//!
//! Rows are session data, not part of the template. An empty cell counts
//! as no value, so the field's default applies; the canvas renders the
//! selected row.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Frame, Margin, Panel, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, vec2,
};
use egui_phosphor::regular as icon;
use serde_json::Value;
use stripsmith_app::{DocId, Row, read_rows, write_csv};
use stripsmith_model::Template;
use stripsmith_render::PreviewOptions;

use crate::state::Editor;
use crate::theme::{self, IconButton};

/// Height of the panel header, points.
const HEADER_HEIGHT: f32 = 34.0;
/// Height of the batch preview strip, points.
const STRIP_HEIGHT: f32 = 84.0;
/// Width of one batch thumbnail cell, points.
const THUMB_WIDTH: f32 = 168.0;
/// Width of a value column, points.
const CELL_WIDTH: f32 = 150.0;
/// Thumbnails rendered per frame; the rest follow on the next frames.
const THUMBS_PER_FRAME: usize = 2;

/// File dialog of the data panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDialog {
    /// Asks for a CSV or JSON file to load rows from.
    Load,
    /// Asks for a CSV file to save rows to.
    Save,
}

/// Asks for a data file; tests replace the native dialog.
pub type DataPicker = Box<dyn FnMut(DataDialog) -> Option<PathBuf>>;

/// Batch thumbnail of one row.
struct Thumb {
    /// Document, revision and row content the thumbnail shows.
    key: (DocId, u64, u64),
    texture: Option<(TextureHandle, Vec2)>,
    error: Option<String>,
}

/// Rows of field values and the panel's view state.
pub struct DataState {
    /// Field values per row; never empty.
    pub rows: Vec<Row>,
    /// Index of the row the canvas shows.
    pub selected: usize,
    /// The panel shows the table; otherwise only its header.
    pub open: bool,
    pub picker: DataPicker,
    /// Columns of the last loaded file that name no template field.
    pub ignored: Vec<String>,
    thumbs: HashMap<usize, Thumb>,
    /// Pass number and thumbnails left to render in it.
    budget: (u64, usize),
}

impl Default for DataState {
    fn default() -> Self {
        Self {
            rows: vec![Row::new()],
            selected: 0,
            open: true,
            picker: Box::new(pick_dialog),
            ignored: Vec::new(),
            thumbs: HashMap::new(),
            budget: (0, 0),
        }
    }
}

/// Returns the value of `field` in `row` as text; empty when absent.
pub fn cell(row: &Row, field: &str) -> String {
    match row.get(field) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    }
}

/// Returns `row` without empty values, so field defaults apply to them.
pub fn bound_data(row: &Row) -> Row {
    row.iter()
        .filter(|(_, v)| !matches!(v, Value::Null) && v.as_str() != Some(""))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Returns a hash of the values `row` binds, for cache keys.
pub fn row_hash(row: &Row) -> u64 {
    let mut h = DefaultHasher::new();
    for (k, v) in bound_data(row) {
        k.hash(&mut h);
        v.to_string().hash(&mut h);
    }
    h.finish()
}

/// Returns the required fields without default that `row` leaves empty;
/// binding the row fails on them.
pub fn missing_fields<'a>(t: &'a Template, row: &Row) -> Vec<&'a str> {
    t.fields
        .iter()
        .filter(|f| f.required && f.default.is_none() && cell(row, &f.name).trim().is_empty())
        .map(|f| f.name.as_str())
        .collect()
}

impl DataState {
    /// Returns the selected row's values to bind.
    pub fn selected_data(&self) -> Row {
        self.rows
            .get(self.selected)
            .map(bound_data)
            .unwrap_or_default()
    }

    /// Returns (row index, field) of every missing required value.
    pub fn missing(&self, t: &Template) -> Vec<(usize, String)> {
        self.rows
            .iter()
            .enumerate()
            .flat_map(|(i, row)| {
                missing_fields(t, row)
                    .into_iter()
                    .map(move |f| (i, f.to_owned()))
            })
            .collect()
    }

    /// Replaces the rows; no rows leave one empty row.
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.rows = if rows.is_empty() {
            vec![Row::new()]
        } else {
            rows
        };
        self.selected = 0;
        self.thumbs.clear();
    }

    /// Appends an empty row after the selected one and selects it.
    pub fn add_row(&mut self) {
        let at = (self.selected + 1).min(self.rows.len());
        self.rows.insert(at, Row::new());
        self.selected = at;
        self.thumbs.clear();
    }

    /// Removes the selected row; the last row stays, emptied.
    pub fn remove_row(&mut self) {
        if self.rows.len() <= 1 {
            self.rows = vec![Row::new()];
        } else {
            self.rows.remove(self.selected);
        }
        self.selected = self.selected.min(self.rows.len() - 1);
        self.thumbs.clear();
    }

    /// Moves the values of column `old` to `new` after a field rename.
    pub fn rename_column(&mut self, old: &str, new: &str) {
        for row in &mut self.rows {
            if !row.contains_key(new)
                && let Some(v) = row.remove(old)
            {
                row.insert(new.to_owned(), v);
            }
        }
        self.thumbs.clear();
    }

    /// Resets to one empty row for a newly opened document.
    pub fn reset(&mut self) {
        self.set_rows(Vec::new());
        self.ignored.clear();
    }
}

/// Opens the native file dialog of `dialog`.
pub fn pick_dialog(dialog: DataDialog) -> Option<PathBuf> {
    match dialog {
        DataDialog::Load => rfd::FileDialog::new()
            .set_title("Load data")
            .add_filter("Data rows", &["csv", "json"])
            .pick_file(),
        DataDialog::Save => rfd::FileDialog::new()
            .set_title("Save data")
            .add_filter("CSV", &["csv"])
            .set_file_name("data.csv")
            .save_file(),
    }
}

/// Loads rows from a CSV or JSON file like the CLI's `--data`: header or
/// keys are field names; empty values are absent, so defaults apply
/// (`read_rows`).
pub fn load(editor: &mut Editor, path: &Path) {
    match read_rows(path) {
        Ok(rows) => {
            let fields: Vec<String> = editor
                .template()
                .fields
                .iter()
                .map(|f| f.name.clone())
                .collect();
            let mut ignored: Vec<String> = Vec::new();
            for row in &rows {
                for k in row.keys() {
                    if !fields.contains(k) && !ignored.contains(k) {
                        ignored.push(k.clone());
                    }
                }
            }
            let rows = rows
                .iter()
                .map(|row| {
                    let mut row = bound_data(row);
                    row.retain(|k, _| fields.contains(k));
                    row
                })
                .collect();
            editor.data.set_rows(rows);
            editor.data.ignored = ignored;
        }
        Err(e) => editor.report(e),
    }
}

/// Saves the rows as CSV with one column per template field. Empty cells
/// stay empty; reading the file back (GUI or CLI) applies the field
/// defaults to them.
pub fn save(editor: &mut Editor, path: &Path) {
    let columns: Vec<String> = editor
        .template()
        .fields
        .iter()
        .map(|f| f.name.clone())
        .collect();
    let rows: Vec<Row> = editor.data.rows.iter().map(bound_data).collect();
    if let Err(e) = write_csv(path, &columns, &rows) {
        editor.report(e);
    }
}

/// Shows the data panel at the bottom of the central area.
pub fn show(ui: &mut Ui, editor: &mut Editor) {
    let p = theme::current(ui);
    let frame = Frame::new()
        .fill(p.panel)
        .inner_margin(Margin::symmetric(10, 0));
    if editor.data.open {
        Panel::bottom("data")
            .resizable(true)
            .default_size(300.0)
            .size_range(150.0..=600.0)
            .frame(frame)
            .show(ui, |ui| {
                header(ui, editor);
                body(ui, editor);
            });
    } else {
        Panel::bottom("data-collapsed")
            .exact_size(HEADER_HEIGHT)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| header(ui, editor));
    }
}

fn header(ui: &mut Ui, editor: &mut Editor) {
    let p = theme::current(ui);
    let missing = editor.data.missing(editor.template()).len();
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 4.0;
    let caret = if editor.data.open {
        icon::CARET_DOWN
    } else {
        icon::CARET_RIGHT
    };
    let toggle = ui
        .add(
            egui::Button::new(RichText::new(format!("{caret}  Data")).family(theme::semibold()))
                .frame(false),
        )
        .on_hover_text(if editor.data.open {
            "Hide data rows"
        } else {
            "Show data rows"
        });
    if toggle.clicked() {
        editor.data.open = !editor.data.open;
    }
    let n = editor.data.rows.len();
    ui.label(
        RichText::new(format!("{n} row{}", if n == 1 { "" } else { "s" }))
            .small()
            .color(p.text_weak),
    );
    if missing > 0 {
        ui.label(
            RichText::new(format!(
                "{}  {missing} missing value{}",
                icon::WARNING,
                if missing == 1 { "" } else { "s" }
            ))
            .small()
            .color(p.warn),
        );
    }
    if !editor.data.ignored.is_empty() {
        ui.label(
            RichText::new(format!(
                "Ignored columns: {}",
                editor.data.ignored.join(", ")
            ))
            .small()
            .color(p.text_weak),
        )
        .on_hover_text("Columns of the loaded file that name no template field");
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui
            .button(format!("{}  Save data…", icon::EXPORT))
            .on_hover_text("Export the rows as CSV")
            .clicked()
            && let Some(path) = (editor.data.picker)(DataDialog::Save)
        {
            save(editor, &path);
        }
        if ui
            .button(format!("{}  Load data…", icon::FILE_ARROW_UP))
            .on_hover_text("Import rows from CSV or JSON; replaces the rows")
            .clicked()
            && let Some(path) = (editor.data.picker)(DataDialog::Load)
        {
            load(editor, &path);
        }
        theme::toolbar_separator(ui);
        if ui.add(IconButton::new(icon::MINUS, "Remove row")).clicked() {
            editor.data.remove_row();
        }
        if ui.add(IconButton::new(icon::PLUS, "Add row")).clicked() {
            editor.data.add_row();
            editor.data.open = true;
        }
    });
}

fn body(ui: &mut Ui, editor: &mut Editor) {
    // Fixed child rects: content sized from the available height would
    // grow the resizable panel a little every frame.
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let strip_top = (rect.bottom() - STRIP_HEIGHT - 14.0).max(rect.top() + 40.0);
    let table_rect = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), strip_top - 4.0));
    let strip_rect = egui::Rect::from_min_max(egui::pos2(rect.left(), strip_top), rect.max);
    for (r, is_table) in [(table_rect, true), (strip_rect, false)] {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(r.intersect(ui.clip_rect()));
        if is_table {
            table(&mut child, editor);
        } else {
            batch_strip(&mut child, editor);
        }
    }
}

fn table(ui: &mut Ui, editor: &mut Editor) {
    let p = theme::current(ui);
    let fields = editor.template().fields.clone();
    if fields.is_empty() {
        ui.add_space(6.0);
        ui.label(
            RichText::new("No fields. Add fields in the template settings (no selection).")
                .color(p.text_weak),
        );
        return;
    }
    ScrollArea::both()
        .id_salt("data-table")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("data-grid")
                .spacing([6.0, 4.0])
                .min_col_width(28.0)
                .show(ui, |ui| {
                    ui.label("");
                    for f in &fields {
                        let mut text = RichText::new(&f.name).family(theme::semibold());
                        if f.required && f.default.is_none() {
                            text = RichText::new(format!("{} *", f.name)).family(theme::semibold());
                        }
                        let mut hover = if f.label.is_empty() {
                            f.name.clone()
                        } else {
                            f.label.clone()
                        };
                        if !f.description.is_empty() {
                            hover.push('\n');
                            hover.push_str(&f.description);
                        }
                        if let Some(d) = &f.default {
                            hover.push_str(&format!("\nDefault: {d}"));
                        } else if f.required {
                            hover.push_str("\nRequired, no default");
                        }
                        ui.label(text).on_hover_text(hover);
                    }
                    ui.end_row();
                    let data = &mut editor.data;
                    for i in 0..data.rows.len() {
                        let selected = data.selected == i;
                        let label = ui
                            .add_sized(
                                [28.0, 24.0],
                                egui::Button::selectable(selected, format!("{}", i + 1)),
                            )
                            .on_hover_text(format!("Row {}: show on the canvas", i + 1));
                        let label_id = label.id;
                        label.widget_info(|| {
                            WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                selected,
                                format!("Row {}", i + 1),
                            )
                        });
                        if label.clicked() {
                            data.selected = i;
                        }
                        for f in &fields {
                            let mut value = cell(&data.rows[i], &f.name);
                            let missing =
                                f.required && f.default.is_none() && value.trim().is_empty();
                            let mut edit = TextEdit::singleline(&mut value)
                                .id_salt(("data-cell", i, &f.name))
                                .desired_width(CELL_WIDTH);
                            if let Some(d) = &f.default {
                                edit = edit.hint_text(RichText::new(d).color(p.text_weak));
                            }
                            if missing {
                                edit = edit
                                    .background_color(p.error_fill)
                                    .hint_text(RichText::new("Missing").color(p.error_text));
                            }
                            let r = ui.add_sized([CELL_WIDTH, 24.0], edit).labelled_by(label_id);
                            if missing {
                                ui.painter().rect_stroke(
                                    r.rect,
                                    CornerRadius::same(theme::RADIUS),
                                    Stroke::new(1.0, p.error_text),
                                    StrokeKind::Inside,
                                );
                                r.clone()
                                    .on_hover_text(format!("Missing required value `{}`", f.name));
                            }
                            if r.gained_focus() || r.clicked() {
                                data.selected = i;
                            }
                            if r.changed() {
                                let row = &mut data.rows[i];
                                if value.is_empty() {
                                    row.remove(&f.name);
                                } else {
                                    row.insert(f.name.clone(), Value::String(value));
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
        });
}

/// Shows small previews of all rows; only visible ones render, cached
/// per document revision and row content.
fn batch_strip(ui: &mut Ui, editor: &mut Editor) {
    let p = theme::current(ui);
    let n = editor.data.rows.len();
    let info = editor.info();
    ScrollArea::horizontal()
        .id_salt("batch-strip")
        .auto_shrink([false, true])
        .show_viewport(ui, |ui, viewport| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(THUMB_WIDTH * n as f32, STRIP_HEIGHT), Sense::hover());
            let first = (viewport.min.x / THUMB_WIDTH).floor().max(0.0) as usize;
            let last = ((viewport.max.x / THUMB_WIDTH).ceil() as usize).min(n);
            for i in first..last {
                let cell = egui::Rect::from_min_size(
                    rect.min + vec2(i as f32 * THUMB_WIDTH, 0.0),
                    vec2(THUMB_WIDTH - 8.0, STRIP_HEIGHT - 6.0),
                );
                let key = (
                    info.id.clone(),
                    info.revision,
                    row_hash(&editor.data.rows[i]),
                );
                ensure_thumb(ui.ctx(), editor, i, key);
                let selected = editor.data.selected == i;
                let response = ui.interact(cell, ui.scope_id().with(("thumb", i)), Sense::click());
                response.widget_info(|| {
                    WidgetInfo::selected(
                        egui::Role::Button,
                        true,
                        selected,
                        format!("Preview of row {}", i + 1),
                    )
                });
                paint_thumb(ui, editor, i, cell, selected, response.hovered(), &p);
                let thumb_error = editor.data.thumbs.get(&i).and_then(|t| t.error.clone());
                let response = match thumb_error {
                    Some(e) => response.on_hover_text(e),
                    None => response.on_hover_text(format!("Row {}", i + 1)),
                };
                if response.clicked() {
                    editor.data.selected = i;
                }
            }
        });
}

fn ensure_thumb(ctx: &egui::Context, editor: &mut Editor, i: usize, key: (DocId, u64, u64)) {
    if editor.data.thumbs.get(&i).is_some_and(|t| t.key == key) {
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    if editor.data.budget.0 != pass {
        editor.data.budget = (pass, THUMBS_PER_FRAME);
    }
    if editor.data.budget.1 == 0 {
        ctx.request_repaint();
        return;
    }
    editor.data.budget.1 -= 1;
    let data = bound_data(&editor.data.rows[i]);
    let rendered = editor.ws().render_labels(&editor.doc, &[data]);
    let thumb = match rendered {
        Ok(mut labels) if !labels.is_empty() => {
            let label = labels.remove(0);
            let img = label.preview(&PreviewOptions {
                scale: 1.0,
                show_printable_area: false,
                show_margins: false,
                show_frames: false,
            });
            let size = [img.width() as usize, img.height() as usize];
            let max_side = ctx.input(|i| i.max_texture_side);
            if size[0] > max_side || size[1] > max_side {
                Thumb {
                    key,
                    texture: None,
                    error: Some(format!(
                        "[canvas error]: Preview too large, {} px exceeds texture limit {max_side} px",
                        size[0].max(size[1])
                    )),
                }
            } else {
                let image = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                let texture = ctx.load_texture(format!("batch-{i}"), image, TextureOptions::LINEAR);
                Thumb {
                    key,
                    texture: Some((texture, vec2(size[0] as f32, size[1] as f32))),
                    error: None,
                }
            }
        }
        Ok(_) => Thumb {
            key,
            texture: None,
            error: None,
        },
        Err(e) => Thumb {
            key,
            texture: None,
            error: Some(e.to_string()),
        },
    };
    editor.data.thumbs.insert(i, thumb);
}

fn paint_thumb(
    ui: &Ui,
    editor: &Editor,
    i: usize,
    cell: egui::Rect,
    selected: bool,
    hovered: bool,
    p: &theme::Palette,
) {
    let painter = ui.painter();
    let fill = if selected {
        p.accent_weak
    } else if hovered {
        p.hover
    } else {
        p.canvas
    };
    painter.rect_filled(cell, CornerRadius::same(theme::RADIUS), fill);
    if selected {
        painter.rect_stroke(
            cell,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.5, p.accent),
            StrokeKind::Inside,
        );
    }
    let caption_h = 16.0;
    let area = egui::Rect::from_min_max(
        cell.min + vec2(6.0, 6.0),
        cell.max - vec2(6.0, caption_h + 2.0),
    );
    let thumb = editor.data.thumbs.get(&i);
    match thumb {
        Some(Thumb {
            texture: Some((tex, size)),
            ..
        }) => {
            let s = (area.width() / size.x).min(area.height() / size.y);
            let img = egui::Rect::from_center_size(area.center(), *size * s);
            painter.rect_filled(
                img.expand(1.0).translate(vec2(0.0, 1.0)),
                CornerRadius::same(1),
                Color32::from_black_alpha(30),
            );
            painter.image(
                tex.id(),
                img,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        Some(Thumb { error: Some(_), .. }) => {
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                format!("{}  Cannot render", icon::WARNING),
                egui::FontId::proportional(12.0),
                p.error_text,
            );
        }
        _ => {
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                icon::HOURGLASS,
                egui::FontId::proportional(16.0),
                p.text_weak,
            );
        }
    }
    let missing = !missing_fields(editor.template(), &editor.data.rows[i]).is_empty();
    let caption = if missing {
        format!("{}  Row {}", icon::WARNING, i + 1)
    } else {
        format!("Row {}", i + 1)
    };
    painter.text(
        egui::pos2(cell.center().x, cell.bottom() - 3.0),
        egui::Align2::CENTER_BOTTOM,
        caption,
        egui::FontId::proportional(11.0),
        if missing { p.warn } else { p.text_weak },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::Field;

    #[test]
    fn empty_cells_fall_back_to_defaults() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180);
        let mut name = Field::new("name");
        name.default = Some("Ada".into());
        t.fields = vec![name, Field::new("dept")];
        let mut row = Row::new();
        row.insert("name".into(), Value::String(String::new()));
        assert!(bound_data(&row).is_empty());
        assert_eq!(missing_fields(&t, &row), ["dept"]);
        row.insert("dept".into(), Value::String("R&D".into()));
        assert!(missing_fields(&t, &row).is_empty());
        assert_ne!(row_hash(&row), row_hash(&Row::new()));

        let mut data = DataState::default();
        data.add_row();
        assert_eq!((data.rows.len(), data.selected), (2, 1));
        data.remove_row();
        data.remove_row();
        assert_eq!(data.rows.len(), 1);
    }
}
