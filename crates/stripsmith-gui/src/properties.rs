//! Inspector forms of each element kind, and the placeholder hint and
//! field menu below placeholder-capable fields.

use eframe::egui::{self, Id, RichText, Ui};
use egui_phosphor::regular as icon;
use serde::Serialize;
use serde_json::{Map, Value, json};
use stripsmith_app::{FactsKind, QrFacts};
use stripsmith_model::{
    AlignH, AlignV, BarcodeProps, Command, Dither, Element, ElementKind, FontRef, FontSize, Frame,
    ImageFit, ImageProps, LineDirection, LineProps, QR_MAX_MODULE_DOTS, QR_STANDARD_QUIET_ZONE,
    QrEcc, QrProps, RectProps, Symbology, TextProps, placeholders,
};

use crate::fonts;
use crate::inspector::{Form, grid, row_label};
use crate::issues;
use crate::state::{Editor, round_mm};
use crate::theme::{self, IconButton};
use crate::tools;

/// Width of combo boxes; with the label column it stays inside the
/// inspector's default width, so the panel does not grow with the
/// selection.
const COMBO_WIDTH: f32 = 136.0;
/// Width of the font family button, points.
const FAMILY_WIDTH: f32 = 168.0;

const SYMBOLOGIES: [(Symbology, &str); 9] = [
    (Symbology::Code128, "Code 128"),
    (Symbology::Code39, "Code 39"),
    (Symbology::Code93, "Code 93"),
    (Symbology::Codabar, "Codabar"),
    (Symbology::Ean13, "EAN-13"),
    (Symbology::Ean8, "EAN-8"),
    (Symbology::UpcA, "UPC-A"),
    (Symbology::UpcE, "UPC-E"),
    (Symbology::Itf, "ITF (2 of 5)"),
];

const ECC: [(QrEcc, &str); 4] = [
    (QrEcc::Low, "Low (7 %)"),
    (QrEcc::Medium, "Medium (15 %)"),
    (QrEcc::Quartile, "Quartile (25 %)"),
    (QrEcc::High, "High (30 %)"),
];

const FITS: [(ImageFit, &str); 3] = [
    (ImageFit::Contain, "Contain"),
    (ImageFit::Cover, "Cover"),
    (ImageFit::Stretch, "Stretch"),
];

const DITHERS: [(Dither, &str); 3] = [
    (Dither::Threshold, "Threshold"),
    (Dither::FloydSteinberg, "Floyd–Steinberg"),
    (Dither::None, "Any ink"),
];

const DIRECTIONS: [(LineDirection, &str); 4] = [
    (LineDirection::Horizontal, "Horizontal"),
    (LineDirection::Vertical, "Vertical"),
    (LineDirection::DiagonalDown, "Diagonal down"),
    (LineDirection::DiagonalUp, "Diagonal up"),
];

/// Returns an update of one property of element `id`.
fn update(id: &str, key: &str, value: impl Serialize) -> Command {
    let mut properties = Map::new();
    properties.insert(
        key.to_owned(),
        serde_json::to_value(value).unwrap_or(Value::Null),
    );
    Command::UpdateElement {
        id: id.to_owned(),
        properties,
    }
}

/// Shows a combo box over `options`; returns the newly chosen value.
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    label: Id,
    current: T,
    options: &[(T, &str)],
) -> Option<T> {
    choice_sized(ui, salt, label, current, options, COMBO_WIDTH)
}

fn choice_sized<T: Copy + PartialEq>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    label: Id,
    current: T,
    options: &[(T, &str)],
    width: f32,
) -> Option<T> {
    let mut sel = current;
    let text = options
        .iter()
        .find(|(v, _)| *v == current)
        .map_or("", |(_, t)| *t);
    egui::ComboBox::from_id_salt(salt)
        .selected_text(text)
        .width(width)
        .show_ui(ui, |ui| {
            for (v, t) in options {
                ui.selectable_value(&mut sel, *v, *t);
            }
        })
        .response
        .labelled_by(label);
    (sel != current).then_some(sel)
}

/// Shows a row of icon buttons; returns the newly chosen value.
fn icon_choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: T,
    options: &[(T, &str, &str)],
) -> Option<T> {
    let mut out = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (v, glyph, tip) in options {
            if ui
                .add(IconButton::new(glyph, tip).selected(current == *v))
                .clicked()
                && current != *v
            {
                out = Some(*v);
            }
        }
    });
    out
}

/// Shows the form of `e`'s kind.
pub(crate) fn show(ui: &mut Ui, form: &mut Form<'_>, e: &Element) {
    match &e.kind {
        ElementKind::Text(t) => text(ui, form, &e.id, t),
        ElementKind::Barcode(b) => barcode(ui, form, &e.id, b),
        ElementKind::Qr(q) => qr(ui, form, &e.id, e.frame, q),
        ElementKind::Image(i) => image(ui, form, &e.id, i),
        ElementKind::Rect(r) => rect(ui, form, &e.id, r),
        ElementKind::Line(l) => line(ui, form, &e.id, l),
    }
}

/// Shows a placeholder-capable text field with the field hint and the
/// insert menu below it.
fn template_text(
    ui: &mut Ui,
    form: &mut Form<'_>,
    key: (&str, &str),
    model: &str,
    multiline: bool,
    label: Id,
    make: impl Fn(String) -> Command,
) {
    form.text(ui, key, model, multiline, &make)
        .labelled_by(label);
    let id = Form::key_id(key);
    let current = form.current_text(id).unwrap_or_else(|| model.to_owned());
    if let Some(name) = placeholder_hint(ui, &form.fields, &current) {
        let inserted = insert_placeholder(ui.ctx(), id, &current, &name);
        form.immediate.push(make(inserted));
    }
}

/// Shows the hint of the template's fields with problems of `source`, and
/// the insert menu. Returns the field picked from the menu.
fn placeholder_hint(ui: &mut Ui, fields: &[String], source: &str) -> Option<String> {
    let p = theme::current(ui);
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_enabled_ui(!fields.is_empty(), |ui| {
            ui.menu_button(
                RichText::new(format!("{}  Insert field", icon::BRACKETS_CURLY)).small(),
                |ui| {
                    for f in fields {
                        let text = RichText::new(format!("{{{{ {f} }}}}")).monospace();
                        if ui.button(text).clicked() {
                            picked = Some(f.clone());
                            ui.close();
                        }
                    }
                },
            )
            .response
            .on_disabled_hover_text("Add fields in the template settings (no selection)");
        });
        let (text, color) = match placeholders(source) {
            Err(_) => ("Invalid placeholder syntax".to_owned(), p.error_text),
            Ok(used) => {
                let unknown: Vec<String> = used
                    .into_iter()
                    .filter(|n| !fields.contains(n))
                    .map(|n| format!("`{n}`"))
                    .collect();
                if !unknown.is_empty() {
                    (format!("Unknown field {}", unknown.join(", ")), p.warn)
                } else if fields.is_empty() {
                    ("No fields defined".to_owned(), p.text_weak)
                } else {
                    (format!("Fields: {}", fields.join(", ")), p.text_weak)
                }
            }
        };
        ui.label(RichText::new(text).small().color(color));
    });
    picked
}

/// Returns `source` with `{{ name }}` inserted at the text field's last
/// cursor position, or appended when the field has no cursor.
fn insert_placeholder(ctx: &egui::Context, text_id: Id, source: &str, name: &str) -> String {
    let at = egui::TextEdit::load_state(ctx, text_id)
        .and_then(|s| s.cursor.char_range())
        .map(|r| r.primary.index.0)
        .and_then(|ci| {
            source
                .char_indices()
                .map(|(b, _)| b)
                .chain(std::iter::once(source.len()))
                .nth(ci)
        })
        .unwrap_or(source.len());
    let mut out = source.to_owned();
    out.insert_str(at, &format!("{{{{ {name} }}}}"));
    out
}

fn text(ui: &mut Ui, form: &mut Form<'_>, id: &str, t: &TextProps) {
    let label = theme::section_heading(ui, "Text");
    template_text(ui, form, ("content", id), &t.content, true, label, |s| {
        update(id, "content", s)
    });
    ui.add_space(4.0);

    theme::section_heading(ui, "Font");
    grid("font-grid").show(ui, |ui| {
        let label = row_label(ui, "Family");
        if let Some(change) = fonts::family_selector(
            ui,
            form.fonts,
            form.workspace,
            form.doc,
            &t.font,
            label,
            FAMILY_WIDTH,
        ) {
            form.immediate.push(update(id, "font", change));
        }
        ui.end_row();

        let info = form.fonts.family(&t.font.family).cloned();
        let label = row_label(ui, "Weight");
        ui.horizontal(|ui| {
            let weights = fonts::weight_choices(info.as_ref(), t.font.weight);
            let options: Vec<(u16, &str)> = weights.iter().map(|(w, n)| (*w, n.as_str())).collect();
            let weight = t.font.weight;
            if let Some(w) = choice_sized(ui, ("weight", id), label, weight, &options, 112.0) {
                form.immediate
                    .push(update(id, "font", json!({ "weight": w })));
            }
            let has_italic = info
                .as_ref()
                .is_none_or(|f| f.faces.iter().any(|face| face.italic));
            let mut italic = t.font.italic;
            let r = ui
                .add_enabled(
                    has_italic || italic,
                    egui::Checkbox::new(&mut italic, "Italic"),
                )
                .on_disabled_hover_text("The family has no italic face");
            if r.changed() {
                form.immediate
                    .push(update(id, "font", json!({ "italic": italic })));
            }
        });
        ui.end_row();

        row_label(ui, "Face");
        face_note(ui, info.as_ref(), &t.font, |face| {
            form.fonts.is_embedded_face(face)
        });
        ui.end_row();

        let label = row_label(ui, "Size");
        let fit = matches!(t.size, FontSize::FitFrame { .. });
        if let Some(fit_sel) = choice(
            ui,
            ("size-mode", id),
            label,
            fit,
            &[(true, "Fit frame"), (false, "Fixed")],
        ) {
            let size = match (fit_sel, t.size) {
                (false, FontSize::FitFrame { max_pt }) => FontSize::Points { pt: max_pt },
                (true, FontSize::Points { pt }) => FontSize::FitFrame { max_pt: pt },
                (_, s) => s,
            };
            form.immediate.push(update(id, "size", size));
        }
        ui.end_row();
        let (text, pt) = match t.size {
            FontSize::FitFrame { max_pt } => ("Max size", max_pt),
            FontSize::Points { pt } => ("Font size", pt),
        };
        let label = row_label(ui, text);
        let size = t.size;
        form.number(ui, ("pt", id), pt, 1.0..=400.0, 0.2, " pt", |v| {
            let size = match size {
                FontSize::FitFrame { .. } => FontSize::FitFrame { max_pt: v },
                FontSize::Points { .. } => FontSize::Points { pt: v },
            };
            update(id, "size", size)
        })
        .labelled_by(label);
        ui.end_row();

        let label = row_label(ui, "Line spacing");
        form.number(
            ui,
            ("line-spacing", id),
            t.line_spacing,
            0.5..=4.0,
            0.01,
            "×",
            |v| update(id, "line_spacing", v),
        )
        .labelled_by(label);
        ui.end_row();

        row_label(ui, "Align");
        if let Some(a) = icon_choice(
            ui,
            t.align_h,
            &[
                (AlignH::Left, icon::TEXT_ALIGN_LEFT, "Align left"),
                (AlignH::Center, icon::TEXT_ALIGN_CENTER, "Align centre"),
                (AlignH::Right, icon::TEXT_ALIGN_RIGHT, "Align right"),
            ],
        ) {
            form.immediate.push(update(id, "align_h", a));
        }
        ui.end_row();
        row_label(ui, "");
        if let Some(a) = icon_choice(
            ui,
            t.align_v,
            &[
                (AlignV::Top, icon::ALIGN_TOP_SIMPLE, "Align top"),
                (
                    AlignV::Center,
                    icon::ALIGN_CENTER_VERTICAL_SIMPLE,
                    "Align middle",
                ),
                (AlignV::Bottom, icon::ALIGN_BOTTOM_SIMPLE, "Align bottom"),
            ],
        ) {
            form.immediate.push(update(id, "align_v", a));
        }
        ui.end_row();
    });
}

/// Shows where the element's face comes from and its embedding licence.
fn face_note(
    ui: &mut Ui,
    info: Option<&stripsmith_render::FontFamilyInfo>,
    font: &FontRef,
    embedded: impl Fn(&stripsmith_render::FaceInfo) -> bool,
) {
    let p = theme::current(ui);
    let generic = fonts::GENERIC_FAMILIES
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case(font.family.trim()));
    let (text, color, hover) =
        match info.and_then(|f| fonts::nearest_face(f, font.weight, font.italic)) {
            _ if generic => (
                "Generic family".to_owned(),
                p.text_weak,
                "Resolved to an installed family when rendering; not embedded".to_owned(),
            ),
            None => (
                format!("{}  Not installed", icon::WARNING),
                p.warn,
                "Renders with the sans-serif fallback".to_owned(),
            ),
            Some(face) => {
                let (origin, source) = match &face.source {
                    stripsmith_render::FontSource::Embedded { file_name } if embedded(face) => {
                        ("Embedded", file_name.clone())
                    }
                    stripsmith_render::FontSource::Embedded { file_name } => {
                        ("Installed", file_name.clone())
                    }
                    stripsmith_render::FontSource::System { path } => ("Installed", path.clone()),
                };
                let restricted = face.embedding == stripsmith_render::Embedding::Restricted;
                (
                    format!(
                        "{}  {origin}, {}",
                        if restricted {
                            icon::LOCK
                        } else {
                            icon::SEAL_CHECK
                        },
                        fonts::embedding_text(face.embedding)
                    ),
                    if restricted { p.warn } else { p.text_weak },
                    format!("{}\n{source}", face.post_script_name),
                )
            }
        };
    ui.label(RichText::new(text).small().color(color))
        .on_hover_text(hover);
}

/// Shows the element's issues under its data field.
fn element_issues(ui: &mut Ui, form: &Form<'_>, id: &str) {
    let issues: Vec<_> = form.preview.issues_of(id).collect();
    issues::inline(ui, &issues);
}

/// Shows a small note in the weak text colour, wrapped.
fn note(ui: &mut Ui, text: impl Into<String>) {
    let p = theme::current(ui);
    ui.add(egui::Label::new(RichText::new(text).small().color(p.text_weak)).wrap());
}

fn barcode(ui: &mut Ui, form: &mut Form<'_>, id: &str, b: &BarcodeProps) {
    let label = theme::section_heading(ui, "Barcode data");
    template_text(ui, form, ("data", id), &b.data, false, label, |s| {
        update(id, "data", s)
    });
    element_issues(ui, form, id);
    ui.add_space(4.0);
    grid("barcode-grid").show(ui, |ui| {
        let label = row_label(ui, "Symbology");
        if let Some(s) = choice(ui, ("symbology", id), label, b.symbology, &SYMBOLOGIES) {
            form.immediate.push(update(id, "symbology", s));
        }
        ui.end_row();
    });
    note(ui, format!("Data: {}", b.symbology.format_hint()));
    if let Some(FactsKind::Barcode(f)) = form.preview.facts_of(id).map(|f| &f.kind) {
        note(
            ui,
            format!(
                "Needs at least {:.1} mm; {:.1} mm for 2-dot bars",
                f.min_frame_mm,
                2.0 * f.min_frame_mm
            ),
        );
    }
    ui.add_space(4.0);
    grid("barcode-options-grid").show(ui, |ui| {
        row_label(ui, "");
        let mut show_text = b.show_text;
        if ui.checkbox(&mut show_text, "Show text").changed() {
            form.immediate.push(update(id, "show_text", show_text));
        }
        ui.end_row();
    });
}

/// Quiet zones offered in the QR inspector, in modules; others show as
/// "N modules".
const QUIET_ZONES: [(u8, &str); 3] = [
    (QR_STANDARD_QUIET_ZONE, "Standard (4)"),
    (2, "Narrow (2)"),
    (0, "None"),
];

/// Returns the quiet zone choices, with `current` added in order when it
/// is not one of [`QUIET_ZONES`].
fn quiet_zone_options(current: u8) -> Vec<(u8, String)> {
    let mut out: Vec<(u8, String)> = QUIET_ZONES
        .iter()
        .map(|(v, t)| (*v, (*t).to_owned()))
        .collect();
    if !out.iter().any(|(v, _)| *v == current) {
        let text = match current {
            1 => "1 module".to_owned(),
            n => format!("{n} modules"),
        };
        let at = out
            .iter()
            .position(|(v, _)| *v < current)
            .unwrap_or(out.len());
        out.insert(at, (current, text));
    }
    out
}

/// Returns the module size choices: "Fit frame", then 1 to 8 dots with
/// their size at `dpi`.
fn module_size_options(dpi: Option<u32>) -> Vec<(Option<u8>, String)> {
    let mut out = vec![(None, "Fit frame".to_owned())];
    for d in 1..=QR_MAX_MODULE_DOTS {
        let dots = if d == 1 { "dot" } else { "dots" };
        let text = match dpi {
            Some(dpi) => format!(
                "{d} {dots} ({:.2} mm)",
                f64::from(d) * 25.4 / f64::from(dpi)
            ),
            None => format!("{d} {dots}"),
        };
        out.push((Some(d), text));
    }
    out
}

/// Returns the frame side that holds the QR code of `facts` at its module
/// size, mm, with half a dot of slack: the renderer rounds each frame edge
/// to whole dots, so an exact side can lose a dot and, with "Fit frame",
/// drop the module size.
fn qr_side_mm(facts: &QrFacts, dpi: u32) -> f64 {
    let side_dots = (facts.modules + 2 * facts.quiet_zone) * facts.module_dots;
    let mm = (side_dots as f64 + 0.5) * 25.4 / f64::from(dpi);
    round_mm((mm * 100.0).ceil() / 100.0)
}

fn qr(ui: &mut Ui, form: &mut Form<'_>, id: &str, frame: Frame, q: &QrProps) {
    let label = theme::section_heading(ui, "QR data");
    template_text(ui, form, ("data", id), &q.data, true, label, |s| {
        update(id, "data", s)
    });
    element_issues(ui, form, id);
    ui.add_space(4.0);
    grid("qr-grid").show(ui, |ui| {
        let label = row_label(ui, "Error correction");
        if let Some(e) = choice(ui, ("ecc", id), label, q.ecc, &ECC) {
            form.immediate.push(update(id, "ecc", e));
        }
        ui.end_row();
        let label = row_label(ui, "Quiet zone");
        let zones = quiet_zone_options(q.quiet_zone);
        let options: Vec<(u8, &str)> = zones.iter().map(|(v, t)| (*v, t.as_str())).collect();
        if let Some(z) = choice(ui, ("quiet-zone", id), label, q.quiet_zone, &options) {
            form.immediate.push(update(id, "quiet_zone", z));
        }
        ui.end_row();
        let label = row_label(ui, "Module size");
        let sizes = module_size_options(form.dpi);
        let options: Vec<(Option<u8>, &str)> =
            sizes.iter().map(|(v, t)| (*v, t.as_str())).collect();
        if let Some(m) = choice(ui, ("module-size", id), label, q.module_dots, &options) {
            form.immediate.push(update(id, "module_dots", m));
        }
        ui.end_row();
    });
    if q.quiet_zone < QR_STANDARD_QUIET_ZONE {
        note(ui, "Keep the frame's surroundings clear");
    }
    let facts = match form.preview.facts_of(id).map(|f| &f.kind) {
        Some(FactsKind::Qr(f)) if f.module_dots > 0 => Some(f.clone()),
        _ => None,
    };
    if let Some(f) = &facts {
        note(
            ui,
            format!(
                "Code {:.2} mm: {} modules at {} dot{} each",
                f.size_mm,
                f.modules + 2 * f.quiet_zone,
                f.module_dots,
                if f.module_dots == 1 { "" } else { "s" }
            ),
        );
    }
    ui.add_space(4.0);
    let side = facts
        .as_ref()
        .zip(form.dpi)
        .map(|(f, dpi)| qr_side_mm(f, dpi));
    let r = ui
        .add_enabled(
            side.is_some(),
            egui::Button::new(format!("{}  Fit frame to code", icon::CORNERS_IN)),
        )
        .on_hover_text("Sets width and height to the code's size")
        .on_disabled_hover_text("No code size: invalid data or frame too small");
    if r.clicked()
        && let Some(side) = side
    {
        form.immediate.push(Command::SetFrame {
            id: id.to_owned(),
            frame: Frame {
                w: side,
                h: side,
                ..frame
            },
        });
    }
}

fn image(ui: &mut Ui, form: &mut Form<'_>, id: &str, i: &ImageProps) {
    theme::section_heading(ui, "Image");
    grid("image-grid").show(ui, |ui| {
        row_label(ui, "Asset");
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(RichText::new(&i.asset).monospace())
                    .truncate()
                    .selectable(true),
            )
            .on_hover_text(&i.asset);
        });
        ui.end_row();
        row_label(ui, "");
        if ui
            .button(format!("{}  Replace…", icon::FOLDER_OPEN))
            .clicked()
        {
            form.replace_image = Some(id.to_owned());
        }
        ui.end_row();
        let label = row_label(ui, "Fit");
        if let Some(f) = choice(ui, ("fit", id), label, i.fit, &FITS) {
            form.immediate.push(update(id, "fit", f));
        }
        ui.end_row();
        let label = row_label(ui, "Dither");
        if let Some(d) = choice(ui, ("dither", id), label, i.dither, &DITHERS) {
            form.immediate.push(update(id, "dither", d));
        }
        ui.end_row();
        row_label(ui, "");
        let mut invert = i.invert;
        if ui.checkbox(&mut invert, "Invert").changed() {
            form.immediate.push(update(id, "invert", invert));
        }
        ui.end_row();
    });
}

fn rect(ui: &mut Ui, form: &mut Form<'_>, id: &str, r: &RectProps) {
    theme::section_heading(ui, "Rectangle");
    grid("rect-grid").show(ui, |ui| {
        let label = row_label(ui, "Stroke");
        form.number(
            ui,
            ("stroke", id),
            r.stroke_mm,
            0.0..=20.0,
            0.02,
            " mm",
            |v| update(id, "stroke_mm", v),
        )
        .labelled_by(label);
        ui.end_row();
        let label = row_label(ui, "Corner radius");
        form.number(
            ui,
            ("radius", id),
            r.corner_radius_mm,
            0.0..=50.0,
            0.05,
            " mm",
            |v| update(id, "corner_radius_mm", v),
        )
        .labelled_by(label);
        ui.end_row();
        row_label(ui, "");
        let mut fill = r.fill;
        if ui.checkbox(&mut fill, "Fill").changed() {
            form.immediate.push(update(id, "fill", fill));
        }
        ui.end_row();
    });
}

fn line(ui: &mut Ui, form: &mut Form<'_>, id: &str, l: &LineProps) {
    theme::section_heading(ui, "Line");
    grid("line-grid").show(ui, |ui| {
        let label = row_label(ui, "Direction");
        if let Some(d) = choice(ui, ("direction", id), label, l.direction, &DIRECTIONS) {
            form.immediate.push(update(id, "direction", d));
        }
        ui.end_row();
        let label = row_label(ui, "Stroke");
        form.number(
            ui,
            ("stroke", id),
            l.stroke_mm,
            0.0..=20.0,
            0.02,
            " mm",
            |v| update(id, "stroke_mm", v),
        )
        .labelled_by(label);
        ui.end_row();
    });
}

/// Asks for an image file, stores it as an asset and points element `id`
/// at it, as one undo step (the asset itself is not undoable).
pub fn replace_image(editor: &mut Editor, id: &str) {
    let Some(path) = (editor.image_picker)() else {
        return;
    };
    match tools::add_image_asset(editor, &path) {
        Ok(asset) => {
            editor.apply(vec![update(id, "asset", asset)]);
        }
        Err(e) => editor.report(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_without_cursor_appends() {
        let ctx = egui::Context::default();
        let s = insert_placeholder(&ctx, Id::unique("none"), "Hi ", "name");
        assert_eq!(s, "Hi {{ name }}");
    }
}
