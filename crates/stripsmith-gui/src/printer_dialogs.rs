//! Printer dialogs: "Add printer" with mDNS discovery, and "Confirm loaded
//! tape" for printers that report no cassette details.

use std::time::Duration;

use eframe::egui::{self, Id, Modal, RichText, TextEdit};
use egui_phosphor::regular as icon;
use stripsmith_app::{DiscoveredPrinter, TapeSetRequest, describe_tape, valid_name};
use stripsmith_model::{PT_P750W_ID, TapeSpec, device_profiles};
use stripsmith_printer::error::Mm;

use crate::files::{dialog_frame, primary_button, secondary_button};
use crate::inspector::{MEDIA, color_combo, family_widths};
use crate::printer_panel::PrinterPanel;
use crate::products::{self, ProductsState};
use crate::task::Task;
use crate::theme;

/// Browse time of the "Discover" button.
const DISCOVER_TIME: Duration = Duration::from_secs(3);

/// State of the "Add printer" dialog.
pub struct AddPrinterDialog {
    pub name: String,
    pub uri: String,
    /// Device profile id.
    pub device: String,
    pub make_default: bool,
    /// Library message of a failed add or discovery.
    pub error: Option<String>,
    discover: Option<Task<Result<Vec<DiscoveredPrinter>, String>>>,
    /// Printers of the last discovery.
    pub found: Option<Vec<DiscoveredPrinter>>,
    added: Option<String>,
}

impl Default for AddPrinterDialog {
    fn default() -> Self {
        Self {
            name: String::new(),
            uri: String::new(),
            device: PT_P750W_ID.to_owned(),
            make_default: false,
            error: None,
            discover: None,
            found: None,
            added: None,
        }
    }
}

impl AddPrinterDialog {
    /// Collects a finished discovery; returns the name of the printer once
    /// it was added.
    pub fn poll(&mut self) -> Option<String> {
        if let Some(result) = self.discover.as_ref().and_then(Task::poll) {
            self.discover = None;
            match result.and_then(|r| r) {
                Ok(found) => self.found = Some(found),
                Err(e) => self.error = Some(e),
            }
        }
        self.added.take()
    }

    fn pick(&mut self, p: &DiscoveredPrinter) {
        self.uri = p.uri.clone();
        if self.name.trim().is_empty() {
            self.name = printer_name(&p.name);
        }
    }

    fn add(&mut self) {
        let name = self.name.trim();
        match stripsmith_app::add_printer(
            name,
            self.uri.trim(),
            Some(&self.device),
            self.make_default,
        ) {
            Ok(()) => self.added = Some(name.to_owned()),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

/// Derives a configuration name from an mDNS instance name: portable
/// characters only (see `valid_name`), lower case.
pub fn printer_name(instance: &str) -> String {
    let mut out = String::new();
    for c in instance.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches(|c| c == '-' || c == '.').to_owned();
    if valid_name(&out) {
        out
    } else {
        "printer".to_owned()
    }
}

/// State of the "Confirm loaded tape" dialog.
pub struct ConfirmTapeDialog {
    pub printer: String,
    /// Tape to confirm; a product fills it.
    pub spec: TapeSpec,
    /// Catalogue code of the picked product.
    pub product: Option<String>,
    /// Width the printer reports; the tape must match it.
    pub detected_width: Option<f64>,
    /// Library message of a failed confirmation.
    pub error: Option<String>,
    task: Option<Task<Result<String, String>>>,
}

impl ConfirmTapeDialog {
    /// Starts from the template's tape at the detected width.
    pub fn new(printer: String, detected_width: Option<f64>, template_tape: &TapeSpec) -> Self {
        Self {
            printer,
            spec: TapeSpec {
                width_mm: detected_width.unwrap_or(template_tape.width_mm),
                ..template_tape.clone()
            },
            product: None,
            detected_width,
            error: None,
            task: None,
        }
    }

    /// Returns the result of a finished confirmation.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        let result = self.task.as_ref().and_then(Task::poll)?;
        self.task = None;
        Some(result.and_then(|r| r))
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        self.error = None;
        let req = TapeSetRequest {
            width_mm: Some(self.spec.width_mm),
            media: Some(self.spec.media.clone()),
            tape_color: Some(self.spec.tape_color.clone()),
            text_color: Some(self.spec.text_color.clone()),
            template_tape: None,
            product: self.product.clone(),
        };
        let printer = self.printer.clone();
        self.task = Some(Task::spawn(ctx, "Confirming tape", move || {
            stripsmith_app::tape_set(Some(&printer), req)
                .map(|out| {
                    let mut msg = format!("Confirmed tape: {}", describe_tape(&out.tape));
                    for w in &out.warnings {
                        msg.push('\n');
                        msg.push_str(&w.to_string());
                    }
                    msg
                })
                .map_err(|e| e.to_string())
        }));
    }
}

/// Shows the printer dialogs that are open.
pub fn show(ctx: &egui::Context, panel: &mut PrinterPanel, products: &mut ProductsState) {
    let mut close_add = false;
    if let Some(d) = &mut panel.add {
        close_add = add_dialog(ctx, d);
    }
    if close_add {
        panel.add = None;
    }
    let profile = panel.profile();
    let mut close_confirm = false;
    if let Some(d) = &mut panel.confirm {
        close_confirm = confirm_dialog(ctx, d, products, profile.as_ref());
    }
    if close_confirm {
        panel.confirm = None;
    }
}

/// Returns whether the dialog closed without adding.
fn add_dialog(ctx: &egui::Context, d: &mut AddPrinterDialog) -> bool {
    let mut close = false;
    let modal = Modal::new(Id::unique("add-printer"))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            let p = theme::current(ui);
            ui.set_width(460.0);
            ui.heading("Add printer");
            ui.add_space(4.0);
            ui.label(
                RichText::new("Printers are shared with the stripsmith command line.")
                    .color(p.text_weak),
            );
            ui.add_space(10.0);
            egui::Grid::new("add-printer-grid")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    let label = ui.label("Name").id;
                    ui.add(
                        TextEdit::singleline(&mut d.name)
                            .hint_text("p750w")
                            .desired_width(300.0),
                    )
                    .labelled_by(label);
                    ui.end_row();
                    let label = ui.label("URI").id;
                    ui.add(
                        TextEdit::singleline(&mut d.uri)
                            .hint_text("tcp://192.0.2.10")
                            .desired_width(300.0),
                    )
                    .labelled_by(label)
                    .on_hover_text(
                        "tcp://host[:port] for network printers, file:///path.bin for a byte dump",
                    );
                    ui.end_row();
                    let label = ui.label("Device").id;
                    let profiles = device_profiles();
                    let current = profiles
                        .iter()
                        .find(|p| p.id == d.device)
                        .map_or(d.device.clone(), |p| p.name.clone());
                    egui::ComboBox::from_id_salt("add-printer-device")
                        .selected_text(current)
                        .width(300.0)
                        .show_ui(ui, |ui| {
                            for prof in &profiles {
                                ui.selectable_value(&mut d.device, prof.id.clone(), &prof.name);
                            }
                        })
                        .response
                        .labelled_by(label);
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut d.make_default, "Make default printer");
                    ui.end_row();
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let busy = d.discover.is_some();
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(format!("{}  Discover", icon::BROADCAST)),
                    )
                    .on_hover_text("Browse the local network (mDNS) for printers")
                    .clicked()
                {
                    d.error = None;
                    d.discover = Some(Task::spawn(ctx, "Discovering printers", || {
                        stripsmith_app::discover(DISCOVER_TIME).map_err(|e| e.to_string())
                    }));
                }
                if busy {
                    ui.spinner();
                    ui.label(RichText::new("Searching…").color(p.text_weak));
                }
            });
            if let Some(found) = d.found.clone() {
                if found.is_empty() {
                    ui.label(RichText::new("No printers answered within 3 s").color(p.text_weak));
                }
                egui::ScrollArea::vertical()
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for f in &found {
                            let selected = d.uri == f.uri;
                            if ui
                                .add(
                                    egui::Button::selectable(selected, &f.name)
                                        .shortcut_text(RichText::new(&f.uri).small()),
                                )
                                .on_hover_text(format!(
                                    "{} ({}, port {})",
                                    f.host, f.service, f.port
                                ))
                                .clicked()
                            {
                                d.pick(f);
                            }
                        }
                    });
            }
            if let Some(e) = &d.error {
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let ready = !d.name.trim().is_empty() && !d.uri.trim().is_empty();
                if ui
                    .add_enabled_ui(ready, |ui| primary_button(ui, "Add"))
                    .inner
                    .clicked()
                {
                    d.error = None;
                    d.add();
                }
                if secondary_button(ui, "Cancel").clicked() {
                    close = true;
                }
            });
        });
    close || modal.should_close()
}

/// Returns whether the dialog closed without confirming.
fn confirm_dialog(
    ctx: &egui::Context,
    d: &mut ConfirmTapeDialog,
    products: &mut ProductsState,
    profile: Option<&stripsmith_model::DeviceProfile>,
) -> bool {
    let mut close = false;
    let modal = Modal::new(Id::unique("confirm-tape")).frame(dialog_frame(ctx)).show(ctx, |ui| {
        let p = theme::current(ui);
        ui.set_width(440.0);
        ui.heading("Confirm loaded tape");
        ui.add_space(4.0);
        let intro = match d.detected_width {
            Some(w) => format!(
                "Printer `{}` reports {} mm tape but no colours. Pick the cassette, or set its media and colours.",
                d.printer,
                Mm(w)
            ),
            None => format!(
                "Printer `{}` reports no tape. Pick the cassette, or set width, media and colours.",
                d.printer
            ),
        };
        ui.add(egui::Label::new(RichText::new(intro).color(p.text_weak)).wrap());
        ui.add_space(10.0);
        if let Some(product) = products::product_picker(ui, products, &d.spec, profile) {
            d.spec = product.spec();
            d.product = Some(product.code.clone());
        }
        ui.add_space(8.0);
        let before = d.spec.clone();
        egui::Grid::new("confirm-tape-grid")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                let label = ui.label("Width").id;
                let widths = family_widths(profile, &d.spec.media);
                ui.add_enabled_ui(d.detected_width.is_none(), |ui| {
                    egui::ComboBox::from_id_salt("confirm-width")
                        .selected_text(format!("{} mm", Mm(d.spec.width_mm)))
                        .show_ui(ui, |ui| {
                            for w in &widths {
                                ui.selectable_value(&mut d.spec.width_mm, *w, format!("{w} mm"));
                            }
                        })
                        .response
                        .labelled_by(label);
                });
                ui.end_row();
                let label = ui.label("Media").id;
                egui::ComboBox::from_id_salt("confirm-media")
                    .selected_text(d.spec.media.to_string())
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for m in MEDIA {
                            let text = m.to_string();
                            ui.selectable_value(&mut d.spec.media, m, text);
                        }
                    })
                    .response
                    .labelled_by(label);
                ui.end_row();
                let label = ui.label("Tape colour").id;
                if let Some(c) = color_combo(ui, "confirm-tape-color", label, &d.spec.tape_color) {
                    d.spec.tape_color = c;
                }
                ui.end_row();
                let label = ui.label("Text colour").id;
                if let Some(c) = color_combo(ui, "confirm-text-color", label, &d.spec.text_color) {
                    d.spec.text_color = c;
                }
                ui.end_row();
            });
        if d.spec != before {
            // A manual change leaves the product behind.
            d.product = None;
        }
        if let Some(code) = &d.product {
            ui.label(RichText::new(format!("Product {code}")).color(p.text_weak));
        }
        if let Some(e) = &d.error {
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let busy = d.task.is_some();
            if ui
                .add_enabled_ui(!busy, |ui| primary_button(ui, "Confirm"))
                .inner
                .clicked()
            {
                d.confirm(ctx);
            }
            if secondary_button(ui, "Cancel").clicked() {
                close = true;
            }
            if busy {
                ui.spinner();
            }
        });
    });
    close || modal.should_close()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_instances() {
        assert_eq!(printer_name("Brother PT-P750W"), "brother-pt-p750w");
        assert_eq!(printer_name("  "), "printer");
        assert_eq!(printer_name(".x y."), "x-y");
    }
}
