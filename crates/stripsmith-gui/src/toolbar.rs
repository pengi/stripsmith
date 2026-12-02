//! Top toolbar, left tool palette and bottom status bar.

use eframe::egui::{self, RichText, ThemePreference, Ui};
use egui_phosphor::regular as icon;

use crate::files::{self, Action, FileState};
use crate::state::Editor;
use crate::theme::{self, IconButton};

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

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (glyph, tip) = theme::preference_icon(*theme_pref);
            if ui.add(IconButton::new(glyph, tip)).clicked() {
                *theme_pref = theme::next_preference(*theme_pref);
                ui.ctx().set_theme(*theme_pref);
            }
            ui.add_space(6.0);
            ui.label(RichText::new("stripsmith").color(p.text_weak).strong());
        });
    });
}

/// Shows the tool palette. Only the select tool works so far; the others
/// mark where element creation goes.
pub fn palette(ui: &mut Ui) {
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add_space(6.0);
        let _ = ui.add(IconButton::new(icon::CURSOR, "Select").selected(true));
        ui.add_space(4.0);
        for (glyph, name) in [
            (icon::TEXT_T, "Text"),
            (icon::BARCODE, "Barcode"),
            (icon::QR_CODE, "QR code"),
            (icon::IMAGE, "Image"),
            (icon::RECTANGLE, "Rectangle"),
            (icon::LINE_SEGMENT, "Line"),
        ] {
            let tip = format!("{name} tool (not available yet)");
            let _ = ui.add_enabled(false, IconButton::new(glyph, &tip));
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
