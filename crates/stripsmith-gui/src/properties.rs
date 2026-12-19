//! Inspector forms of each element kind, and the placeholder hint and
//! field menu below placeholder-capable fields.

use eframe::egui::text::LayoutJob;
use eframe::egui::{self, Align, Button, FontSelection, Id, RichText, Ui};
use egui_phosphor::regular as icon;
use serde::Serialize;
use serde_json::{Map, Value, json};
use stripsmith_app::FactsKind;
use stripsmith_model::{
    AlignH, AlignV, BarcodeProps, Command, Dither, ElementKind, ElementRef, Field, FontRef,
    FrameProps, ImageProps, LineDirection, LineProps, QR_STANDARD_QUIET_ZONE, QrEcc, QrProps,
    Symbology, TextProps, placeholders,
};

use crate::fonts;
use crate::inspector::{Form, fixed_combo, grid, row_label};
use crate::issues;
use crate::state::Editor;
use crate::theme::{self, IconButton};
use crate::tools;

/// Width of combo boxes; with the label column it stays inside the
/// inspector's default width, so the panel does not grow with the
/// selection.
pub(crate) const COMBO_WIDTH: f32 = 136.0;
/// Widest entry of the insert menu, points; a longer description ends
/// with an ellipsis.
const INSERT_MENU_WIDTH: f32 = 320.0;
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
pub(crate) fn update(id: &str, key: &str, value: impl Serialize) -> Command {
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
    fixed_combo(ui, egui::ComboBox::from_id_salt(salt), text, width, |ui| {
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
pub(crate) fn show(ui: &mut Ui, form: &mut Form<'_>, e: ElementRef<'_>) {
    let id = e.id();
    match e.kind() {
        ElementKind::Text(t) => text(ui, form, id, t),
        ElementKind::Barcode(b) => barcode(ui, form, id, b),
        ElementKind::Qr(q) => qr(ui, form, id, q),
        ElementKind::Image(i) => image(ui, form, id, i),
        ElementKind::Frame(f) => frame_style(ui, form, id, f),
        ElementKind::Line(l) => line(ui, form, id, l),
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
fn placeholder_hint(ui: &mut Ui, fields: &[Field], source: &str) -> Option<String> {
    let p = theme::current(ui);
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_enabled_ui(!fields.is_empty(), |ui| {
            ui.menu_button(
                RichText::new(format!("{}  Insert field", icon::BRACKETS_CURLY)).small(),
                |ui| {
                    ui.set_max_width(INSERT_MENU_WIDTH);
                    for f in fields {
                        let entry = insert_entry(ui, f);
                        let room = ui.available_width() - 2.0 * ui.spacing().button_padding.x;
                        let cut = ui.painter().layout_job(entry.clone()).size().x > room;
                        let mut r = ui.add(Button::new(entry).truncate());
                        if cut {
                            r = r.on_hover_text(f.description.trim());
                        }
                        if r.clicked() {
                            picked = Some(f.name.clone());
                            ui.close();
                        }
                    }
                },
            )
            .response
            .on_disabled_hover_text("Add fields in the Fields panel");
        });
        let (text, color) = match placeholders(source) {
            Err(_) => ("Invalid placeholder syntax".to_owned(), p.error_text),
            Ok(used) => {
                let unknown: Vec<String> = used
                    .into_iter()
                    .filter(|n| !fields.iter().any(|f| f.name == *n))
                    .map(|n| format!("`{n}`"))
                    .collect();
                if !unknown.is_empty() {
                    (format!("Unknown field {}", unknown.join(", ")), p.warn)
                } else if fields.is_empty() {
                    ("No fields defined".to_owned(), p.text_weak)
                } else {
                    let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                    (format!("Fields: {}", names.join(", ")), p.text_weak)
                }
            }
        };
        ui.label(RichText::new(text).small().color(color));
    });
    picked
}

/// Returns the insert menu's entry of `f`: its placeholder, then the
/// description in small weak text.
fn insert_entry(ui: &Ui, f: &Field) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut add = |text: RichText| {
        text.append_to(&mut job, ui.style(), FontSelection::Default, Align::Center);
    };
    add(RichText::new(format!("{{{{ {} }}}}", f.name)).monospace());
    let note = f.description.trim();
    if !note.is_empty() {
        let color = theme::current(ui).text_weak;
        add(RichText::new(format!("  {note}")).small().color(color));
    }
    job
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
            t.align.horizontal,
            &[
                (AlignH::Left, icon::TEXT_ALIGN_LEFT, "Align left"),
                (AlignH::Center, icon::TEXT_ALIGN_CENTER, "Align centre"),
                (AlignH::Right, icon::TEXT_ALIGN_RIGHT, "Align right"),
            ],
        ) {
            form.immediate
                .push(update(id, "align", json!({ "horizontal": a })));
        }
        ui.end_row();
        row_label(ui, "");
        if let Some(a) = icon_choice(
            ui,
            t.align.vertical,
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
            form.immediate
                .push(update(id, "align", json!({ "vertical": a })));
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
fn note(ui: &mut Ui, text: impl Into<String>) -> egui::Response {
    let p = theme::current(ui);
    ui.add(egui::Label::new(RichText::new(text).small().color(p.text_weak)).wrap())
}

/// Shows that a QR code or barcode prints inverted, with the reason on
/// hover.
fn inverted_note(ui: &mut Ui) {
    note(ui, "Inverted for dark tape").on_hover_text(
        "Tape is darker than its ink: the code prints light around dark modules, as scanners expect",
    );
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
                f.min_width_mm,
                2.0 * f.min_width_mm
            ),
        );
        if f.inverted {
            inverted_note(ui);
        }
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

fn qr(ui: &mut Ui, form: &mut Form<'_>, id: &str, q: &QrProps) {
    let label = theme::section_heading(ui, "QR data");
    template_text(ui, form, ("data", id), &q.data, true, label, |s| {
        update(id, "data", s)
    });
    element_issues(ui, form, id);
    ui.add_space(4.0);
    grid("qr-grid").show(ui, |ui| {
        let label = row_label(ui, "Error correction");
        if let Some(e) = choice(ui, ("ecc", id), label, q.error_correction, &ECC) {
            form.immediate.push(update(id, "error_correction", e));
        }
        ui.end_row();
        let label = row_label(ui, "Quiet zone");
        let zones = quiet_zone_options(q.quiet_zone);
        let options: Vec<(u8, &str)> = zones.iter().map(|(v, t)| (*v, t.as_str())).collect();
        if let Some(z) = choice(ui, ("quiet-zone", id), label, q.quiet_zone, &options) {
            form.immediate.push(update(id, "quiet_zone", z));
        }
        ui.end_row();
    });
    if q.quiet_zone < QR_STANDARD_QUIET_ZONE {
        note(ui, "Keep the surroundings of the bounds clear");
    }
    if let Some(FactsKind::Qr(f)) = form.preview.facts_of(id).map(|f| &f.kind) {
        if f.module_dots > 0 {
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
        if f.inverted {
            inverted_note(ui);
        }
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

/// Returns the update of a frame's outline to `width` mm; 0 removes it.
fn frame_stroke(id: &str, width: f64) -> Command {
    if width > 0.0 {
        update(id, "stroke", json!({ "width": width }))
    } else {
        update(id, "stroke", Value::Null)
    }
}

/// Shows a frame's stroke, corner radius and fill. A stroke of 0 stands
/// for no outline.
fn frame_style(ui: &mut Ui, form: &mut Form<'_>, id: &str, r: &FrameProps) {
    theme::section_heading(ui, "Style");
    grid("frame-style-grid").show(ui, |ui| {
        let label = row_label(ui, "Stroke");
        form.number(
            ui,
            ("stroke", id),
            r.stroke.map_or(0.0, |s| s.width),
            0.0..=20.0,
            0.02,
            " mm",
            |v| frame_stroke(id, v),
        )
        .labelled_by(label);
        ui.end_row();
        let label = row_label(ui, "Corner radius");
        form.number(
            ui,
            ("radius", id),
            r.corner_radius,
            0.0..=f64::INFINITY,
            0.05,
            " mm",
            |v| update(id, "corner_radius", v),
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
            l.stroke.width,
            0.0..=20.0,
            0.02,
            " mm",
            |v| update(id, "stroke", json!({ "width": v })),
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
