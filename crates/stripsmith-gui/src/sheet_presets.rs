//! Label sheet presets in the Media panel: the "Preset" dropdown, "Save as
//! preset…" with its name dialog, and "Delete preset" with its
//! confirmation. The presets live in `label_sheets.toml`
//! ([`stripsmith_app::sheet_presets`]); a template keeps its own copy of
//! the layout.
//!
//! The panel reads the file when the app starts, after its own changes and
//! when the dropdown is clicked, never every frame.

use std::path::PathBuf;

use eframe::egui::{self, Id, Modal, RichText, TextEdit, Ui};
use serde_json::to_value;
use stripsmith_app::{
    SheetPresets, delete_preset_at, describe_page_size, list_presets_at, matching_presets,
    save_preset_at,
};
use stripsmith_model::{LabelSheetMedia, PaperSpec, SheetGrid, SheetGridLayout};

use crate::files::{dialog_frame, primary_button, secondary_button};
use crate::inspector::{Form, fixed_combo};
use crate::sheet_form::label_size_text;
use crate::state::Editor;
use crate::template_panels::media_update;
use crate::theme;
use crate::toasts::Level;

/// Label shown while no preset equals the layout.
const CUSTOM: &str = "Custom";

/// Name dialog of "Save as preset…".
#[derive(Debug, Clone)]
pub struct SaveDialog {
    name: String,
    /// Layout when the dialog opened; the dialog is modal, so it stays
    /// the template's layout.
    layout: SheetGridLayout,
    /// The name exists; the next click on "Replace" overwrites it.
    confirm_replace: bool,
    error: Option<String>,
}

/// Delete confirmation. Several presets can hold the layout, for instance
/// after a copy under a new name, and then the user picks the one to delete.
#[derive(Debug, Clone, PartialEq)]
pub enum DeleteDialog {
    One(String),
    Choose {
        names: Vec<String>,
        chosen: Option<String>,
    },
}

/// Presets of the user and the dialogs that change them.
#[derive(Debug, Clone)]
pub struct PresetsState {
    /// File of the presets; `None` leaves the section out, so tests never
    /// read the user's configuration.
    path: Option<PathBuf>,
    /// Last read of the file; the message of a failed read.
    list: Result<SheetPresets, String>,
    stale: bool,
    pub save: Option<SaveDialog>,
    pub delete: Option<DeleteDialog>,
}

impl Default for PresetsState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl PresetsState {
    /// Returns the state for the presets file at `path`.
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            list: Ok(SheetPresets::new()),
            stale: true,
            save: None,
            delete: None,
        }
    }

    /// Returns whether a dialog is open.
    pub fn dialog_open(&self) -> bool {
        self.save.is_some() || self.delete.is_some()
    }

    fn reload(&mut self) {
        if let Some(path) = &self.path {
            self.list = list_presets_at(path).map_err(|e| e.to_string());
        }
        self.stale = false;
    }
}

/// Returns `A4, 3 × 8, 70 × 37 mm`.
fn describe(layout: &SheetGridLayout) -> String {
    let media = LabelSheetMedia::new(
        PaperSpec::new(layout.width, layout.height, 300),
        layout.columns,
        layout.rows,
    )
    .with_layout(layout);
    let grid = SheetGrid {
        columns: layout.columns,
        rows: layout.rows,
    };
    format!(
        "{}, {} × {}, {}",
        describe_page_size(layout.width, layout.height),
        grid.columns,
        grid.rows,
        label_size_text(&media)
    )
}

/// Shows the Preset section for the layout of `sheet`.
pub(crate) fn section(ui: &mut Ui, form: &mut Form<'_>, sheet: &LabelSheetMedia) {
    let state = &mut form.state.sheet_presets;
    if state.path.is_none() {
        return;
    }
    if state.stale {
        state.reload();
    }
    let p = theme::current(ui);
    theme::section_heading(ui, "Preset");
    let layout = sheet.layout();
    let presets = match &state.list {
        Ok(presets) => presets.clone(),
        Err(message) => {
            ui.add(egui::Label::new(RichText::new(message).color(p.error_text)).wrap());
            ui.add_space(4.0);
            SheetPresets::new()
        }
    };
    let usable = state.list.is_ok();
    let current: Vec<String> = matching_presets(&presets, &layout)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut sorted: Vec<(&String, &SheetGridLayout)> = presets.iter().collect();
    sorted.sort_by_key(|(name, _)| name.to_lowercase());

    let mut pick = None;
    let response = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt("sheet-preset"),
        &if current.is_empty() {
            CUSTOM.to_owned()
        } else {
            current.join(", ")
        },
        220.0,
        |ui| {
            if sorted.is_empty() {
                ui.label(RichText::new("No saved presets").color(p.text_weak));
            }
            for (name, preset) in &sorted {
                let selected = current.contains(name);
                let text = format!("{name}  ({})", describe(preset));
                if ui.selectable_label(selected, text).clicked() {
                    pick = Some(**preset);
                }
            }
        },
    );
    ui.ctx()
        .accesskit_node_builder(response.response.id, |n| n.set_label("Label sheet preset"));
    if response.response.clicked() {
        state.stale = true;
    }
    if let Some(preset) = pick.filter(|preset| !preset.matches(&layout))
        && let Ok(patch) = to_value(preset)
    {
        form.immediate.push(media_update(patch));
    }

    ui.add_space(6.0);
    let problem = layout.problems().into_iter().next();
    ui.horizontal(|ui| {
        let can_save = usable && problem.is_none();
        let mut save = ui.add_enabled(can_save, egui::Button::new("Save as preset…"));
        save = save.on_hover_text("Store the paper, grid, gap and margins under a name");
        if let Some(problem) = &problem {
            save = save.on_disabled_hover_text(format!("Invalid label sheet: {problem}"));
        }
        if save.clicked() {
            state.reload();
            state.save = Some(SaveDialog {
                name: String::new(),
                layout,
                confirm_replace: false,
                error: None,
            });
        }
        let delete = ui.add_enabled(
            usable && !current.is_empty(),
            egui::Button::new("Delete preset"),
        );
        let delete = delete
            .on_hover_text("Remove the preset; templates keep their layout")
            .on_disabled_hover_text("The layout matches no saved preset");
        if delete.clicked() {
            state.reload();
            state.delete = Some(match current.as_slice() {
                [one] => DeleteDialog::One(one.clone()),
                _ => DeleteDialog::Choose {
                    names: current.clone(),
                    chosen: None,
                },
            });
        }
    });
    ui.add_space(4.0);
}

/// Shows the dialogs that are open.
pub fn show_dialogs(ctx: &egui::Context, editor: &mut Editor) {
    save_dialog(ctx, editor);
    delete_dialog(ctx, editor);
}

fn save_dialog(ctx: &egui::Context, editor: &mut Editor) {
    let state = &mut editor.inspector.sheet_presets;
    let (Some(path), Some(d)) = (state.path.clone(), state.save.as_mut()) else {
        return;
    };
    let known = |name: &str| {
        state
            .list
            .as_ref()
            .is_ok_and(|presets| presets.contains_key(name.trim()))
    };
    let exists = known(&d.name);
    let mut close = false;
    let mut saved = None;
    let modal = Modal::new(Id::unique("save-sheet-preset"))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            let p = theme::current(ui);
            ui.set_width(380.0);
            ui.heading("Save label sheet preset");
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{}. Resolution and output stay with the template.",
                    describe(&d.layout)
                ))
                .color(p.text_weak),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let label = ui.label("Name").id;
                let before = d.name.clone();
                let r = ui
                    .add(TextEdit::singleline(&mut d.name).desired_width(280.0))
                    .labelled_by(label);
                if d.name != before {
                    d.confirm_replace = false;
                    d.error = None;
                }
                if !r.has_focus() && before.is_empty() && d.error.is_none() {
                    r.request_focus();
                }
            });
            if d.confirm_replace {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "Preset “{}” exists. Replace it? Templates keep their layout.",
                            d.name.trim()
                        ))
                        .color(p.text_weak),
                    )
                    .wrap(),
                );
            }
            if let Some(e) = &d.error {
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let (text, replace) = if d.confirm_replace {
                    ("Replace", true)
                } else {
                    ("Save", false)
                };
                let ready = !d.name.trim().is_empty();
                if ui
                    .add_enabled_ui(ready, |ui| primary_button(ui, text))
                    .inner
                    .clicked()
                {
                    if exists && !replace {
                        d.confirm_replace = true;
                    } else {
                        match save_preset_at(&path, &d.name, &d.layout, replace) {
                            Ok(name) => saved = Some(name),
                            Err(e) => d.error = Some(e.to_string()),
                        }
                    }
                }
                if secondary_button(ui, "Cancel").clicked() {
                    close = true;
                }
            });
        });
    if let Some(name) = saved {
        state.save = None;
        state.stale = true;
        editor
            .toasts
            .push(Level::Ok, format!("Saved preset `{name}`"));
    } else if close || modal.should_close() {
        state.save = None;
    }
}

fn delete_dialog(ctx: &egui::Context, editor: &mut Editor) {
    let state = &mut editor.inspector.sheet_presets;
    let (Some(path), Some(dialog)) = (state.path.clone(), state.delete.as_mut()) else {
        return;
    };
    let mut choice = None;
    let modal = Modal::new(Id::unique("delete-sheet-preset"))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Delete label sheet preset");
            ui.add_space(6.0);
            let target = match dialog {
                DeleteDialog::One(name) => {
                    ui.add(
                        egui::Label::new(format!(
                            "Delete preset “{name}”? Templates keep their layout. Undo does not restore a deleted preset."
                        ))
                        .wrap(),
                    );
                    Some(name.clone())
                }
                DeleteDialog::Choose { names, chosen } => {
                    ui.add(
                        egui::Label::new(
                            "Several presets hold this layout. Choose the one to delete. Templates keep their layout. Undo does not restore a deleted preset.",
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    for name in names.iter() {
                        let selected = chosen.as_deref() == Some(name.as_str());
                        if ui.radio(selected, name).clicked() {
                            *chosen = Some(name.clone());
                        }
                    }
                    chosen.clone()
                }
            };
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let delete = ui
                    .add_enabled_ui(target.is_some(), |ui| primary_button(ui, "Delete"))
                    .inner;
                if delete.clicked() {
                    choice = Some(target.clone());
                }
                if secondary_button(ui, "Cancel").clicked() {
                    choice = Some(None);
                }
            });
        });
    match choice {
        Some(Some(name)) => {
            state.delete = None;
            state.stale = true;
            match delete_preset_at(&path, &name) {
                Ok(()) => editor
                    .toasts
                    .push(Level::Ok, format!("Deleted preset `{name}`")),
                Err(e) => editor.report(e),
            }
        }
        Some(None) => state.delete = None,
        None if modal.should_close() => state.delete = None,
        None => {}
    }
}
