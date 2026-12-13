//! New, open, save and save-as, the unsaved-changes prompt and the
//! new-document dialog.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Id, Modal, RichText, ViewportCommand};
use stripsmith_model::{DEFAULT_RESOLUTION, device_profiles, resolutions};

use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor};
use crate::theme;

/// Name of new, unsaved documents.
pub const UNTITLED: &str = "Untitled";

/// Action that replaces or closes the open document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    New,
    /// Asks for a file to open.
    Open,
    /// Opens a known file (recent files list).
    OpenPath(PathBuf),
    Quit,
}

/// Settings of the new-document dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct NewDialog {
    pub name: String,
    pub width_mm: f64,
    /// Resolution of the new template, dots per inch.
    pub dpi: u32,
}

/// Open dialogs and close handling.
#[derive(Debug, Default)]
pub struct FileState {
    /// Action waiting for the answer to the unsaved-changes prompt.
    pub prompt: Option<Action>,
    pub new_dialog: Option<NewDialog>,
    /// Lets the next close request through.
    pub allow_close: bool,
    /// Recently opened or saved files, most recent first.
    pub recent: Vec<PathBuf>,
    /// Resolution of the default printer's model; new documents take it.
    /// `None` (no default printer, printer integration off): 180 dpi.
    pub printer_dpi: Option<u32>,
}

impl FileState {
    /// Returns whether a modal dialog is open.
    pub fn modal_open(&self) -> bool {
        self.prompt.is_some() || self.new_dialog.is_some()
    }
}

/// Runs `action`, first asking about unsaved changes.
pub fn request(ctx: &egui::Context, editor: &mut Editor, files: &mut FileState, action: Action) {
    editor.commit_pending();
    if editor.is_dirty() {
        files.prompt = Some(action);
    } else {
        perform(ctx, editor, files, action);
    }
}

fn perform(ctx: &egui::Context, editor: &mut Editor, files: &mut FileState, action: Action) {
    match action {
        Action::New => {
            let width = editor
                .template()
                .media
                .as_tape()
                .map_or(0.0, |tape| tape.size);
            files.new_dialog = Some(NewDialog {
                name: UNTITLED.to_owned(),
                width_mm: if width > 0.0 {
                    width
                } else {
                    DEFAULT_TAPE_WIDTH_MM
                },
                dpi: files.printer_dpi.unwrap_or(DEFAULT_RESOLUTION),
            });
        }
        Action::Open => {
            let mut dialog =
                rfd::FileDialog::new().add_filter("Stripsmith template", &["strip", "json"]);
            if let Some(dir) = current_dir(editor) {
                dialog = dialog.set_directory(dir);
            }
            if let Some(path) = dialog.pick_file() {
                open_path(editor, &path);
            }
        }
        Action::OpenPath(path) => {
            if !open_path(editor, &path) {
                files.recent.retain(|p| *p != path);
            }
        }
        Action::Quit => {
            files.allow_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

fn current_dir(editor: &Editor) -> Option<PathBuf> {
    editor
        .info()
        .path
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

/// Maps a file inside a bundle directory (`template.json`,
/// `manifest.json`) to the directory, so directory bundles open from the
/// file dialog; other paths stay as they are.
pub fn bundle_root(path: &Path) -> PathBuf {
    let is_bundle_file = path
        .file_name()
        .is_some_and(|n| n == "template.json" || n == "manifest.json");
    match path.parent() {
        Some(dir) if is_bundle_file && dir.join("manifest.json").is_file() => dir.to_path_buf(),
        _ => path.to_path_buf(),
    }
}

/// Opens a template in place of the current document. Returns whether it
/// opened; failures show as error toasts.
pub fn open_path(editor: &mut Editor, path: &Path) -> bool {
    let opened = editor.ws().open(&bundle_root(path));
    match opened {
        Ok(id) => {
            editor.switch_to(id);
            true
        }
        Err(e) => {
            editor.report(e);
            false
        }
    }
}

/// Saves to the document's path, or asks for one. Returns whether the
/// document was saved.
pub fn save(editor: &mut Editor) -> bool {
    editor.commit_pending();
    if editor.info().path.is_none() {
        return save_as(editor);
    }
    let saved = editor.ws().save(&editor.doc, None);
    editor.refresh();
    match saved {
        Ok(_) => true,
        Err(e) => {
            editor.report(e);
            false
        }
    }
}

/// Asks for a path and saves there. A path without extension gets
/// `.strip`. Returns whether the document was saved.
pub fn save_as(editor: &mut Editor) -> bool {
    editor.commit_pending();
    let info = editor.info();
    let stem = info
        .path
        .as_deref()
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| info.name.clone());
    let mut dialog = rfd::FileDialog::new()
        .add_filter("Stripsmith bundle", &["strip"])
        .add_filter("Template JSON (no assets)", &["json"])
        .set_file_name(format!("{stem}.strip"));
    if let Some(dir) = current_dir(editor) {
        dialog = dialog.set_directory(dir);
    }
    let Some(path) = dialog.save_file() else {
        return false;
    };
    save_to(editor, &path)
}

/// Saves to `path`; the extension picks the format (see
/// `Workspace::save`), none means `.strip`.
pub fn save_to(editor: &mut Editor, path: &Path) -> bool {
    let path = if path.extension().is_none() && !path.is_dir() {
        path.with_extension("strip")
    } else {
        path.to_path_buf()
    };
    let saved = editor.ws().save(&editor.doc, Some(&path));
    editor.refresh();
    match saved {
        Ok(_) => true,
        Err(e) => {
            editor.report(e);
            false
        }
    }
}

/// Returns the flat tape widths of the printers of a resolution, ascending.
fn tape_widths(dpi: u32) -> Vec<f64> {
    let mut out: Vec<f64> = device_profiles()
        .iter()
        .filter(|p| p.dpi() == dpi)
        .flat_map(|p| p.tape_widths.iter().map(|w| w.width_mm))
        .collect();
    out.sort_by(f64::total_cmp);
    out.dedup();
    out
}

/// Creates a new document from the dialog settings in place of the
/// current one.
pub fn create(editor: &mut Editor, dialog: &NewDialog) {
    let name = if dialog.name.trim().is_empty() {
        UNTITLED
    } else {
        dialog.name.trim()
    };
    let created = editor.ws().new_document(dialog.width_mm, dialog.dpi, name);
    match created {
        Ok(id) => editor.switch_to(id),
        Err(e) => editor.report(e),
    }
}

pub(crate) fn dialog_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(20))
}

pub(crate) fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = theme::current(ui);
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .color(p.on_accent)
                .family(theme::semibold()),
        )
        .fill(p.accent)
        .min_size(egui::vec2(88.0, 28.0)),
    )
}

pub(crate) fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(text).min_size(egui::vec2(88.0, 28.0)))
}

/// Shows the modal dialogs.
pub fn show_dialogs(ctx: &egui::Context, editor: &mut Editor, files: &mut FileState) {
    if let Some(action) = files.prompt.clone() {
        let name = editor.display_name();
        let mut choice = None;
        let modal = Modal::new(Id::unique("unsaved-prompt"))
            .frame(dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading(format!("Save changes to “{name}”?"));
                ui.add_space(6.0);
                ui.label("Unsaved changes are lost otherwise.");
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "Save").clicked() {
                        choice = Some(true);
                    }
                    if secondary_button(ui, "Discard").clicked() {
                        choice = Some(false);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary_button(ui, "Cancel").clicked() {
                            ui.close();
                        }
                    });
                });
            });
        match choice {
            Some(save_first) => {
                files.prompt = None;
                if !save_first || save(editor) {
                    perform(ctx, editor, files, action);
                }
            }
            None if modal.should_close() => files.prompt = None,
            None => {}
        }
    }

    if let Some(mut dialog) = files.new_dialog.take() {
        let widths = tape_widths(dialog.dpi);
        let mut result = None;
        let modal = Modal::new(Id::unique("new-dialog"))
            .frame(dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.heading("New label");
                ui.add_space(10.0);
                egui::Grid::new("new-grid")
                    .num_columns(2)
                    .spacing([12.0, 10.0])
                    .show(ui, |ui| {
                        ui.label("Name");
                        ui.add(egui::TextEdit::singleline(&mut dialog.name).desired_width(200.0));
                        ui.end_row();
                        ui.label("Tape width");
                        egui::ComboBox::from_id_salt("new-width")
                            .selected_text(format!("{} mm", dialog.width_mm))
                            .show_ui(ui, |ui| {
                                for w in &widths {
                                    ui.selectable_value(
                                        &mut dialog.width_mm,
                                        *w,
                                        format!("{w} mm"),
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label("Resolution");
                        let before = dialog.dpi;
                        egui::ComboBox::from_id_salt("new-dpi")
                            .selected_text(format!("{} dpi", dialog.dpi))
                            .show_ui(ui, |ui| {
                                for dpi in resolutions() {
                                    ui.selectable_value(&mut dialog.dpi, dpi, format!("{dpi} dpi"));
                                }
                            });
                        if dialog.dpi != before {
                            // Keeps the closest width the new resolution has.
                            if let Some(w) = tape_widths(dialog.dpi).into_iter().min_by(|a, b| {
                                (a - dialog.width_mm)
                                    .abs()
                                    .total_cmp(&(b - dialog.width_mm).abs())
                            }) {
                                dialog.width_mm = w;
                            }
                        }
                        ui.end_row();
                    });
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "Create").clicked() {
                        result = Some(true);
                    }
                    if secondary_button(ui, "Cancel").clicked() {
                        result = Some(false);
                    }
                });
            });
        match result {
            Some(true) => create(editor, &dialog),
            Some(false) => {}
            None if modal.should_close() => {}
            None => files.new_dialog = Some(dialog),
        }
    }
}
