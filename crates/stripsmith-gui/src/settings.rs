//! Settings dialog ("AI access (MCP)") and the MCP indicator of the
//! status bar.

use eframe::egui::{self, Id, Modal, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::files::{dialog_frame, secondary_button};
use crate::mcp_host::{HostStatus, setup_command, url_for};
use crate::prefs::McpPrefs;
use crate::theme;

/// State of the settings dialog.
#[derive(Debug, Default)]
pub struct SettingsState {
    pub open: bool,
    /// The setup command was copied; shows a confirmation.
    copied: bool,
}

fn status_line(ui: &mut Ui, status: &HostStatus) {
    let p = theme::current(ui);
    let (text, color) = match status {
        HostStatus::Off => ("Endpoint off".to_owned(), p.text_weak),
        HostStatus::Starting => ("Starting…".to_owned(), p.text_weak),
        HostStatus::Running(url) => (format!("Serving at {url}"), p.ok),
        HostStatus::Failed(e) => (e.clone(), p.error_text),
    };
    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
}

/// Returns the endpoint URL to show: the running one, else the configured.
fn shown_url(status: &HostStatus, prefs: &McpPrefs) -> String {
    match status {
        HostStatus::Running(url) => url.clone(),
        _ => url_for(prefs.port),
    }
}

/// Shows the settings dialog when open.
pub fn show(
    ctx: &egui::Context,
    state: &mut SettingsState,
    mcp: &mut McpPrefs,
    status: &HostStatus,
) {
    if !state.open {
        return;
    }
    let mut close = false;
    let modal = Modal::new(Id::unique("settings"))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            let p = theme::current(ui);
            ui.set_width(480.0);
            ui.heading("Settings");
            ui.add_space(8.0);
            theme::section_heading(ui, "AI access (MCP)");
            ui.checkbox(&mut mcp.enabled, "Serve the stripsmith tools to AI clients")
                .on_hover_text(
                    "MCP over HTTP on 127.0.0.1: an AI client edits the open document live",
                );
            ui.add_enabled_ui(mcp.enabled, |ui| {
                egui::Grid::new("mcp-grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        let label = ui.label("Port").id;
                        ui.add(egui::DragValue::new(&mut mcp.port).range(1024..=65535))
                            .labelled_by(label);
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut mcp.allow_print, "Allow AI to print")
                            .on_hover_text("Registers the printer tools; printing consumes tape");
                        ui.end_row();
                    });
            });
            ui.add_space(6.0);
            status_line(ui, status);
            let url = shown_url(status, mcp);
            ui.add_space(6.0);
            ui.label(RichText::new("Claude Code setup").color(p.text_weak));
            let mut cmd = setup_command(&url);
            ui.add(
                egui::TextEdit::singleline(&mut cmd)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .interactive(false),
            );
            ui.horizontal(|ui| {
                if ui
                    .button(format!("{}  Copy setup command", icon::COPY))
                    .clicked()
                {
                    ui.ctx().copy_text(setup_command(&url));
                    state.copied = true;
                }
                if state.copied {
                    ui.label(RichText::new("Copied").color(p.ok));
                }
            });
            ui.add_space(14.0);
            if secondary_button(ui, "Close").clicked() {
                close = true;
            }
        });
    if close || modal.should_close() {
        state.open = false;
        state.copied = false;
    }
}

/// Shows the MCP indicator of the status bar while the endpoint is on;
/// its menu copies the setup command or opens the settings.
pub fn indicator(ui: &mut Ui, state: &mut SettingsState, mcp: &McpPrefs, status: &HostStatus) {
    if *status == HostStatus::Off {
        return;
    }
    let p = theme::current(ui);
    let (color, tip) = match status {
        HostStatus::Running(url) => (p.ok, url.clone()),
        HostStatus::Failed(e) => (p.error_text, e.clone()),
        _ => (p.text_weak, "Starting…".to_owned()),
    };
    let print = if mcp.allow_print {
        format!("  {}", icon::PRINTER)
    } else {
        String::new()
    };
    let r = ui
        .add(
            egui::Button::new(
                RichText::new(format!("{}  MCP{print}", icon::CIRCLE))
                    .size(12.0)
                    .color(color),
            )
            .frame(false),
        )
        .on_hover_text(if mcp.allow_print {
            format!("{tip}\nAI may print")
        } else {
            tip
        });
    egui::Popup::menu(&r).show(|ui| {
        ui.set_min_width(300.0);
        status_line(ui, status);
        let url = shown_url(status, mcp);
        if ui
            .button(format!("{}  Copy setup command", icon::COPY))
            .on_hover_text(setup_command(&url))
            .clicked()
        {
            ui.ctx().copy_text(setup_command(&url));
            ui.close();
        }
        if ui.button(format!("{}  Settings…", icon::GEAR)).clicked() {
            state.open = true;
            ui.close();
        }
    });
}
