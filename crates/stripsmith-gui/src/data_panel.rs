//! Data panel: rows of field values with one column per template
//! field and the label length of each row, CSV and JSON import, CSV
//! export and a batch preview strip. A column header dragged onto the
//! label adds a text bound to its field ([`crate::field_drag`]).
//!
//! Rows are session data, not part of the template. An empty cell counts
//! as no value, so the field's default applies; the canvas renders the
//! selected row.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Color32, CornerRadius, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    WidgetInfo, vec2,
};
use egui_phosphor::regular as icon;
use serde_json::Value;
use stripsmith_app::{DocId, Row, read_rows, write_csv};
use stripsmith_model::{Template, WhenMissing};

use crate::field_drag::FieldDrag;
use crate::preview::{PreviewImage, Region};
use crate::preview_worker::{Job, Reply, SceneKey, Slot};
use crate::state::Editor;
use crate::theme::{self, IconButton};

/// Height of the panel header, points.
const HEADER_HEIGHT: f32 = 34.0;
/// Height of the batch preview strip, points.
const STRIP_HEIGHT: f32 = 84.0;
/// Width of one batch thumbnail cell, points.
const THUMB_WIDTH: f32 = 168.0;
/// Height of a thumbnail cell's caption, points.
const CAPTION_HEIGHT: f32 = 16.0;
/// Width of a value column, points.
const CELL_WIDTH: f32 = 150.0;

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

/// Document, revision and row hash a thumbnail shows.
type ThumbKey = (DocId, u64, u64);

/// Batch thumbnail of one row, rendered by the preview worker.
enum Thumb {
    /// Requested for `key`; the previous image shows meanwhile.
    Pending {
        key: ThumbKey,
        stale: Option<PreviewImage>,
    },
    Ready {
        key: ThumbKey,
        image: PreviewImage,
    },
    /// The row cannot render: unchanged library message.
    Failed {
        key: ThumbKey,
        error: String,
    },
}

impl Thumb {
    fn key(&self) -> &ThumbKey {
        match self {
            Self::Pending { key, .. } | Self::Ready { key, .. } | Self::Failed { key, .. } => key,
        }
    }

    fn image(&self) -> Option<&PreviewImage> {
        match self {
            Self::Pending { stale, .. } => stale.as_ref(),
            Self::Ready { image, .. } => Some(image),
            Self::Failed { .. } => None,
        }
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed { error, .. } => Some(error),
            Self::Pending { .. } | Self::Ready { .. } => None,
        }
    }
}

/// Label lengths of the rows of one document revision by row hash,
/// measured by layout only (no raster) on the preview worker. Editing one
/// cell measures one row again, not all of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Lengths {
    /// Document and revision the lengths belong to.
    of: (DocId, u64),
    /// Length in mm by row hash, or the message of a failed measurement.
    by_row: HashMap<u64, Result<f64, String>>,
}

/// Returns the shortest and longest of `lengths` and how many there
/// are; `None` when none measured.
pub fn length_range<'a>(
    lengths: impl Iterator<Item = &'a Result<f64, String>>,
) -> Option<(f64, f64, usize)> {
    let ok: Vec<f64> = lengths.filter_map(|r| r.as_ref().ok()).copied().collect();
    let min = ok.iter().copied().reduce(f64::min)?;
    let max = ok.iter().copied().reduce(f64::max)?;
    Some((min, max, ok.len()))
}

/// Rows of field values and the panel's view state.
pub struct DataState {
    /// Field values per row; never empty.
    pub rows: Vec<Row>,
    /// Index of the row the canvas shows.
    pub selected: usize,
    pub picker: DataPicker,
    /// Columns of the last loaded file that name no template field.
    pub ignored: Vec<String>,
    thumbs: HashMap<usize, Thumb>,
    /// Label lengths as last measured; see [`refresh_lengths`].
    lengths: Option<Lengths>,
    /// Document, revision and rows hash of the queued measurement.
    measuring: Option<(DocId, u64, u64)>,
}

impl Default for DataState {
    fn default() -> Self {
        Self {
            rows: vec![Row::new()],
            selected: 0,
            picker: Box::new(pick_dialog),
            ignored: Vec::new(),
            thumbs: HashMap::new(),
            lengths: None,
            measuring: None,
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

/// Returns a hash of the values all `rows` bind, in order.
pub fn rows_hash(rows: &[Row]) -> u64 {
    let mut h = DefaultHasher::new();
    rows.len().hash(&mut h);
    for row in rows {
        row_hash(row).hash(&mut h);
    }
    h.finish()
}

/// Takes the worker's newest length measurement and queues one for the
/// rows of the current revision that have none. Layout only, without
/// rasterising: about 0.3 ms per row in release builds. Until the
/// measurement arrives, rows show their last measured length.
pub fn refresh_lengths(editor: &mut Editor) {
    if let Some(Reply::Measured {
        doc,
        revision,
        lengths,
    }) = editor.previews.take(Slot::Lengths)
        && doc == editor.doc
    {
        let data = &mut editor.data;
        data.measuring = None;
        let of = (doc, revision);
        match &mut data.lengths {
            Some(l) if l.of == of => l.by_row.extend(lengths),
            _ => {
                data.lengths = Some(Lengths {
                    of,
                    by_row: lengths.into_iter().collect(),
                });
            }
        }
    }
    let info = editor.info();
    let key = (info.id, info.revision, rows_hash(&editor.data.rows));
    let measured = editor
        .data
        .lengths
        .as_ref()
        .filter(|l| (&l.of.0, l.of.1) == (&key.0, key.1));
    let mut todo: Vec<(u64, Row)> = Vec::new();
    for row in &editor.data.rows {
        let h = row_hash(row);
        if !measured.is_some_and(|l| l.by_row.contains_key(&h))
            && !todo.iter().any(|(t, _)| *t == h)
        {
            todo.push((h, bound_data(row)));
        }
    }
    if todo.is_empty() || editor.data.measuring.as_ref() == Some(&key) {
        return;
    }
    editor.data.measuring = Some(key.clone());
    editor.previews.submit(
        Slot::Lengths,
        Job::Measure {
            doc: key.0,
            revision: key.1,
            rows: todo,
        },
    );
}

/// Returns the required fields without default that `row` leaves empty;
/// binding the row fails on them.
pub fn missing_fields<'a>(t: &'a Template, row: &Row) -> Vec<&'a str> {
    t.fields
        .iter()
        .filter(|f| f.when_missing == WhenMissing::Required && cell(row, &f.name).trim().is_empty())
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

    /// Returns the last measured length of row `i`; `None` before its
    /// first measurement.
    pub fn length(&self, i: usize) -> Option<&Result<f64, String>> {
        let row = self.rows.get(i)?;
        self.lengths.as_ref()?.by_row.get(&row_hash(row))
    }

    /// Returns the shortest and longest length over the rows and the
    /// number of rows measured; `None` when no row measured.
    pub fn length_range(&self) -> Option<(f64, f64, usize)> {
        length_range((0..self.rows.len()).filter_map(|i| self.length(i)))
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

/// Shows the data panel's contents: the toolbar row, the table and the
/// batch strip.
pub fn show(ui: &mut Ui, editor: &mut Editor) {
    header(ui, editor);
    body(ui, editor);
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
    let pages = editor.template().media.as_page().is_some();
    let p = theme::current(ui);
    let fields = editor.template().fields.clone();
    if fields.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new("No fields. Add fields in the Fields panel.").color(p.text_weak));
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
                        if f.when_missing == WhenMissing::Required {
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
                        match &f.when_missing {
                            WhenMissing::Default(d) => hover.push_str(&format!("\nDefault: {d}")),
                            WhenMissing::Required => hover.push_str("\nRequired, no default"),
                            WhenMissing::Empty => {}
                        }
                        // Past the drag threshold a press becomes a drag of
                        // the field onto the canvas.
                        let header = ui
                            .add(
                                egui::Label::new(text)
                                    .selectable(false)
                                    .sense(Sense::click_and_drag()),
                            )
                            .on_hover_text(hover);
                        header.dnd_set_drag_payload(FieldDrag {
                            field: f.name.clone(),
                        });
                        if header.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                    }
                    let (heading, hover) = if pages {
                        ("Page", "Page number in the job; one page per row")
                    } else {
                        ("Length", "Label length with the row's values")
                    };
                    ui.label(
                        RichText::new(heading)
                            .family(theme::semibold())
                            .color(p.text_weak),
                    )
                    .on_hover_text(hover);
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
                                f.when_missing == WhenMissing::Required && value.trim().is_empty();
                            let mut edit = TextEdit::singleline(&mut value)
                                .id_salt(("data-cell", i, &f.name))
                                .desired_width(CELL_WIDTH);
                            if let Some(d) = f.default_value() {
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
                        let length = data.length(i);
                        if pages {
                            page_cell(ui, i + 1, length, &p);
                        } else {
                            length_cell(ui, length, &p);
                        }
                        ui.end_row();
                    }
                });
        });
}

/// Width of the length column, points.
const LENGTH_WIDTH: f32 = 64.0;

/// Shows the label length of a row, or a warning icon with the error of
/// its measurement on hover.
fn length_cell(ui: &mut Ui, length: Option<&Result<f64, String>>, p: &theme::Palette) {
    let size = [LENGTH_WIDTH, 24.0];
    match length {
        Some(Ok(mm)) => {
            ui.add_sized(
                size,
                egui::Label::new(RichText::new(format!("{mm:.1} mm")).color(p.text_weak)),
            );
        }
        Some(Err(e)) => {
            ui.add_sized(
                size,
                egui::Label::new(RichText::new(icon::WARNING).color(p.warn)),
            )
            .on_hover_text(e);
        }
        None => {
            ui.add_sized(size, egui::Label::new(""));
        }
    }
}

/// Shows the page number of a row on a page template, or a warning icon
/// with the error of its measurement on hover.
fn page_cell(ui: &mut Ui, page: usize, length: Option<&Result<f64, String>>, p: &theme::Palette) {
    let size = [LENGTH_WIDTH, 24.0];
    match length {
        Some(Err(e)) => {
            ui.add_sized(
                size,
                egui::Label::new(RichText::new(icon::WARNING).color(p.warn)),
            )
            .on_hover_text(e);
        }
        _ => {
            ui.add_sized(
                size,
                egui::Label::new(RichText::new(format!("{page}")).color(p.text_weak)),
            );
        }
    }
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
                let area = thumb_area(cell);
                ensure_thumb(ui.ctx(), editor, i, key, area.size());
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
                let thumb_error = editor
                    .data
                    .thumbs
                    .get(&i)
                    .and_then(Thumb::error)
                    .map(str::to_owned);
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

/// Returns the area of a thumbnail cell the preview fits into.
fn thumb_area(cell: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        cell.min + vec2(6.0, 6.0),
        cell.max - vec2(6.0, CAPTION_HEIGHT + 2.0),
    )
}

/// Queues thumbnail `i` of `key` unless it shows or waits for that;
/// `area` is its size in points.
fn ensure_thumb(
    ctx: &egui::Context,
    editor: &mut Editor,
    i: usize,
    key: ThumbKey,
    area: egui::Vec2,
) {
    receive_thumb(editor, i);
    if editor.data.thumbs.get(&i).is_some_and(|t| *t.key() == key) {
        return;
    }
    let stale = editor
        .data
        .thumbs
        .remove(&i)
        .and_then(|t| t.image().cloned());
    editor.data.thumbs.insert(
        i,
        Thumb::Pending {
            key: key.clone(),
            stale,
        },
    );
    editor.previews.submit(
        Slot::Thumb(i),
        Job::Document {
            doc: key.0,
            revision: key.1,
            data: bound_data(&editor.data.rows[i]),
            region: Some(Region::Fit {
                size: area * ctx.pixels_per_point(),
            }),
        },
    );
    receive_thumb(editor, i);
}

/// Takes the worker's reply for thumbnail `i` when it answers the
/// pending request.
fn receive_thumb(editor: &mut Editor, i: usize) {
    let Some(Reply::Scene { scene, image }) = editor.previews.take(Slot::Thumb(i)) else {
        return;
    };
    let SceneKey::Document { doc, row, .. } = &scene.key else {
        return;
    };
    // The worker renders the current revision, which can be newer than
    // the requested one.
    let Some(Thumb::Pending { key, .. }) = editor.data.thumbs.get(&i) else {
        return;
    };
    if (&key.0, key.2) != (doc, *row) {
        return;
    }
    let key = key.clone();
    let thumb = match (&scene.built, image) {
        (Err(e), _) => Thumb::Failed {
            key,
            error: e.clone(),
        },
        (Ok(_), Some(Err(error))) => Thumb::Failed { key, error },
        (Ok(_), Some(Ok(image))) => Thumb::Ready { key, image },
        (Ok(_), None) => Thumb::Failed {
            key,
            error: "[preview error]: Missing thumbnail".to_owned(),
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
    let area = thumb_area(cell);
    let thumb = editor.data.thumbs.get(&i);
    match (thumb.and_then(Thumb::image), thumb.and_then(Thumb::error)) {
        (Some(image), _) => {
            // The texture holds one texel per physical pixel: paint it at
            // that size on whole pixels so the linear filter keeps it sharp.
            let ppp = ui.ctx().pixels_per_point();
            let [w, h] = image.texture.resolution();
            let size = vec2(w as f32, h as f32) / ppp;
            let min = (area.center() - size / 2.0).to_vec2() * ppp;
            let img = egui::Rect::from_min_size((min.round() / ppp).to_pos2(), size);
            painter.rect_filled(
                img.expand(1.0).translate(vec2(0.0, 1.0)),
                CornerRadius::same(1),
                Color32::from_black_alpha(30),
            );
            painter.image(
                image.texture.id(),
                img,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        (None, Some(_)) => {
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                format!("{}  Cannot render", icon::WARNING),
                egui::FontId::proportional(12.0),
                p.error_text,
            );
        }
        (None, None) => {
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
        let mut t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        let mut name = Field::new("name");
        name.when_missing = WhenMissing::Default("Ada".into());
        t.fields = vec![name, Field::new("dept")];
        let mut row = Row::new();
        row.insert("name".into(), Value::String(String::new()));
        assert!(bound_data(&row).is_empty());
        assert_eq!(missing_fields(&t, &row), ["dept"]);
        row.insert("dept".into(), Value::String("R&D".into()));
        assert!(missing_fields(&t, &row).is_empty());
        assert_ne!(row_hash(&row), row_hash(&Row::new()));

        let lengths = [Ok(47.4), Err("[render error]: Failed".into()), Ok(22.8)];
        assert_eq!(length_range(lengths.iter()), Some((22.8, 47.4, 2)));
        assert_eq!(
            crate::toolbar::length_range(22.8, 60.0, 3),
            "22.8–60.0 mm over 3 rows"
        );
        assert_eq!(
            crate::toolbar::length_range(47.43, 47.4, 2),
            "47.4 mm over 2 rows"
        );

        let mut data = DataState::default();
        data.add_row();
        assert_eq!((data.rows.len(), data.selected), (2, 1));
        data.remove_row();
        data.remove_row();
        assert_eq!(data.rows.len(), 1);
    }
}
