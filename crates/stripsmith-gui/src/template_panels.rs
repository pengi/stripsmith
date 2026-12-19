//! Panels of the template's media: Media (tape, paper or label sheet;
//! target tape, resolution, material checks at print; paper size,
//! orientation, margins; the rows of [`crate::sheet_form`]) and Label
//! (name, length, margins, cutting).

use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;
use serde_json::{Map, Value, json};
use stripsmith_app::{PaperFromPrinter, PaperMedia, describe_page_size};
use stripsmith_model::{
    Command, DEFAULT_RESOLUTION, DeviceProfile, EnforceMaterial, LabelLength, Media, PageOutput,
    PageSize, System, TapeMedia, Template, ceil_mm, common_page_sizes, device_profiles, floor_mm,
    page_display_name, resolutions,
};

use crate::from_printer::PaperView;
use crate::inspector::{self, Form, fixed_combo, grid, row_label};
use crate::products;
use crate::reference_sheet;
use crate::sheet_form;
use crate::sheet_presets;
use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor, round_mm};
use crate::theme;

/// Kind of media the Media panel offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Tape,
    Paper,
    LabelSheet,
}

impl MediaKind {
    /// Returns the kind of `media`; `None` for media the panel does not
    /// offer.
    fn of(media: &Media) -> Option<Self> {
        match media {
            Media::Tape(_) => Some(Self::Tape),
            Media::Page(_) => Some(Self::Paper),
            Media::LabelSheet(_) => Some(Self::LabelSheet),
            Media::Label(_) => None,
        }
    }
}

/// Shows the Media panel: the Tape | Paper | Label sheet choice, then the
/// sections of the media. Other media parse and save; the panel shows why
/// the editor cannot edit or print them.
pub fn show_media(ui: &mut Ui, editor: &mut Editor) {
    inspector::panel(ui, editor, "media", |ui, form, t| {
        media_kind_choice(ui, form, t);
        match &t.media {
            Media::Page(page) => paper_sections(ui, form, PaperMedia::Page(page)),
            Media::LabelSheet(sheet) => paper_sections(ui, form, PaperMedia::LabelSheet(sheet)),
            Media::Tape(_) | Media::Label(_) => match t.media.brother_tape() {
                Ok(tape) => media_sections(ui, form, t, tape),
                Err(e) => {
                    let p = theme::current(ui);
                    ui.label(RichText::new(e.to_string()).color(p.error_text));
                }
            },
        }
    });
}

/// Shows the Tape | Paper | Label sheet choice. A switch replaces the media
/// in one undo step and keeps the layout.
fn media_kind_choice(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    let current = MediaKind::of(&t.media);
    let mut sel = current;
    ui.horizontal(|ui| {
        for (kind, name, hover) in [
            (MediaKind::Tape, "Tape", "Brother P-touch tape"),
            (
                MediaKind::Paper,
                "Paper",
                "Sheets on a page printer, one page per data row",
            ),
            (
                MediaKind::LabelSheet,
                "Label sheet",
                "Sheets of equal labels on a page printer, one label per data row",
            ),
        ] {
            ui.selectable_value(&mut sel, Some(kind), name)
                .on_hover_text(hover);
        }
    });
    if sel == current {
        return;
    }
    if let Some(media) = sel.and_then(|kind| switched(form, &t.media, kind)) {
        form.immediate.push(Command::SetMedia { media });
    }
}

/// Returns the media a switch from `media` to `kind` gives. Paper and label
/// sheets convert into each other on the same paper. Other media give way to
/// the selected page printer's default paper (else A4), or the default 12 mm
/// tape at the printer's resolution.
fn switched(form: &Form<'_>, media: &Media, kind: MediaKind) -> Option<Media> {
    Some(match (media, kind) {
        (_, MediaKind::Tape) => {
            let dpi = form.state.printer.dpi.unwrap_or(DEFAULT_RESOLUTION);
            stripsmith_app::new_template("", DEFAULT_TAPE_WIDTH_MM, dpi)
                .ok()?
                .media
        }
        (Media::LabelSheet(sheet), MediaKind::Paper) => Media::Page(sheet.to_page()),
        (Media::Page(page), MediaKind::LabelSheet) => Media::LabelSheet(page.to_label_sheet()),
        (_, MediaKind::Paper) => default_paper(form),
        (_, MediaKind::LabelSheet) => {
            Media::LabelSheet(default_paper(form).as_page()?.to_label_sheet())
        }
    })
}

/// Returns a page of the selected page printer's default size, else A4.
fn default_paper(form: &Form<'_>) -> Media {
    let view = form.state.printer.paper.as_ref();
    Media::page(match view.and_then(|v| v.paper.default_paper()) {
        Some(m) => PageSize::mm(mm(m.width), mm(m.height)),
        None => PageSize::from_pwg(A4).expect("A4 is self-describing"),
    })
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

/// Returns `media` turned to the other orientation; `None` for square paper,
/// which has one.
fn turned(media: PaperMedia<'_>) -> Option<Media> {
    match media {
        PaperMedia::Page(page) => Some(page.turned())
            .filter(|next| next != page)
            .map(Media::Page),
        PaperMedia::LabelSheet(sheet) => Some(sheet.turned())
            .filter(|next| next != sheet)
            .map(Media::LabelSheet),
    }
}

/// Returns what "Paper from printer" sets on `media`, or the reason the
/// button is disabled.
fn from_printer(
    media: PaperMedia<'_>,
    view: Option<&PaperView>,
) -> Result<PaperFromPrinter, String> {
    let view = view.ok_or("Select a reachable page printer first")?;
    view.paper
        .take(&view.printer, media)
        .map_err(|e| e.to_string())
}

/// Returns the tooltip of the button that sets `taken`.
fn from_printer_hover(taken: &PaperFromPrinter) -> String {
    let name = taken.paper_name();
    match &taken.media {
        Media::LabelSheet(_) => format!(
            "Sets {name}, and label margins where the sheet margins are narrower than \
             the printer's"
        ),
        Media::Page(_) | Media::Tape(_) | Media::Label(_) => {
            format!("Sets {name} with the printer's margins")
        }
    }
}

/// Shows the paper size, orientation, resolution and output of media for a
/// page printer, the margins of a page or the rows of a label sheet
/// ([`sheet_form`]), "Paper from printer", and "Print reference sheet" for
/// a label sheet.
fn paper_sections(ui: &mut Ui, form: &mut Form<'_>, media: PaperMedia<'_>) {
    let p = theme::current(ui);
    let paper = media.paper();
    let landscape = paper.is_landscape();
    let view = form.state.printer.paper.clone();
    if let PaperMedia::LabelSheet(sheet) = media {
        sheet_presets::section(ui, form, sheet);
    }
    theme::section_heading(ui, "Paper");
    grid("paper-grid").show(ui, |ui| {
        row_label(ui, "Size");
        let current = describe_page_size(paper.width, paper.height);
        let sizes: Vec<(String, f64, f64)> = match &view {
            Some(v) => v
                .paper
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
            if (width, height) != (paper.width, paper.height) {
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
        if sel != landscape
            && let Some(media) = turned(media)
        {
            form.immediate.push(Command::SetMedia { media });
        }
        ui.end_row();

        let PaperMedia::Page(page) = media else {
            return;
        };
        let m = page.margins;
        let max = paper.width.min(paper.height) / 2.0;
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

    if let PaperMedia::LabelSheet(sheet) = media {
        sheet_form::show(ui, form, sheet);
    }

    theme::section_heading(ui, "Resolution");
    let mut dpis: Vec<u32> = match &view {
        Some(v) if !v.dpis.is_empty() => v.dpis.clone(),
        _ => PAGE_RESOLUTIONS.to_vec(),
    };
    if !dpis.contains(&paper.resolution) {
        dpis.push(paper.resolution);
        dpis.sort_unstable();
    }
    let mut sel = paper.resolution;
    let response = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt("page-dpi"),
        &format!("{} dpi", paper.resolution),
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
    if sel != paper.resolution {
        form.immediate
            .push(media_update(json!({ "resolution": sel })));
    }

    ui.add_space(4.0);
    grid("page-output-grid").show(ui, |ui| {
        row_label(ui, "Output");
        let mut sel = paper.output;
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
        if sel != paper.output {
            form.immediate
                .push(media_update(json!({ "output": sel.as_str() })));
        }
        ui.end_row();
    });

    ui.add_space(6.0);
    let next = from_printer(media, view.as_ref());
    let hover = match &next {
        Ok(taken) => from_printer_hover(taken),
        Err(reason) => reason.clone(),
    };
    let r = ui
        .add_enabled(
            next.is_ok(),
            egui::Button::new(format!("{}  Paper from printer", icon::TRAY_ARROW_DOWN)),
        )
        .on_hover_text(&hover)
        .on_disabled_hover_text(&hover);
    if r.clicked()
        && let Ok(PaperFromPrinter { media: next, .. }) = next
    {
        let same = match (&next, media) {
            (Media::Page(a), PaperMedia::Page(b)) => a == b,
            (Media::LabelSheet(a), PaperMedia::LabelSheet(b)) => a == b,
            _ => false,
        };
        if !same {
            form.immediate.push(Command::SetMedia { media: next });
        }
    }
    if view.is_none() {
        ui.label(
            RichText::new("Common sizes; a page printer lists its own")
                .small()
                .color(p.text_weak),
        );
    }
    if let PaperMedia::LabelSheet(_) = media {
        ui.add_space(4.0);
        if reference_sheet::button(ui, &form.state.printer.reference_sheet) {
            form.state.print_reference_sheet = true;
        }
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
pub(crate) fn media_update(patch: Value) -> Command {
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
