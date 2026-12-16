//! Panels of the template's media: Media (target tape, resolution,
//! material checks at print) and Label (name, length, margins, cutting).

use eframe::egui::{self, RichText, Ui};
use serde_json::{Map, Value, json};
use stripsmith_model::{
    Command, DeviceProfile, EnforceMaterial, LabelLength, System, TapeMedia, Template, ceil_mm,
    device_profiles, floor_mm, resolutions,
};

use crate::inspector::{self, Form, fixed_combo, grid, row_label};
use crate::products;
use crate::state::{Editor, round_mm};
use crate::theme;

/// Shows the Media panel. Media other than Brother tape parse and save;
/// the panel shows why the editor cannot edit or print them.
pub fn show_media(ui: &mut Ui, editor: &mut Editor) {
    inspector::panel(ui, editor, "media", |ui, form, t| {
        match t.media.brother_tape() {
            Ok(tape) => media_sections(ui, form, t, tape),
            Err(e) => {
                let p = theme::current(ui);
                ui.label(RichText::new(e.to_string()).color(p.error_text));
            }
        }
    });
}

/// Shows the Label panel: the template name, and for Brother tape media
/// the length, margins and cutting.
pub fn show_label(ui: &mut Ui, editor: &mut Editor) {
    inspector::panel(ui, editor, "label", |ui, form, t| {
        theme::section_heading(ui, "General");
        grid("general-grid").show(ui, |ui| {
            let label = row_label(ui, "Name");
            form.text(ui, "template-name", &t.name, false, |s| {
                Command::RenameTemplate { name: s }
            })
            .labelled_by(label);
            ui.end_row();
        });
        if let Ok(tape) = t.media.brother_tape() {
            length_sections(ui, form, t, tape);
        }
    });
}

/// Shows the "Enforce at print" checkboxes; returns the material checks
/// after a click. "Tape colour" stands for both colour checks of the
/// model, which files and MCP may set apart: then it shows neither state,
/// and a click enforces both.
fn enforce_checkboxes(ui: &mut Ui, current: &EnforceMaterial) -> Option<EnforceMaterial> {
    let mut req = *current;
    ui.checkbox(&mut req.r#type, "Tape type")
        .on_hover_text("Refuses printing on another tape type unless overridden");
    let mixed = req.color != req.text_color;
    let mut colour = req.color && req.text_color;
    let hover = match (req.color, req.text_color) {
        (true, false) => "Only the tape colour is enforced; a click enforces both",
        (false, true) => "Only the text colour is enforced; a click enforces both",
        _ => "Refuses printing on other tape or text colours unless overridden",
    };
    let r = ui.add(egui::Checkbox::new(&mut colour, "Tape colour").indeterminate(mixed));
    if mixed {
        ui.ctx()
            .accesskit_node_builder(r.id, |n| n.set_toggled(egui::accesskit::Toggled::Mixed));
    }
    if r.on_hover_text(hover).clicked() {
        req.color = colour;
        req.text_color = colour;
    }
    (req != *current).then_some(req)
}

/// Returns an `update_media` command that merges `patch` into the media.
fn media_update(patch: Value) -> Command {
    let properties = match patch {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    Command::UpdateMedia { properties }
}

/// Shows the resolution selector, outlined in `outline` when it differs
/// from the selected printer's; returns the new resolution when the user
/// picks another one. The hover text names the models of each resolution.
fn resolution_combo(ui: &mut Ui, current: u32, outline: Option<egui::Color32>) -> Option<u32> {
    let mut sel = current;
    let profiles = device_profiles();
    let models = |dpi: u32| {
        profiles
            .iter()
            .filter(|p| p.dpi() == dpi)
            .map(|p| p.model.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let hover: Vec<String> = resolutions()
        .into_iter()
        .map(|dpi| format!("{dpi} dpi: {}", models(dpi)))
        .collect();
    let response = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt("template-dpi"),
        &format!("{current} dpi"),
        150.0,
        |ui| {
            for dpi in resolutions() {
                ui.selectable_value(&mut sel, dpi, format!("{dpi} dpi"));
            }
        },
    )
    .response;
    // The heading above names the combo for the eye; screen readers and
    // tests get the plain word.
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_label("Resolution"));
    if let Some(color) = outline
        && ui.is_rect_visible(response.rect)
    {
        ui.painter().rect_stroke(
            response.rect,
            ui.visuals().widgets.inactive.corner_radius,
            egui::Stroke::new(theme::ALERT_OUTLINE, color),
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(format!(
        "Printer resolution the label is designed for; sets the printable area\n{}",
        hover.join("\n")
    ));
    (sel != current).then_some(sel)
}

/// Returns the shortest and longest label length validation accepts on
/// `tape`, mm, rounded inwards to 0.01 mm like its messages. Without a
/// profile no limit is known.
fn length_limits(profile: Option<&DeviceProfile>, tape: &TapeMedia) -> (f64, f64) {
    profile.map_or((0.0, f64::INFINITY), |p| {
        (
            ceil_mm(p.min_length_mm),
            floor_mm(p.max_length_for(&tape.cassette())),
        )
    })
}

/// Shows the target tape, the resolution and the material checks of
/// Brother tape media.
fn media_sections(ui: &mut Ui, form: &mut Form<'_>, t: &Template, tape: &TapeMedia) {
    let profile = form.profile;
    let p = theme::current(ui);
    let resolution = tape.common.resolution;
    let warnings = form.state.printer.warnings(&p);
    theme::section_heading_icon(ui, "Target tape", warnings.tape.as_ref());
    // The editor's profile is the reference pin table of the template's
    // resolution, which every printer of that resolution shares.
    let target = format!("{resolution} dpi printers");
    let opts = products::SelectorOptions {
        target: &target,
        salt: "inspector",
        locked_width: None,
        from_printer: Some(&form.state.printer),
        outlines: warnings.outlines,
    };
    let cassette = tape.cassette();
    let selection = products::tape_selector(ui, form.products, &cassette, profile, &opts);
    if selection.from_printer {
        form.state.tape_from_printer = true;
    }
    if let Some(pick) = selection.pick
        && pick.spec != cassette
        && let Ok(command) = products::spec_command(t, pick.spec, form.state.scale_on_width_change)
    {
        form.immediate.push(command);
    }
    ui.add_space(4.0);
    ui.checkbox(&mut form.state.scale_on_width_change, "Scale layout")
        .on_hover_text("Scales bounds and font sizes with the printable height");

    theme::section_heading_icon(ui, "Resolution", warnings.resolution.as_ref());
    if let Some(dpi) = resolution_combo(ui, resolution, warnings.resolution_outline) {
        form.immediate
            .push(media_update(json!({ "resolution": dpi })));
    }

    theme::section_heading(ui, "Enforce at print");
    let material = &tape.common.enforce.material;
    if let Some(material) = enforce_checkboxes(ui, material) {
        form.immediate
            .push(media_update(json!({ "enforce": { "material": material } })));
    }
}

/// Shows the length, margins and cutting of Brother tape media.
fn length_sections(ui: &mut Ui, form: &mut Form<'_>, t: &Template, tape: &TapeMedia) {
    let profile = form.profile;
    theme::section_heading(ui, "Length");
    let length_mm = form.preview.resolved.as_ref().map_or_else(
        || t.label_length().unwrap_or_else(|| tape.length_for(0.0)),
        |r| r.length_mm,
    );
    let set_length = |length: LabelLength| media_update(json!({ "length": length }));
    let (min_len, max_len) = length_limits(profile, tape);
    grid("length-grid").show(ui, |ui| {
        row_label(ui, "Mode");
        let fixed = matches!(tape.length, LabelLength::Fixed(_));
        let mut fixed_sel = fixed;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut fixed_sel, false, "Auto");
            ui.selectable_value(&mut fixed_sel, true, "Fixed");
        });
        if fixed_sel != fixed {
            let length = if fixed_sel {
                LabelLength::Fixed(round_mm(length_mm))
            } else {
                LabelLength::Auto { min: 0.0 }
            };
            form.immediate.push(set_length(length));
        }
        ui.end_row();
        match tape.length {
            LabelLength::Fixed(mm) => {
                let label = row_label(ui, "Length");
                form.number(ui, "length-fixed", mm, min_len..=max_len, 0.1, " mm", |v| {
                    set_length(LabelLength::Fixed(v))
                })
                .labelled_by(label);
            }
            LabelLength::Auto { min } => {
                let label = row_label(ui, "Minimum");
                form.number(ui, "length-min", min, 0.0..=max_len, 0.1, " mm", |v| {
                    set_length(LabelLength::Auto { min: v })
                })
                .labelled_by(label);
                ui.end_row();
                let label = row_label(ui, "Current");
                ui.label(format!("{length_mm:.1} mm"))
                    .on_hover_text("Length with the shown data row")
                    .labelled_by(label);
            }
        }
        ui.end_row();
        let label = row_label(ui, "Margins");
        let m = tape.margins;
        ui.horizontal(|ui| {
            form.number(ui, "margin-lead", m.leading, 0.0..=100.0, 0.1, " mm", |v| {
                media_update(json!({ "margins": { "leading": v } }))
            })
            .labelled_by(label);
            form.number(
                ui,
                "margin-trail",
                m.trailing,
                0.0..=100.0,
                0.1,
                " mm",
                |v| media_update(json!({ "margins": { "trailing": v } })),
            )
            .labelled_by(label);
        });
        ui.end_row();
    });

    theme::section_heading(ui, "Cutting");
    let current = tape.half_cut();
    let mut half = current;
    ui.checkbox(&mut half, "Half cut between labels")
        .on_hover_text("Laminated tape only");
    if half != current {
        let system = System::BrotherPtouch { half_cut: half };
        form.immediate
            .push(media_update(json!({ "system": system })));
    }
}
