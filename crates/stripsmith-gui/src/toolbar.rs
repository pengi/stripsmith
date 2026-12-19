//! Top toolbar, left tool palette and bottom status bar.

use eframe::egui::{self, RichText, ThemePreference, Ui};
use egui_phosphor::regular as icon;
use stripsmith_model::LabelSheetMedia;

use crate::actions::{self, EditAction};
use crate::auto_layout;
use crate::files::{self, Action, FileState};
use crate::issues;
use crate::mcp_host::HostStatus;
use crate::panels::PanelLayout;
use crate::prefs::McpPrefs;
use crate::printer_panel::{self, PanelAction, PrinterPanel};
use crate::settings::{self, SettingsState};
use crate::state::{Editor, template_cassette};
use crate::theme::{self, IconButton};
use crate::tools::Tool;
use crate::{sheet_form, sheets};

/// Accessible label and tooltip of the toolbar's Panels button.
pub const PANELS_LABEL: &str = "Panels";

/// Requests of the toolbar to the app.
#[derive(Debug, Default)]
pub struct TopOutput {
    /// Open the print dialog.
    pub print: bool,
    /// Open the settings dialog.
    pub settings: bool,
    pub action: Option<PanelAction>,
}

/// Shows the top toolbar.
pub fn top(
    ui: &mut Ui,
    editor: &mut Editor,
    files_state: &mut FileState,
    theme_pref: &mut ThemePreference,
    printers: &mut PrinterPanel,
    panels: &mut PanelLayout,
) -> TopOutput {
    let mut out = TopOutput::default();
    let info = editor.info();
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let ctx = ui.ctx().clone();
        if ui
            .add(IconButton::new(icon::FILE_PLUS, "New (Ctrl+N)"))
            .clicked()
        {
            files::request(&ctx, editor, files_state, Action::New);
        }
        if ui
            .add(IconButton::new(icon::FOLDER_OPEN, "Open (Ctrl+O)"))
            .clicked()
        {
            files::request(&ctx, editor, files_state, Action::Open);
        }
        if let Some(path) = recent_menu(ui, &mut files_state.recent) {
            files::request(&ctx, editor, files_state, Action::OpenPath(path));
        }
        if ui
            .add(IconButton::new(icon::FLOPPY_DISK, "Save (Ctrl+S)"))
            .clicked()
        {
            files::save(editor);
        }
        if ui
            .add(IconButton::new(
                icon::FLOPPY_DISK_BACK,
                "Save as (Ctrl+Shift+S)",
            ))
            .clicked()
        {
            files::save_as(editor);
        }
        theme::toolbar_separator(ui);
        let tip = history_tooltip("Undo", info.undo_label.as_deref(), "Ctrl+Z");
        if ui
            .add_enabled(
                info.can_undo,
                IconButton::new(icon::ARROW_COUNTER_CLOCKWISE, &tip),
            )
            .clicked()
        {
            editor.undo();
        }
        let tip = history_tooltip("Redo", info.redo_label.as_deref(), "Ctrl+Shift+Z");
        if ui
            .add_enabled(info.can_redo, IconButton::new(icon::ARROW_CLOCKWISE, &tip))
            .clicked()
        {
            editor.redo();
        }
        theme::toolbar_separator(ui);
        if ui
            .add(IconButton::new(icon::MAGNIFYING_GLASS_MINUS, "Zoom out"))
            .clicked()
        {
            editor.view.step(false);
        }
        let p = theme::current(ui);
        ui.add_sized(
            [52.0, theme::ICON_BUTTON],
            egui::Label::new(
                RichText::new(format!("{:.0}%", editor.view.zoom * 100.0))
                    .color(p.text_weak)
                    .monospace(),
            ),
        )
        .on_hover_text("Zoom; 100% is physical size");
        if ui
            .add(IconButton::new(icon::MAGNIFYING_GLASS_PLUS, "Zoom in"))
            .clicked()
        {
            editor.view.step(true);
        }
        if ui
            .add(IconButton::new(icon::ARROWS_OUT, "Fit to window"))
            .clicked()
        {
            editor.view.fit_pending = true;
        }
        theme::toolbar_separator(ui);
        let has_selection = !editor.selection.is_empty();
        let mut action = actions::arrange_buttons(ui, has_selection);
        let tip = EditAction::Delete.tooltip();
        if ui
            .add_enabled(has_selection, IconButton::new(icon::TRASH, &tip))
            .clicked()
        {
            action = Some(EditAction::Delete);
        }
        theme::toolbar_separator(ui);
        if auto_layout_button(ui, editor) {
            action = Some(EditAction::AutoLayout);
        }
        if let Some(action) = action {
            actions::perform(&ctx, editor, action);
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (glyph, tip) = theme::preference_icon(*theme_pref);
            if ui.add(IconButton::new(glyph, tip)).clicked() {
                *theme_pref = theme::next_preference(*theme_pref);
                ui.ctx().set_theme(*theme_pref);
            }
            if ui.add(IconButton::new(icon::GEAR, "Settings")).clicked() {
                out.settings = true;
            }
            panels_menu(ui, panels);
            theme::toolbar_separator(ui);
            ui.add_space(4.0);
            out.action = printer_panel::pill(ui, editor, printers);
            ui.add_space(4.0);
            let tip = if printers.enabled {
                "Print… (Ctrl+P)"
            } else {
                "Printing is off in this window"
            };
            if ui
                .add_enabled(printers.enabled, IconButton::new(icon::PRINTER, tip))
                .clicked()
            {
                out.print = true;
            }
        });
    });
    out
}

/// Shows the auto layout button, disabled with the reason on hover when
/// the selection cannot be laid out; hovering it previews the frames on
/// the canvas. Returns whether it was clicked.
fn auto_layout_button(ui: &mut Ui, editor: &Editor) -> bool {
    let action = EditAction::AutoLayout;
    let (_, glyph, _) = action.describe();
    let tip = action.tooltip();
    let refusal = action.refusal(editor);
    let mut response = ui.add_enabled(refusal.is_none(), IconButton::new(glyph, &tip));
    if let Some(reason) = refusal {
        response = response.on_disabled_hover_text(reason);
    } else if response.hovered() {
        auto_layout::mark_hovered(ui.ctx());
    }
    response.clicked()
}

/// Shows the Panels button and its menu: a checkbox per closable panel
/// and "Reset layout". The menu stays open while panels are toggled.
fn panels_menu(ui: &mut Ui, panels: &mut PanelLayout) {
    let response = ui.add(IconButton::new(icon::SIDEBAR, PANELS_LABEL));
    egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(180.0);
            for (kind, open) in panels.panels() {
                if !kind.is_closable() {
                    continue;
                }
                let mut checked = open;
                let text = format!("{}  {}", kind.icon(), kind.title());
                if ui.checkbox(&mut checked, text).changed() {
                    if checked {
                        panels.open(kind);
                    } else {
                        // Only closable kinds are listed.
                        let _ = panels.close(kind);
                    }
                }
            }
            ui.separator();
            if ui
                .button(format!("{}  Reset layout", icon::ARROW_COUNTER_CLOCKWISE))
                .clicked()
            {
                panels.reset();
                ui.close();
            }
        });
}

/// Returns the undo or redo button tooltip, also its accessibility label:
/// `Undo AI: add name (Ctrl+Z)` with a step label, `Undo (Ctrl+Z)` without.
pub fn history_tooltip(verb: &str, label: Option<&str>, shortcut: &str) -> String {
    match label {
        Some(l) => format!("{verb} {l} ({shortcut})"),
        None => format!("{verb} ({shortcut})"),
    }
}

/// Shows the caret button next to "Open" with the recent files menu.
/// Returns the file picked.
fn recent_menu(ui: &mut Ui, recent: &mut Vec<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    let p = theme::current(ui);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(14.0, theme::ICON_BUTTON), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Open recent")
    });
    let fill = if response.hovered() {
        p.hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(theme::RADIUS), fill);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon::CARET_DOWN,
        egui::FontId::proportional(11.0),
        p.text_weak,
    );
    let response = response.on_hover_text("Open recent");
    let mut picked = None;
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(260.0);
        if recent.is_empty() {
            ui.label(RichText::new("No recent files").color(p.text_weak));
            return;
        }
        for path in recent.iter() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let dir = path.parent().map(short_dir).unwrap_or_default();
            let button = egui::Button::new(name)
                .wrap_mode(egui::TextWrapMode::Extend)
                .shortcut_text(RichText::new(dir).small());
            if ui
                .add(button)
                .on_hover_text(path.display().to_string())
                .clicked()
            {
                picked = Some(path.clone());
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Clear list").clicked() {
            recent.clear();
            ui.close();
        }
    });
    picked
}

/// Returns the last two components of `dir`, prefixed with `…/` when
/// more precede them; the hover text shows the full path.
fn short_dir(dir: &std::path::Path) -> String {
    let parts: Vec<String> = dir
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    match parts.len() {
        0..=3 => dir.display().to_string(),
        n => format!("…/{}/{}", parts[n - 2], parts[n - 1]),
    }
}

/// Shows the tool palette.
pub fn palette(ui: &mut Ui, editor: &mut Editor) {
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add_space(6.0);
        for tool in Tool::ALL {
            if ui
                .add(IconButton::new(tool.icon(), tool.tooltip()).selected(editor.tool == tool))
                .clicked()
            {
                editor.tool = tool;
            }
            if tool == Tool::Select {
                ui.add_space(4.0);
            }
        }
    });
}

/// Shows the status bar.
pub fn status(
    ui: &mut Ui,
    editor: &mut Editor,
    printers: &mut PrinterPanel,
    settings_state: &mut SettingsState,
    mcp: &McpPrefs,
    mcp_status: &HostStatus,
) {
    let p = theme::current(ui);
    let weak = |s: String| RichText::new(s).color(p.text_weak).size(12.0);
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let dirty = if editor.is_dirty() { " •" } else { "" };
        ui.label(
            RichText::new(format!("{}  {}{dirty}", icon::FILE, editor.display_name())).size(12.0),
        );
        if let Some(paper) = editor.template().media.paper() {
            ui.label(weak(format!(
                "{}  {}",
                icon::FILE_TEXT,
                printer_panel::paper_text(paper)
            )));
            let n = editor.rows().count();
            let (count, hover) = match editor.template().media.as_label_sheet() {
                Some(sheet) => sheet_count_texts(ui.ctx(), sheet, n),
                None => (
                    sheets::counted(n, "page"),
                    "One page per data row".to_owned(),
                ),
            };
            ui.label(weak(format!("{}  {count}", icon::STACK)))
                .on_hover_text(hover);
        } else {
            let media = template_cassette(editor.template())
                .map_or_else(|| "Unsupported media".to_owned(), |c| c.to_string());
            ui.label(weak(format!("{}  {media}", icon::SCROLL)));
            ui.label(weak(format!(
                "{}  {:.1} mm",
                icon::RULER,
                editor.label_length_mm()
            )))
            .on_hover_text("Label length with the shown data row");
            if editor.rows().count() > 1
                && let Some((min, max, n)) = editor.length_range()
            {
                ui.label(weak(length_range(min, max, n)))
                    .on_hover_text("Shortest and longest label over the data rows");
            }
        }
        issues::status_button(ui, editor);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            settings::indicator(ui, settings_state, mcp, mcp_status, &mut editor.toasts);
            let n = editor.selection.len();
            if n > 0 {
                ui.label(weak(format!("{n} selected")));
            }
            session_status(ui, printers);
        });
    });
}

/// Returns the label and sheet count of `n` data rows on `sheet`, e.g. `23
/// labels on 1 sheet`, and its hover text.
fn sheet_count_texts(ctx: &egui::Context, sheet: &LabelSheetMedia, n: usize) -> (String, String) {
    let count = match sheets::cells(ctx, n, sheet.grid()).as_ref() {
        Ok(cells) => sheets::labels_on_sheets(n, sheets::sheet_count(cells)),
        Err(_) => sheets::counted(n, "label"),
    };
    let hover = format!(
        "One label per data row\nLabels of {}, {} on a sheet",
        sheet_form::label_size_text(sheet),
        sheet_form::grid_text(sheet.grid())
    );
    (count, hover)
}

/// Returns the label length range of the data rows for the status bar,
/// e.g. `22.8–60.0 mm over 3 rows`; equal lengths show once.
pub fn length_range(min: f64, max: f64, rows: usize) -> String {
    let (a, b) = (format!("{min:.1}"), format!("{max:.1}"));
    let span = if a == b { a } else { format!("{a}–{b}") };
    let plural = if rows == 1 { "" } else { "s" };
    format!("{span} mm over {rows} row{plural}")
}

/// Shows the session of the selected printer with "Finish" and "Finish
/// later" (right to left).
fn session_status(ui: &mut Ui, printers: &mut PrinterPanel) {
    let Some(state) = printers.state_file() else {
        return;
    };
    let info = printer_panel::SessionInfo {
        session: state.session.clone(),
        chain_open: state.chain_open,
    };
    let Some(text) = printer_panel::session_text(&info) else {
        return;
    };
    let p = theme::current(ui);
    let ctx = ui.ctx().clone();
    if info.session.is_some() {
        let busy = printers.task.is_some();
        ui.spacing_mut().item_spacing.x = 6.0;
        let small = |t: &str| egui::Button::new(RichText::new(t).size(12.0)).small();
        if ui
            .add_enabled(!busy, small("Finish later"))
            .on_hover_text(
                "End the session, keep the last label in the printer: the next print cuts it",
            )
            .clicked()
        {
            printers.finish(&ctx, true);
        }
        if ui
            .add_enabled(!busy, small("Finish"))
            .on_hover_text(
                "Cut the last label, end the session; a blank stays in the printer as lead-in",
            )
            .clicked()
        {
            printers.finish(&ctx, false);
        }
        if busy {
            ui.spinner();
        }
    }
    ui.label(
        RichText::new(format!("{}  {text}", icon::SCROLL))
            .size(12.0)
            .color(p.accent),
    );
}
