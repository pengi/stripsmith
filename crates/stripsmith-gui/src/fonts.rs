//! Font selector of text elements and the font section of the template
//! settings.
//!
//! The selector lists the generic families, then the installed and
//! embedded families of the document, each name drawn in its own face.
//! Samples come from the renderer's text engine (cosmic-text) as
//! antialiased coverage, cached as textures per family and pixel density.
//! Only visible rows render, a few per frame, so scrolling through
//! hundreds of families keeps the frame time low.

use std::collections::HashMap;

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Id, Popup, PopupCloseBehavior, RichText, ScrollArea,
    Sense, TextEdit, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_app::{DocId, EmbedOutcome};
use stripsmith_mcp::SharedWorkspace;
use stripsmith_model::{ElementKind, FontRef, Template};
use stripsmith_render::{Embedding, FaceInfo, FontFamilyInfo, FontSource};

use crate::state::{lock_ws, try_lock_ws};
use crate::theme;
use crate::toasts::{Level, Message};

/// Generic families with their display names, listed above the installed
/// families.
pub const GENERIC_FAMILIES: [(&str, &str); 3] = [
    ("sans-serif", "Sans serif"),
    ("serif", "Serif"),
    ("monospace", "Monospace"),
];

/// Size of the family name samples, points.
const SAMPLE_PT: f32 = 17.0;
/// Height of a family row in the selector, points.
const ROW_HEIGHT: f32 = 32.0;
/// Width of the selector popup, points.
const POPUP_WIDTH: f32 = 380.0;
/// Height of the family list, points.
const LIST_HEIGHT: f32 = 340.0;
/// Samples rendered per frame; further visible rows follow on the next
/// frames.
const SAMPLES_PER_FRAME: usize = 6;

/// Rendered family name.
struct Sample {
    texture: TextureHandle,
    /// Size in points.
    size: Vec2,
    /// Family drawn; differs from the row for generic families.
    family: String,
}

/// Font catalogue and sample cache of the open document.
#[derive(Default)]
pub struct FontsState {
    /// Families of a document, listed once per document and embed.
    catalogue: Option<(DocId, Vec<FontFamilyInfo>)>,
    /// Font file names stored in the document; workspace font directories
    /// load the same way, so the catalogue alone cannot tell them apart.
    embedded_files: Vec<String>,
    /// Samples keyed by lower-case family and pixels per point; `None`
    /// marks families without a drawable face.
    samples: HashMap<(String, u32), Option<Sample>>,
    /// Search text of the selector.
    pub search: String,
    /// Pass number and samples left to render in it.
    budget: (u64, usize),
}

impl FontsState {
    /// Returns the installed, workspace and embedded families available to
    /// `doc`, sorted by name.
    pub fn families(&mut self, workspace: &SharedWorkspace, doc: &DocId) -> &[FontFamilyInfo] {
        let stale = self.catalogue.as_ref().is_none_or(|(d, _)| d != doc);
        if stale {
            // A failed listing leaves the selector with the generic families.
            let mut ws = lock_ws(workspace);
            let families = ws.fonts(None, Some(doc)).unwrap_or_default();
            self.embedded_files = ws
                .document(doc)
                .map(|d| d.resources.fonts.keys().cloned().collect())
                .unwrap_or_default();
            self.catalogue = Some((doc.clone(), families));
            self.samples.clear();
        }
        self.catalogue
            .as_ref()
            .map(|(_, f)| f.as_slice())
            .unwrap_or(&[])
    }

    /// Returns the family named `name`, ignoring case.
    pub fn family(&self, name: &str) -> Option<&FontFamilyInfo> {
        let lower = name.trim().to_lowercase();
        self.catalogue
            .as_ref()?
            .1
            .iter()
            .find(|f| f.family.to_lowercase() == lower)
    }

    /// Returns whether `face` comes from the document's embedded fonts.
    pub fn is_embedded_face(&self, face: &FaceInfo) -> bool {
        matches!(&face.source, FontSource::Embedded { file_name }
            if self.embedded_files.contains(file_name))
    }

    /// Returns whether any face of the family comes from the document.
    pub fn is_embedded(&self, f: &FontFamilyInfo) -> bool {
        f.faces.iter().any(|face| self.is_embedded_face(face))
    }

    /// Drops the catalogue and samples; the next use lists fonts again.
    pub fn invalidate(&mut self) {
        self.catalogue = None;
        self.samples.clear();
    }

    /// Returns the sample of `family`, rendering it when the frame's budget
    /// allows.
    fn sample(
        &mut self,
        ctx: &egui::Context,
        workspace: &SharedWorkspace,
        doc: &DocId,
        family: &str,
    ) -> Option<&Sample> {
        let ppp = ctx.pixels_per_point();
        let key = (family.to_lowercase(), ppp.to_bits());
        if !self.samples.contains_key(&key) {
            let pass = ctx.cumulative_pass_nr();
            if self.budget.0 != pass {
                self.budget = (pass, SAMPLES_PER_FRAME);
            }
            if self.budget.1 == 0 {
                ctx.request_repaint();
                return None;
            }
            let mut ws = try_lock_ws(workspace, ctx)?;
            self.budget.1 -= 1;
            let font = FontRef {
                family: family.to_owned(),
                ..FontRef::default()
            };
            let sample = ws
                .font_sample(Some(doc), &font, family, SAMPLE_PT * ppp)
                .ok()
                .flatten()
                .map(|s| {
                    let pixels = s.alpha.iter().map(|a| Color32::from_white_alpha(*a));
                    let image = ColorImage::new([s.width, s.height], pixels.collect());
                    let texture = ctx.load_texture(
                        format!("font-sample-{family}"),
                        image,
                        TextureOptions::LINEAR,
                    );
                    Sample {
                        texture,
                        size: vec2(s.width as f32, s.height as f32) / ppp,
                        family: s.family,
                    }
                });
            self.samples.insert(key.clone(), sample);
        }
        self.samples.get(&key).and_then(Option::as_ref)
    }
}

/// Returns the display text of an embedding permission.
pub fn embedding_text(e: Embedding) -> &'static str {
    match e {
        Embedding::Installable => "Installable",
        Embedding::Editable => "Editable",
        Embedding::PreviewPrint => "Preview & print",
        Embedding::Restricted => "Restricted",
    }
}

fn embedding_hint(e: Embedding) -> &'static str {
    match e {
        Embedding::Installable => "Licence allows embedding without restriction",
        Embedding::Editable => "Licence allows embedding; documents stay editable",
        Embedding::PreviewPrint => "Licence allows embedding for preview and print only",
        Embedding::Restricted => "Licence forbids embedding; the face stays out of the template",
    }
}

/// Returns the face the renderer picks for `weight` and `italic`: matching
/// style first, then the closest weight.
pub fn nearest_face(f: &FontFamilyInfo, weight: u16, italic: bool) -> Option<&FaceInfo> {
    f.faces
        .iter()
        .min_by_key(|face| (face.italic != italic, face.weight.abs_diff(weight)))
}

/// Returns the most restrictive permission among the family's faces.
fn family_embedding(f: &FontFamilyInfo) -> Option<Embedding> {
    f.faces.iter().map(|face| face.embedding).max()
}

/// Returns the font change for picking `family` while the element uses
/// `current`: the family's face closest to the current weight and style.
pub fn pick_family(
    family: &str,
    info: Option<&FontFamilyInfo>,
    current: &FontRef,
) -> serde_json::Value {
    let (weight, italic) = info
        .and_then(|f| nearest_face(f, current.weight, current.italic))
        .map_or((current.weight, current.italic), |face| {
            (face.weight, face.italic)
        });
    serde_json::json!({ "family": family, "weight": weight, "italic": italic })
}

/// Rows of the selector after filtering by the search text.
enum Row<'a> {
    Generic(&'static str, &'static str),
    Family(&'a FontFamilyInfo),
}

impl Row<'_> {
    fn name(&self) -> &str {
        match self {
            Row::Generic(name, _) => name,
            Row::Family(f) => &f.family,
        }
    }
}

/// Shows the family button; its popup lists the families. Returns the
/// font change of a picked family, as properties of the element's `font`.
pub(crate) fn family_selector(
    ui: &mut Ui,
    fonts: &mut FontsState,
    workspace: &SharedWorkspace,
    doc: &DocId,
    current: &FontRef,
    label: Id,
    width: f32,
) -> Option<serde_json::Value> {
    let p = theme::current(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    // The row label stays visual: an accessible relation to it would
    // replace the button's own name.
    let _ = label;
    response.widget_info(|| WidgetInfo::labeled(egui::Role::ComboBox, true, "Font family"));
    let visuals = ui.style().interact(&response);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), visuals.bg_fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS),
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let text_rect = rect.shrink2(vec2(8.0, 0.0));
    let galley = ui.painter().layout(
        current.family.clone(),
        egui::TextStyle::Body.resolve(ui.style()),
        p.text,
        text_rect.width() - 16.0,
    );
    let galley = if galley.size().x > text_rect.width() - 16.0 {
        let mut job = egui::text::LayoutJob::simple_singleline(
            current.family.clone(),
            egui::TextStyle::Body.resolve(ui.style()),
            p.text,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(text_rect.width() - 16.0);
        ui.painter().layout_job(job)
    } else {
        galley
    };
    ui.painter().galley(
        egui::pos2(text_rect.left(), rect.center().y - galley.size().y / 2.0),
        galley,
        p.text,
    );
    ui.painter().text(
        egui::pos2(text_rect.right(), rect.center().y),
        egui::Align2::RIGHT_CENTER,
        icon::CARET_DOWN,
        egui::FontId::proportional(12.0),
        p.text_weak,
    );

    let popup_id = Popup::default_response_id(&response);
    let opened = response.clicked() && !Popup::is_id_open(ui.ctx(), popup_id);
    let mut picked = None;
    Popup::from_toggle_button_response(&response)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(POPUP_WIDTH)
        .show(|ui| {
            picked = selector_popup(ui, fonts, workspace, doc, current, opened);
            if picked.is_some() {
                ui.close();
            }
        });
    picked.map(|(family, info)| pick_family(&family, info.as_ref(), current))
}

/// Shows the search field and the family list. Returns the picked family
/// with its catalogue entry.
fn selector_popup(
    ui: &mut Ui,
    fonts: &mut FontsState,
    workspace: &SharedWorkspace,
    doc: &DocId,
    current: &FontRef,
    opened: bool,
) -> Option<(String, Option<FontFamilyInfo>)> {
    let p = theme::current(ui);
    ui.set_width(POPUP_WIDTH);
    let search = ui.add(
        TextEdit::singleline(&mut fonts.search)
            .hint_text(format!("{}  Search fonts", icon::MAGNIFYING_GLASS))
            .desired_width(f32::INFINITY),
    );
    // The hint is a placeholder, not a name, for screen readers.
    ui.ctx()
        .accesskit_node_builder(search.id, |n| n.set_label("Search fonts"));
    if opened {
        search.request_focus();
    }
    let families = fonts.families(workspace, doc).to_vec();
    let needle = fonts.search.trim().to_lowercase();
    let rows: Vec<Row<'_>> = GENERIC_FAMILIES
        .iter()
        .map(|(n, d)| Row::Generic(n, d))
        .chain(families.iter().map(Row::Family))
        .filter(|r| needle.is_empty() || r.name().to_lowercase().contains(&needle))
        .collect();
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "{} of {} families",
            rows.len(),
            families.len() + GENERIC_FAMILIES.len()
        ))
        .small()
        .color(p.text_weak),
    );
    let mut picked = None;
    let current_lower = current.family.to_lowercase();
    // The popup area keeps its previous size, which caps the list's available
    // height; an explicit height lets the list grow back after a search.
    let list_height = (rows.len() as f32 * ROW_HEIGHT).min(LIST_HEIGHT);
    ScrollArea::vertical()
        .min_scrolled_height(list_height)
        .max_height(list_height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in &rows[range] {
                let selected = row.name().to_lowercase() == current_lower;
                if family_row(ui, fonts, workspace, doc, row, selected).clicked() {
                    let info = match row {
                        Row::Family(f) => Some((*f).clone()),
                        Row::Generic(..) => None,
                    };
                    picked = Some((row.name().to_owned(), info));
                }
            }
        });
    if rows.is_empty() {
        ui.label(RichText::new("No matching family").color(p.text_weak));
    }
    picked
}

/// Shows one family row: the name in its own face, then the source and
/// licence tags.
fn family_row(
    ui: &mut Ui,
    fonts: &mut FontsState,
    workspace: &SharedWorkspace,
    doc: &DocId,
    row: &Row<'_>,
    selected: bool,
) -> egui::Response {
    let p = theme::current(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let name = row.name().to_owned();
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, &name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = if selected {
        p.accent_weak
    } else if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);

    // Tags on the right: embedded marker and licence of the family.
    let mut right = rect.right() - 8.0;
    let small = egui::FontId::proportional(11.0);
    let mut tag = |text: &str, color: Color32| {
        let g = ui
            .painter()
            .layout_no_wrap(text.to_owned(), small.clone(), color);
        let pos = egui::pos2(right - g.size().x, rect.center().y - g.size().y / 2.0);
        right -= g.size().x + 8.0;
        ui.painter().galley(pos, g, color);
    };
    let mut hover = Vec::new();
    match row {
        Row::Generic(_, display) => {
            tag("Generic", p.text_weak);
            hover.push(format!("{display}: resolved to an installed family"));
        }
        Row::Family(f) => {
            if let Some(e) = family_embedding(f) {
                let color = if e == Embedding::Restricted {
                    p.warn
                } else {
                    p.text_weak
                };
                tag(embedding_text(e), color);
                hover.push(embedding_hint(e).to_owned());
            }
            if fonts.is_embedded(f) {
                tag(&format!("{}  Embedded", icon::PACKAGE), p.accent);
                hover.push("Embedded in the template".to_owned());
            }
            hover.push(format!(
                "{} face{}",
                f.faces.len(),
                if f.faces.len() == 1 { "" } else { "s" }
            ));
        }
    }

    let left = rect.left() + 8.0;
    let max_w = (right - left - 4.0).max(20.0);
    let sample = fonts.sample(ui.ctx(), workspace, doc, &name);
    match sample {
        Some(s) => {
            let w = s.size.x.min(max_w);
            let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(w / s.size.x, 1.0));
            let img = egui::Rect::from_min_size(
                egui::pos2(left, rect.center().y - s.size.y / 2.0),
                vec2(w, s.size.y),
            );
            ui.painter().image(s.texture.id(), img, uv, p.text);
            if let Row::Generic(..) = row {
                hover.insert(0, format!("Drawn in {}", s.family));
            }
        }
        None => {
            ui.painter().text(
                egui::pos2(left, rect.center().y),
                egui::Align2::LEFT_CENTER,
                &name,
                egui::FontId::proportional(14.0),
                p.text_weak,
            );
        }
    }
    response.on_hover_text(format!("{name}\n{}", hover.join("\n")))
}

/// Returns the weights of the family's real faces with their names,
/// ascending; unknown families get every CSS weight.
pub fn weight_choices(info: Option<&FontFamilyInfo>, current: u16) -> Vec<(u16, String)> {
    let mut weights: Vec<u16> = match info {
        Some(f) => f.faces.iter().map(|face| face.weight).collect(),
        None => WEIGHTS.iter().map(|(w, _)| *w).collect(),
    };
    if !weights.contains(&current) {
        weights.push(current);
    }
    weights.sort_unstable();
    weights.dedup();
    weights
        .into_iter()
        .map(|w| {
            let name = WEIGHTS
                .iter()
                .find(|(v, _)| *v == w)
                .map_or_else(|| format!("Weight {w}"), |(_, n)| (*n).to_owned());
            let missing = info.is_some_and(|f| !f.faces.iter().any(|face| face.weight == w));
            (
                w,
                if missing {
                    format!("{name} (missing)")
                } else {
                    name
                },
            )
        })
        .collect()
}

const WEIGHTS: [(u16, &str); 9] = [
    (100, "Thin"),
    (200, "Extra light"),
    (300, "Light"),
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
    (800, "Extra bold"),
    (900, "Black"),
];

/// Returns the families of the template's text elements, in first-use
/// order.
fn used_families(t: &Template) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in t.walk() {
        if let ElementKind::Text(text) = n.element.kind()
            && !out
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&text.font.family))
        {
            out.push(text.font.family.clone());
        }
    }
    out
}

fn size_text(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} kB", bytes.div_ceil(1024))
    }
}

/// Shows the Fonts panel: families in use with their source, the
/// embedded files, and the embed action.
pub fn show_panel(ui: &mut Ui, editor: &mut crate::state::Editor) {
    let embedded = editor.embedded_fonts().to_vec();
    crate::inspector::panel(ui, editor, "fonts", |ui, form, t| {
        if template_section(ui, form.fonts, t, &embedded) {
            form.embed_fonts = true;
        }
    });
}

/// Shows the template's fonts. Returns whether the user asked to embed.
fn template_section(
    ui: &mut Ui,
    fonts: &FontsState,
    t: &Template,
    embedded: &[(String, usize)],
) -> bool {
    let p = theme::current(ui);
    let families = used_families(t);
    if families.is_empty() {
        ui.label(RichText::new("No text elements").color(p.text_weak));
    }
    for family in &families {
        let generic = GENERIC_FAMILIES.iter().any(|(n, _)| n == family);
        let (glyph, note, color) = if generic {
            (icon::TEXT_AA, "Generic, not embedded", p.text_weak)
        } else {
            match fonts.family(family) {
                Some(f) if fonts.is_embedded(f) => (icon::PACKAGE, "Embedded", p.accent),
                Some(f) if family_embedding(f) == Some(Embedding::Restricted) => {
                    (icon::LOCK, "Installed, restricted", p.warn)
                }
                Some(_) => (icon::DESKTOP, "Installed", p.text_weak),
                None => (icon::WARNING, "Missing, uses fallback", p.warn),
            }
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(glyph).color(color));
            ui.label(family);
            ui.label(RichText::new(note).small().color(color));
        });
    }
    if !embedded.is_empty() {
        ui.add_space(2.0);
        for (name, size) in embedded {
            ui.label(
                RichText::new(format!("{}  {name}  {}", icon::FILE, size_text(*size)))
                    .small()
                    .color(p.text_weak),
            );
        }
    }
    ui.add_space(4.0);
    ui.button(format!("{}  Embed fonts in template", icon::PACKAGE))
        .on_hover_text("Copies the font files of the faces in use into the template")
        .clicked()
}

/// Returns the toasts of an embed: the embedded files, or that nothing
/// was new, then one warning with the faces left out.
pub fn embed_messages(out: &EmbedOutcome) -> Vec<Message> {
    let result = if out.embedded.is_empty() {
        Message::new(Level::Info, "Nothing new to embed")
    } else {
        Message::new(Level::Ok, format!("Embedded: {}", out.embedded.join(", ")))
    };
    let restricted = (!out.skipped_restricted.is_empty()).then(|| {
        Message::new(
            Level::Warning,
            format!("Skipped, restricted: {}", out.skipped_restricted.join(", ")),
        )
    });
    // Generic families (sans-serif) never resolve to a file, so this is
    // common and only informative.
    let unresolved = (!out.unresolved.is_empty()).then(|| {
        Message::new(
            Level::Info,
            format!("Not embedded: {}", out.unresolved.join(", ")),
        )
    });
    std::iter::once(result)
        .chain(restricted)
        .chain(unresolved)
        .collect()
}

/// Embeds the document's fonts, reports the result as toasts and lists
/// fonts again, since embedded faces changed.
pub fn embed(editor: &mut crate::state::Editor) {
    let result = editor.ws().embed_fonts(&editor.doc);
    editor.refresh();
    match result {
        Ok(out) => {
            editor.fonts.invalidate();
            editor.toasts.extend(embed_messages(&out));
        }
        Err(e) => editor.report(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(weight: u16, italic: bool) -> FaceInfo {
        FaceInfo {
            weight,
            italic,
            post_script_name: String::new(),
            source: FontSource::System {
                path: String::new(),
            },
            embedding: Embedding::Installable,
        }
    }

    #[test]
    fn picks_nearest_real_face() {
        let f = FontFamilyInfo {
            family: "Inter".into(),
            faces: vec![face(400, false), face(600, false), face(400, true)],
        };
        let bold = FontRef {
            family: "x".into(),
            weight: 700,
            italic: false,
        };
        let v = pick_family("Inter", Some(&f), &bold);
        assert_eq!(v["weight"], 600);
        assert_eq!(v["italic"], false);
        let italic = FontRef {
            italic: true,
            ..bold.clone()
        };
        assert_eq!(pick_family("Inter", Some(&f), &italic)["italic"], true);
        assert_eq!(pick_family("serif", None, &bold)["weight"], 700);

        let w = weight_choices(Some(&f), 700);
        let names: Vec<&str> = w.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["Regular", "Semibold", "Bold (missing)"]);
        assert_eq!(weight_choices(None, 400).len(), 9);
    }

    #[test]
    fn embed_messages_by_outcome() {
        let levels = |out: &EmbedOutcome| -> Vec<(Level, String)> {
            embed_messages(out)
                .into_iter()
                .map(|m| (m.level, m.text))
                .collect()
        };
        let mut out = EmbedOutcome {
            embedded: vec!["A.ttf".into(), "B.ttf".into()],
            skipped_restricted: Vec::new(),
            unresolved: Vec::new(),
        };
        assert_eq!(levels(&out), [(Level::Ok, "Embedded: A.ttf, B.ttf".into())]);
        out.embedded.clear();
        out.skipped_restricted = vec!["Locked".into()];
        out.unresolved = vec!["sans-serif".into(), "Gone".into()];
        assert_eq!(
            levels(&out),
            [
                (Level::Info, "Nothing new to embed".into()),
                (Level::Warning, "Skipped, restricted: Locked".into()),
                (Level::Info, "Not embedded: sans-serif, Gone".into()),
            ]
        );
    }
}
