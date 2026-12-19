//! Panels of the template's media: Media (tape or paper; target tape,
//! resolution, material checks at print; paper size, orientation,
//! margins) and Label (name, length, margins, cutting).

use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;
use serde_json::{Map, Value, json};
use stripsmith_app::describe_page_size;
use stripsmith_model::{
    Command, DEFAULT_RESOLUTION, DeviceProfile, EnforceMaterial, LabelLength, Media, Padding,
    PageMedia, PageOutput, PageSize, System, TapeMedia, Template, ceil_mm, common_page_sizes,
    device_profiles, floor_mm, page_display_name, resolutions,
};
use stripsmith_printer::Margins;

use crate::from_printer::PaperView;
use crate::inspector::{self, Form, fixed_combo, grid, row_label};
use crate::products;
use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor, round_mm};
use crate::theme;

/// Kind of media the Media panel offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Tape,
    Paper,
}

/// Shows the Media panel: the Tape | Paper choice, then the sections of
/// the media. Media other than Brother tape and pages parse and save; the
/// panel shows why the editor cannot edit or print them.
pub fn show_media(ui: &mut Ui, editor: &mut Editor) {
    inspector::panel(ui, editor, "media", |ui, form, t| {
        media_kind_choice(ui, form, t);
        if let Some(page) = t.media.as_page() {
            paper_sections(ui, form, page);
            return;
        }
        match t.media.brother_tape() {
            Ok(tape) => media_sections(ui, form, t, tape),
            Err(e) => {
                let p = theme::current(ui);
                ui.label(RichText::new(e.to_string()).color(p.error_text));
            }
        }
    });
}

/// Shows the Tape | Paper choice. A switch replaces the media in one undo
/// step and keeps the layout: paper of the selected page printer's
/// default size (else A4), or the default 12 mm tape at the printer's
/// resolution.
fn media_kind_choice(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    let current = match &t.media {
        Media::Tape(_) => Some(MediaKind::Tape),
        Media::Page(_) => Some(MediaKind::Paper),
        Media::Label(_) => None,
    };
    let mut sel = current;
    ui.horizontal(|ui| {
        ui.selectable_value(&mut sel, Some(MediaKind::Tape), "Tape")
            .on_hover_text("Brother P-touch tape");
        ui.selectable_value(&mut sel, Some(MediaKind::Paper), "Paper")
            .on_hover_text("Sheets on a page printer, one page per data row");
    });
    if sel == current {
        return;
    }
    let media = match sel {
        Some(MediaKind::Paper) => {
            let view = form.state.printer.paper.as_ref();
            let sheet = view.and_then(PaperView::default_sheet);
            match sheet {
                Some(m) => Media::page(PageSize::mm(mm(m.width), mm(m.height))),
                None => Media::page(PageSize::from_pwg(A4).expect("A4 is self-describing")),
            }
        }
        Some(MediaKind::Tape) => {
            let dpi = form.state.printer.dpi.unwrap_or(DEFAULT_RESOLUTION);
            match stripsmith_app::new_template("", DEFAULT_TAPE_WIDTH_MM, dpi) {
                Ok(tape) => tape.media,
                Err(_) => return,
            }
        }
        None => return,
    };
    form.immediate.push(Command::SetMedia { media });
}

/// PWG name of the paper a switch to Paper takes without a page printer.
const A4: &str = "iso_a4_210x297mm";

/// Resolutions offered for paper without a page printer that reports its
/// own.
const PAGE_RESOLUTIONS: [u32; 3] = [150, 300, 600];

/// Converts hundredths of a millimetre (IPP) to millimetres.
fn mm(hundredths: u32) -> f64 {
    f64::from(hundredths) / 100.0
}

/// Returns the margins of a sheet in the design view of `landscape`: a
/// landscape design lies turned 90° clockwise on the portrait sheet, so
/// the sheet's top edge is its left edge and the sheet's left edge its
/// bottom edge.
fn design_margins(sheet: &Margins, landscape: bool) -> Padding {
    let (top, bottom, left, right) = (
        mm(sheet.top),
        mm(sheet.bottom),
        mm(sheet.left),
        mm(sheet.right),
    );
    if landscape {
        Padding {
            left: top,
            right: bottom,
            bottom: left,
            top: right,
        }
    } else {
        Padding {
            left,
            right,
            top,
            bottom,
        }
    }
}

/// Returns `page` turned to the other orientation: width and height swap,
/// and the margins turn with the design, so each stays on the same edge of
/// the sheet.
fn turned(page: &PageMedia) -> PageMedia {
    let m = page.margins;
    let margins = if page.width > page.height {
        // Landscape to portrait.
        Padding {
            top: m.left,
            bottom: m.right,
            left: m.bottom,
            right: m.top,
        }
    } else {
        Padding {
            left: m.top,
            right: m.bottom,
            bottom: m.left,
            top: m.right,
        }
    };
    PageMedia {
        width: page.height,
        height: page.width,
        margins,
        ..page.clone()
    }
}

/// Shows the paper size, orientation, margins, resolution and output of
/// page media, and "Paper from printer".
fn paper_sections(ui: &mut Ui, form: &mut Form<'_>, page: &PageMedia) {
    let p = theme::current(ui);
    let landscape = page.width > page.height;
    let view = form.state.printer.paper.clone();
    theme::section_heading(ui, "Paper");
    grid("paper-grid").show(ui, |ui| {
        row_label(ui, "Size");
        let current = describe_page_size(page.width, page.height);
        let sizes: Vec<(String, f64, f64)> = match &view {
            Some(v) => v
                .sizes()
                .into_iter()
                .map(|m| {
                    let shown = page_display_name(&m.name).unwrap_or_else(|| m.name.clone());
                    (shown, mm(m.width), mm(m.height))
                })
                .collect(),
            None => common_page_sizes()
                .filter_map(|name| {
                    let size = PageSize::from_pwg(name).ok()?;
                    let shown = page_display_name(name)?;
                    Some((shown, size.width_mm(), size.height_mm()))
                })
                .collect(),
        };
        let mut pick: Option<(f64, f64)> = None;
        let response = fixed_combo(
            ui,
            egui::ComboBox::from_id_salt("paper-size"),
            &current,
            150.0,
            |ui| {
                for (shown, w, h) in &sizes {
                    if ui.selectable_label(*shown == current, shown).clicked() {
                        pick = Some((*w, *h));
                    }
                }
            },
        )
        .response;
        // The row label names the combo for the eye; screen readers and
        // tests get the full name.
        ui.ctx()
            .accesskit_node_builder(response.id, |n| n.set_label("Paper size"));
        if let Some((w, h)) = pick {
            let (short, long) = (w.min(h), w.max(h));
            let (width, height) = if landscape {
                (long, short)
            } else {
                (short, long)
            };
            if (width, height) != (page.width, page.height) {
                form.immediate
                    .push(media_update(json!({ "width": width, "height": height })));
            }
        }
        ui.end_row();

        row_label(ui, "Orientation");
        let mut sel = landscape;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut sel, false, "Portrait");
            ui.selectable_value(&mut sel, true, "Landscape");
        });
        if sel != landscape {
            form.immediate.push(Command::SetMedia {
                media: Media::Page(turned(page)),
            });
        }
        ui.end_row();

        let m = page.margins;
        let max = page.width.min(page.height) / 2.0;
        for (key, name, value) in [
            ("top", "Top margin", m.top),
            ("bottom", "Bottom margin", m.bottom),
            ("left", "Left margin", m.left),
            ("right", "Right margin", m.right),
        ] {
            let label = row_label(ui, name);
            form.number(
                ui,
                ("page-margin", key),
                value,
                0.0..=max,
                0.1,
                " mm",
                |v| media_update(json!({ "margins": { key: v } })),
            )
            .labelled_by(label);
            ui.end_row();
        }
    });

    theme::section_heading(ui, "Resolution");
    let mut dpis: Vec<u32> = match &view {
        Some(v) if !v.dpis.is_empty() => v.dpis.clone(),
        _ => PAGE_RESOLUTIONS.to_vec(),
    };
    if !dpis.contains(&page.resolution) {
        dpis.push(page.resolution);
        dpis.sort_unstable();
    }
    let mut sel = page.resolution;
    let response = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt("page-dpi"),
        &format!("{} dpi", page.resolution),
        150.0,
        |ui| {
            for dpi in &dpis {
                ui.selectable_value(&mut sel, *dpi, format!("{dpi} dpi"));
            }
        },
    )
    .response;
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_label("Resolution"));
    response.on_hover_text(
        "Dot grid of QR codes and barcodes, and resolution of raster output; \
         printers without it get their own",
    );
    if sel != page.resolution {
        form.immediate
            .push(media_update(json!({ "resolution": sel })));
    }

    ui.add_space(4.0);
    grid("page-output-grid").show(ui, |ui| {
        row_label(ui, "Output");
        let mut sel = page.output;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut sel, PageOutput::Vector, "Vector")
                .on_hover_text(
                    "Prints a PDF of outlines, sharp at any printer resolution; \
                     printers without PDF get a raster",
                );
            ui.selectable_value(&mut sel, PageOutput::Raster, "Raster")
                .on_hover_text(
                    "Prints a bitmap at the resolution above; zooming in shows its dots",
                );
        });
        if sel != page.output {
            form.immediate
                .push(media_update(json!({ "output": sel.as_str() })));
        }
        ui.end_row();
    });

    ui.add_space(6.0);
    let sheet = view.as_ref().and_then(|v| {
        v.sheet(page.width, page.height)
            .or_else(|| v.default_sheet())
            .cloned()
    });
    let hover = match (&view, &sheet) {
        (None, _) => "Select a reachable page printer first".to_owned(),
        (Some(_), None) => "The printer reports no paper sizes with margins".to_owned(),
        (Some(_), Some(m)) => format!(
            "Sets {} with the printer's margins",
            page_display_name(&m.name).unwrap_or_else(|| m.name.clone())
        ),
    };
    let r = ui
        .add_enabled(
            sheet.is_some(),
            egui::Button::new(format!("{}  Paper from printer", icon::TRAY_ARROW_DOWN)),
        )
        .on_hover_text(&hover)
        .on_disabled_hover_text(&hover);
    if r.clicked()
        && let Some(m) = sheet
    {
        let (short, long) = (mm(m.width.min(m.height)), mm(m.width.max(m.height)));
        let (width, height) = if landscape {
            (long, short)
        } else {
            (short, long)
        };
        let next = PageMedia {
            width,
            height,
            margins: design_margins(&m.margins, landscape),
            ..page.clone()
        };
        if next != *page {
            form.immediate.push(Command::SetMedia {
                media: Media::Page(next),
            });
        }
    }
    if view.is_none() {
        ui.label(
            RichText::new("Common sizes; a page printer lists its own")
                .small()
                .color(p.text_weak),
        );
    }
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
    let length_mm = form.preview.resolved().map_or_else(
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
