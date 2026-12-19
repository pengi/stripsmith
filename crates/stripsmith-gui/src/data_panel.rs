//! Data panel: rows of field values with one column per template field and
//! the label length, page or sheet position of each row, CSV and JSON
//! import, CSV export and a batch preview strip. A column header dragged onto
//! the label adds a text bound to its field ([`crate::field_drag`]).
//!
//! Rows are session data of the document in the shared workspace
//! ([`DataRows`]), not part of the template, so MCP clients read and change
//! the rows this panel shows. An empty cell counts as no value, so the
//! field's default applies; the canvas renders the shown row.
//!
//! The panel draws the editor's copy of the rows ([`Editor::rows`]) and
//! writes each user edit to the workspace at once ([`Editor::edit_rows`]).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontSelection, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, WidgetInfo, vec2,
};
use egui_phosphor::regular as icon;
use serde_json::Value;
use stripsmith_app::{DataRows, DocId, Row, import_rows, read_rows};
use stripsmith_model::{Field, Media, WhenMissing, missing_fields};

use crate::field_drag::FieldDrag;
use crate::preview::{PreviewImage, Region};
use crate::preview_worker::{Job, Reply, SceneKey, Slot};
use crate::sheets::{self, Cells};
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
    /// Length in mm by row hash, or the message why the row has none: a
    /// failed measurement or a missing required value.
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

/// View state of the panel; the rows are the document's
/// ([`Editor::rows`]).
pub struct DataState {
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

/// Returns a hash of the values `row` binds, for cache keys.
pub fn row_hash(row: &Row) -> u64 {
    let mut h = DefaultHasher::new();
    for (k, v) in row {
        k.hash(&mut h);
        v.to_string().hash(&mut h);
    }
    h.finish()
}

/// Returns a hash of the values all `rows` bind, in order.
pub fn rows_hash<'a>(rows: impl IntoIterator<Item = &'a Row>) -> u64 {
    let mut h = DefaultHasher::new();
    let mut count = 0_usize;
    for row in rows {
        row_hash(row).hash(&mut h);
        count += 1;
    }
    count.hash(&mut h);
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
    let key = (info.id, info.revision, rows_hash(editor.rows().rows()));
    let measured = editor
        .data
        .lengths
        .as_ref()
        .filter(|l| (&l.of.0, l.of.1) == (&key.0, key.1));
    let mut todo: Vec<(u64, Row)> = Vec::new();
    for row in editor.rows().rows() {
        let h = row_hash(row);
        if !measured.is_some_and(|l| l.by_row.contains_key(&h))
            && !todo.iter().any(|(t, _)| *t == h)
        {
            todo.push((h, row.clone()));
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

impl DataState {
    /// Drops the thumbnails after a change from `old` to `new` rows. A
    /// change of one row keeps them: its old image shows until the new
    /// one arrives, the others stay valid.
    pub(crate) fn rows_changed(&mut self, old: &DataRows, new: &DataRows) {
        let (old, new) = (old.rows(), new.rows());
        if old.len() != new.len() || old.iter().zip(new).filter(|(a, b)| a != b).count() > 1 {
            self.thumbs.clear();
        }
    }

    /// Forgets what belongs to the rows of the previous document.
    pub(crate) fn reset(&mut self) {
        self.ignored.clear();
        self.thumbs.clear();
        self.lengths = None;
        self.measuring = None;
    }
}

impl Editor {
    /// Returns (row index, field) of every missing required value.
    pub fn missing_values(&self) -> Vec<(usize, String)> {
        self.rows()
            .rows()
            .iter()
            .enumerate()
            .flat_map(|(i, row)| {
                missing_fields(self.template(), row)
                    .into_iter()
                    .map(move |f| (i, f.to_owned()))
            })
            .collect()
    }

    /// Returns the last measured length of row `i`; `None` before its
    /// first measurement.
    pub fn row_length(&self, i: usize) -> Option<&Result<f64, String>> {
        let row = self.rows().rows().get(i)?;
        self.data.lengths.as_ref()?.by_row.get(&row_hash(row))
    }

    /// Returns the shortest and longest length over the rows and the
    /// number of rows measured; `None` when no row measured.
    pub fn length_range(&self) -> Option<(f64, f64, usize)> {
        length_range((0..self.rows().count()).filter_map(|i| self.row_length(i)))
    }

    /// Replaces the rows and shows the first; no rows leave one empty row.
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.edit_rows(|r| {
            r.replace(rows);
            Ok(())
        });
    }

    /// Adds an empty row after the shown one and shows it.
    pub fn add_row(&mut self) {
        self.edit_rows(|r| r.insert(r.shown() + 1, Row::new()));
    }

    /// Removes the shown row; the last row stays, emptied.
    pub fn remove_row(&mut self) {
        let shown = self.rows().shown();
        self.edit_row(shown, |r| r.remove(shown));
    }

    /// Shows row `i` on the canvas.
    pub fn show_row(&mut self, i: usize) {
        if i != self.rows().shown() {
            self.edit_row(i, |r| r.show(i));
        }
    }

    /// Applies a user edit of row `i`, unless another client replaced the
    /// row since the window last showed it: the edit was meant for the
    /// values on screen.
    fn edit_row(
        &mut self,
        i: usize,
        edit: impl FnOnce(&mut DataRows) -> stripsmith_app::Result<()>,
    ) {
        let seen = self.rows().rows().get(i).cloned();
        self.edit_rows(|r| {
            if r.rows().get(i) == seen.as_ref() {
                edit(r)
            } else {
                Ok(())
            }
        });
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
    let imported = read_rows(path).and_then(|rows| import_rows(&editor.template().fields, rows));
    match imported {
        Ok(imported) => {
            editor.set_rows(imported.rows);
            editor.data.ignored = imported.ignored;
        }
        Err(e) => editor.report(e),
    }
}

/// Saves the rows as CSV; see `Workspace::save_rows`.
pub fn save(editor: &mut Editor, path: &Path) {
    let saved = editor.ws().save_rows(&editor.doc, path);
    if let Err(e) = saved {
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
    let missing = editor.missing_values().len();
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 4.0;
    let n = editor.rows().count();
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
            editor.remove_row();
        }
        if ui.add(IconButton::new(icon::PLUS, "Add row")).clicked() {
            editor.add_row();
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

/// Returns the title of the data column of `f`: its name, and for a
/// required field the word "required" in small weak text.
fn column_title(ui: &Ui, f: &Field) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut add = |text: RichText| {
        text.append_to(&mut job, ui.style(), FontSelection::Default, Align::BOTTOM);
    };
    add(RichText::new(&f.name).family(theme::semibold()));
    if f.when_missing == WhenMissing::Required {
        let color = theme::current(ui).text_weak;
        add(RichText::new(" required").small().color(color));
    }
    job
}

/// Returns the tooltip of the data column of `f`: the description and what
/// an empty cell gives; `None` when there is nothing beyond the name.
fn column_hover(f: &Field) -> Option<String> {
    let mut lines = Vec::new();
    if !f.description.is_empty() {
        lines.push(f.description.clone());
    }
    match &f.when_missing {
        WhenMissing::Default(d) => lines.push(format!("Default: {d}")),
        WhenMissing::Required => lines.push("Required, no default".to_owned()),
        WhenMissing::Empty => {}
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Last column of the table: where or how long each row prints.
enum PrintColumn {
    /// Label length.
    Length,
    /// Page number.
    Page,
    /// Cell on the label sheets.
    Cell(Cells),
}

impl PrintColumn {
    fn of(ctx: &egui::Context, media: &Media, rows: usize) -> Self {
        match media {
            Media::Tape(_) | Media::Label(_) => Self::Length,
            Media::Page(_) => Self::Page,
            Media::LabelSheet(sheet) => Self::Cell(sheets::cells(ctx, rows, sheet.grid())),
        }
    }

    /// Returns the heading and its hover text.
    fn heading(&self) -> (&'static str, &'static str) {
        match self {
            Self::Length => ("Length", "Label length with the row's values"),
            Self::Page => ("Page", "Page number in the job; one page per row"),
            Self::Cell(_) => (
                "Position",
                "Sheet and label the row prints on when all rows print; one label per row",
            ),
        }
    }

    /// Shows the entry of row `i`, whose label measured `length`; a warning
    /// icon with the reason on hover when the row does not print.
    fn show(
        &self,
        ui: &mut Ui,
        i: usize,
        length: Option<&Result<f64, String>>,
        p: &theme::Palette,
    ) {
        match (self, length) {
            (Self::Length, _) => length_cell(ui, length, p),
            (Self::Page, Some(Err(e))) => warning_cell(ui, LENGTH_WIDTH, e, p),
            (Self::Page, _) => page_cell(ui, i + 1, p),
            (Self::Cell(_), Some(Err(e))) => warning_cell(ui, POSITION_WIDTH, e, p),
            (Self::Cell(cells), _) => match cells.as_ref() {
                Ok(cells) => {
                    let position = cells.get(i).map(sheets::cell_text).unwrap_or_default();
                    position_cell(ui, &position, p);
                }
                Err(e) => warning_cell(ui, POSITION_WIDTH, e, p),
            },
        }
    }
}

fn table(ui: &mut Ui, editor: &mut Editor) {
    let print_column = PrintColumn::of(ui.ctx(), &editor.template().media, editor.rows().count());
    let p = theme::current(ui);
    let fields = editor.template().fields.clone();
    if fields.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new("No fields. Add fields in the Fields panel.").color(p.text_weak));
        return;
    }
    let rows = editor.rows();
    // Applied after the table, which draws the editor's copy of the rows.
    let mut show: Option<usize> = None;
    let mut edits: Vec<(usize, &str, String)> = Vec::new();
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
                        // Past the drag threshold a press becomes a drag of
                        // the field onto the canvas.
                        let mut header = ui.add(
                            egui::Label::new(column_title(ui, f))
                                .selectable(false)
                                .sense(Sense::click_and_drag()),
                        );
                        if let Some(text) = column_hover(f) {
                            header = header.on_hover_text(text);
                        }
                        header.dnd_set_drag_payload(FieldDrag {
                            field: f.name.clone(),
                        });
                        if header.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                    }
                    let (heading, hover) = print_column.heading();
                    ui.label(
                        RichText::new(heading)
                            .family(theme::semibold())
                            .color(p.text_weak),
                    )
                    .on_hover_text(hover);
                    ui.end_row();
                    for (i, row) in rows.rows().iter().enumerate() {
                        let selected = rows.shown() == i;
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
                            show = Some(i);
                        }
                        for f in &fields {
                            let mut value = cell(row, &f.name);
                            let missing = f.is_missing(row);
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
                                show = Some(i);
                            }
                            if r.changed() {
                                edits.push((i, &f.name, value));
                            }
                        }
                        print_column.show(ui, i, editor.row_length(i), &p);
                        ui.end_row();
                    }
                });
        });
    for (i, field, value) in edits {
        editor.edit_row(i, |r| r.set_cell(i, field, &value));
    }
    if let Some(i) = show {
        editor.show_row(i);
    }
}

/// Width of the length column, points.
const LENGTH_WIDTH: f32 = 64.0;
/// Width of the sheet position column, points.
const POSITION_WIDTH: f32 = 180.0;

/// Shows the label length of a row, or a warning icon with the reason it
/// has none on hover.
fn length_cell(ui: &mut Ui, length: Option<&Result<f64, String>>, p: &theme::Palette) {
    let size = [LENGTH_WIDTH, 24.0];
    match length {
        Some(Ok(mm)) => {
            ui.add_sized(
                size,
                egui::Label::new(RichText::new(format!("{mm:.1} mm")).color(p.text_weak)),
            );
        }
        Some(Err(e)) => warning_cell(ui, LENGTH_WIDTH, e, p),
        None => {
            ui.add_sized(size, egui::Label::new(""));
        }
    }
}

/// Shows a warning icon with `reason` on hover in a cell of `width` points.
fn warning_cell(ui: &mut Ui, width: f32, reason: &str, p: &theme::Palette) {
    ui.add_sized(
        [width, 24.0],
        egui::Label::new(RichText::new(icon::WARNING).color(p.warn)),
    )
    .on_hover_text(reason);
}

/// Shows the number of the page a row prints.
fn page_cell(ui: &mut Ui, page: usize, p: &theme::Palette) {
    ui.add_sized(
        [LENGTH_WIDTH, 24.0],
        egui::Label::new(RichText::new(format!("{page}")).color(p.text_weak)),
    );
}

/// Shows the sheet, column and row a label prints at, aligned at the start:
/// the words form columns over the rows.
fn position_cell(ui: &mut Ui, position: &str, p: &theme::Palette) {
    let size = vec2(POSITION_WIDTH, 24.0);
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_size(size);
        ui.label(RichText::new(position).color(p.text_weak));
    });
}

/// Shows small previews of all rows; only visible ones render, cached
/// per document revision and row content.
fn batch_strip(ui: &mut Ui, editor: &mut Editor) {
    let p = theme::current(ui);
    let n = editor.rows().count();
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
                    row_hash(&editor.rows().rows()[i]),
                );
                let area = thumb_area(cell);
                ensure_thumb(ui.ctx(), editor, i, key, area.size());
                let selected = editor.rows().shown() == i;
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
                    editor.show_row(i);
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
            data: editor.rows().rows()[i].clone(),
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
    let missing = !missing_fields(editor.template(), &editor.rows().rows()[i]).is_empty();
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
    }
}
