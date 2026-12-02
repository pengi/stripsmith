//! Top toolbar, left tool palette and bottom status bar.

use eframe::egui::{self, RichText, ThemePreference, Ui};
use egui_phosphor::regular as icon;

use crate::actions::{self, EditAction};
use crate::files::{self, Action, FileState};
use crate::state::Editor;
use crate::theme::{self, IconButton};
use crate::tools::Tool;

/// Shows the top toolbar.
pub fn top(
    ui: &mut Ui,
    editor: &mut Editor,
    files_state: &mut FileState,
    theme_pref: &mut ThemePreference,
) {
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
        if ui
            .add_enabled(
                info.can_undo,
                IconButton::new(icon::ARROW_COUNTER_CLOCKWISE, "Undo (Ctrl+Z)"),
            )
            .clicked()
        {
            editor.undo();
        }
        if ui
            .add_enabled(
                info.can_redo,
                IconButton::new(icon::ARROW_CLOCKWISE, "Redo (Ctrl+Shift+Z)"),
            )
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
        if let Some(action) = action {
            actions::perform(&ctx, editor, action);
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (glyph, tip) = theme::preference_icon(*theme_pref);
            if ui.add(IconButton::new(glyph, tip)).clicked() {
                *theme_pref = theme::next_preference(*theme_pref);
                ui.ctx().set_theme(*theme_pref);
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("stripsmith")
                    .color(p.text_weak)
                    .family(theme::semibold()),
            );
        });
    });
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
pub fn status(ui: &mut Ui, editor: &Editor) {
    let p = theme::current(ui);
    let template = editor.template();
    let weak = |s: String| RichText::new(s).color(p.text_weak).size(12.0);
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let dirty = if editor.is_dirty() { " •" } else { "" };
        ui.label(
            RichText::new(format!("{}  {}{dirty}", icon::FILE, editor.display_name())).size(12.0),
        );
        ui.label(weak(format!("{}  {}", icon::SCROLL, template.tape)));
        ui.label(weak(format!(
            "{}  {:.1} mm",
            icon::RULER,
            template.label_length_mm()
        )));
        let issues = editor.preview.issue_count;
        let (color, glyph) = if issues == 0 {
            (p.text_weak, icon::CHECK_CIRCLE)
        } else {
            (p.warn, icon::WARNING)
        };
        ui.label(
            RichText::new(format!(
                "{glyph}  {issues} issue{}",
                if issues == 1 { "" } else { "s" }
            ))
            .color(color)
            .size(12.0),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let n = editor.selection.len();
            if n > 0 {
                ui.label(weak(format!("{n} selected")));
            }
        });
    });
}
