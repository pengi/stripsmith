//! Settings dialog ("AI access (MCP)") and the MCP indicator of the
//! status bar.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Id, Modal, RichText, Ui};
use egui_phosphor::regular as icon;

use crate::files::{dialog_frame, secondary_button};
use crate::mcp_host::{HostStatus, setup_command, url_for};
use crate::prefs::McpPrefs;
use crate::theme;
use crate::toasts::{Level, Toasts};

/// Asks for a folder, starting in the given one; tests replace the native
/// dialog.
pub type FolderPicker = Box<dyn FnMut(Option<&Path>) -> Option<PathBuf>>;

/// Opens the native folder dialog.
pub fn pick_folder_dialog(start: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

/// Info toast after copying the setup command.
pub const COPIED: &str = "Copied setup command";

/// State of the settings dialog.
pub struct SettingsState {
    pub open: bool,
    pub folder_picker: FolderPicker,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            open: false,
            folder_picker: Box::new(pick_folder_dialog),
        }
    }
}

/// Shows the "Restrict AI file access to folder" setting. Turning it on
/// without a folder asks for one; cancelling leaves it off.
fn root_setting(ui: &mut Ui, picker: &mut FolderPicker, mcp: &mut McpPrefs) {
    let p = theme::current(ui);
    let mut restrict = mcp.restrict_root;
    ui.checkbox(&mut restrict, "Restrict AI file access to folder")
        .on_hover_text("Open, save, list and asset tools accept only paths inside the folder");
    if restrict && !mcp.restrict_root && mcp.root.is_none() {
        mcp.root = picker(None);
        restrict = mcp.root.is_some();
    }
    mcp.restrict_root = restrict;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let text = match &mcp.root {
            Some(dir) => RichText::new(dir.display().to_string()).monospace(),
            None => RichText::new("No folder chosen").color(p.text_weak),
        };
        let shown = ui.add_enabled(mcp.restrict_root, egui::Label::new(text).truncate());
        if let Some(dir) = &mcp.root {
            shown.on_hover_text(dir.display().to_string());
        }
        if ui
            .button(format!("{}  Choose…", icon::FOLDER_OPEN))
            .clicked()
            && let Some(dir) = picker(mcp.root.as_deref())
        {
            mcp.root = Some(dir);
            mcp.restrict_root = true;
        }
    });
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

/// Copies the setup command for `url` and confirms it with a toast.
fn copy_setup_command(ctx: &egui::Context, toasts: &mut Toasts, url: &str) {
    ctx.copy_text(setup_command(url));
    toasts.push(Level::Info, COPIED);
}

/// Shows the settings dialog when open.
pub fn show(
    ctx: &egui::Context,
    state: &mut SettingsState,
    mcp: &mut McpPrefs,
    status: &HostStatus,
    toasts: &mut Toasts,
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
                            .on_hover_text(
                                "Offers the printer tools; printing consumes tape. \
                                 Connected AI sessions see the change without reconnecting",
                            );
                        ui.end_row();
                    });
                ui.add_space(4.0);
                root_setting(ui, &mut state.folder_picker, mcp);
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
            if ui
                .button(format!("{}  Copy setup command", icon::COPY))
                .clicked()
            {
                copy_setup_command(ui.ctx(), toasts, &url);
            }
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Start stripsmith before the AI session; a session that starts \
                         first marks the server as failed until it reconnects.",
                    )
                    .small()
                    .color(p.text_weak),
                )
                .wrap(),
            );
            ui.add_space(14.0);
            if secondary_button(ui, "Close").clicked() {
                close = true;
            }
        });
    if close || modal.should_close() {
        state.open = false;
    }
}

/// Shows the MCP indicator of the status bar while the endpoint is on;
/// its menu copies the setup command or opens the settings.
pub fn indicator(
    ui: &mut Ui,
    state: &mut SettingsState,
    mcp: &McpPrefs,
    status: &HostStatus,
    toasts: &mut Toasts,
) {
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
            copy_setup_command(ui.ctx(), toasts, &url);
            ui.close();
        }
        if ui.button(format!("{}  Settings…", icon::GEAR)).clicked() {
            state.open = true;
            ui.close();
        }
    });
}
