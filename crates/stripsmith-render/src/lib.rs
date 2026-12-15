//! Renders stripsmith templates to the 1-bit print raster and to colour
//! previews.
//!
//! Drawing happens at device resolution into a coverage buffer the size of
//! the printable area (raster lines × printable pins), thresholded at 50 %
//! and placed into a head-wide [`Bitmap`] at the tape's pin offset. The
//! preview is produced from that bitmap, so preview equals print.
//!
//! Dots are treated as square: content renders at `dpi_y`. Profiles with
//! `dpi_x != dpi_y` print rotated content distorted by that ratio.
//!
//! Before the length is computed and anything is drawn, the element tree
//! is laid out per data row: free parents place children at their stored
//! positions, auto-layout frames by their layout, and hug measures text with
//! a fixed font size and QR codes with a fixed module size as they draw.
//! [`Renderer::measure_labels`] runs the same steps without drawing.

mod barcode;
mod facts;
mod fonts;
mod issue;
mod picture;
mod preview;
pub mod raster;
mod resolve;
mod resources;
mod shapes;
mod text;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use stripsmith_model::{
    Axis, Bitmap, Bounds, Cassette, DeviceProfile, ElementKind, ElementRef, FontRef, FontSize,
    TapeMargins, TapeMedia, TapeWidth, Template, bind, outside_printable_area,
};

pub use facts::{BarcodeFacts, ElementFacts, FactsKind, QrFacts, TextFacts};
pub use fonts::{Embedding, FaceInfo, FontFamilyInfo, FontFile, FontSource};
pub use issue::{RenderError, RenderIssue, RenderIssueCode};
pub use preview::{PreviewOptions, color_rgb, encode_png, preview};
pub use resources::{MemoryResources, Resources};
pub use text::FontSample;

use facts::round2;
use raster::{Coverage, DotBounds, to_bitmap};
use text::{BoxPx, SizeRule, TextSpec, draw_sample, draw_text};

/// Largest element content rasterised, in dots (about 24 mm × 3 m bounds).
const MAX_CONTENT_DOTS: usize = 64 * 1024 * 1024;

/// Text overflow below this many dots is rounding noise, not an issue.
const OVERFLOW_TOLERANCE_DOTS: f32 = 0.5;

/// Construction options of a [`Renderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererOptions {
    /// Loads installed fonts. Tests turn this off for reproducible output.
    pub system_fonts: bool,
}

impl Default for RendererOptions {
    fn default() -> Self {
        Self { system_fonts: true }
    }
}

/// Physical layout a rendered label was drawn for.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelGeometry {
    /// Cassette of the template's tape media.
    pub cassette: Cassette,
    /// Pin table entry of the tape size.
    pub tape_width: TapeWidth,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub head_pins: u32,
    pub margins: TapeMargins,
}

/// Result of [`Renderer::render`].
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedLabel {
    /// Print raster: head-wide lines at device resolution, margins included.
    pub bitmap: Bitmap,
    pub length_mm: f64,
    /// Raster lines, equal to `bitmap.length()`.
    pub length_dots: usize,
    pub geometry: LabelGeometry,
    pub issues: Vec<RenderIssue>,
    /// Resolved sizes of text, barcode and QR elements, in z-order.
    pub facts: Vec<ElementFacts>,
    /// Resolved boxes of all elements with finite boxes, depth-first in
    /// draw order; elements that draw nothing have one too.
    pub bounds: Vec<ElementBounds>,
}

impl RenderedLabel {
    /// Returns the colour preview; see [`preview`].
    pub fn preview(&self, opts: &PreviewOptions) -> image::RgbaImage {
        preview(self, opts)
    }

    /// Returns the resolved box of element `id`.
    pub fn bounds_of(&self, id: &str) -> Option<Bounds> {
        self.bounds
            .iter()
            .find(|b| b.element_id == id)
            .map(|b| b.bounds)
    }
}

/// Result of [`Renderer::measure_labels`] for one data row: the label as
/// [`Renderer::render`] lays it out, without drawing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MeasuredLabel {
    /// Total length in mm, margins included; equals
    /// [`RenderedLabel::length_mm`].
    pub length: f64,
    /// Resolved boxes of all elements, depth-first in draw order.
    pub bounds: Vec<ElementBounds>,
}

impl MeasuredLabel {
    /// Returns the resolved box of element `id`.
    pub fn bounds_of(&self, id: &str) -> Option<Bounds> {
        self.bounds
            .iter()
            .find(|b| b.element_id == id)
            .map(|b| b.bounds)
    }
}

/// Resolved box of an element in mm, in label coordinates: `x` along the
/// tape from the end of the leading margin, `y` across the tape from the
/// top of the printable area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ElementBounds {
    pub element_id: String,
    pub bounds: Bounds,
}

/// Bound template with its resolved layout and the label geometry derived
/// from it, shared by rendering and measuring.
struct Prepared {
    template: Template,
    tape_width: TapeWidth,
    length_mm: f64,
    /// Resolved box of every element in the order of [`Template::walk`].
    boxes: Vec<Bounds>,
}

impl Prepared {
    /// Returns the resolved boxes with their element ids.
    fn element_bounds(&self) -> impl Iterator<Item = ElementBounds> + '_ {
        self.template
            .walk()
            .zip(&self.boxes)
            .map(|(n, b)| ElementBounds {
                element_id: n.element.id().to_owned(),
                bounds: *b,
            })
    }
}

/// Returns the tape of `t` that rendering supports: horizontal
/// `brother_ptouch` tape.
fn brother_tape(t: &Template) -> Result<&TapeMedia, RenderError> {
    t.media.brother_tape().map_err(RenderError::Media)
}

/// Template renderer. Holds the font database and glyph cache; create one
/// and reuse it, since loading system fonts takes time.
pub struct Renderer {
    fonts: fonts::FontStore,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer").finish_non_exhaustive()
    }
}

struct Scale {
    /// Content pixels per mm.
    dots_per_mm: f64,
    px_per_pt: f64,
}

impl Renderer {
    /// Returns a renderer; with `system_fonts` it scans installed fonts.
    pub fn new(options: RendererOptions) -> Self {
        Self {
            fonts: fonts::FontStore::new(options.system_fonts),
        }
    }

    /// Makes the embedded fonts of `resources` available, ahead of system
    /// fonts of the same family. [`Renderer::render`] calls this itself;
    /// call it directly to list a bundle's fonts before rendering.
    pub fn load_fonts(&mut self, resources: &dyn Resources) {
        self.fonts.sync(resources);
    }

    /// Lists font families with their faces (system and embedded).
    pub fn font_families(&mut self) -> Vec<FontFamilyInfo> {
        self.fonts.families()
    }

    /// Returns the whole font file `font` resolves to, for embedding into a
    /// bundle. `None` for generic (`sans-serif`, ...) and unknown families.
    pub fn font_file_for(&mut self, font: &FontRef) -> Option<FontFile> {
        self.fonts.font_file(font)
    }

    /// Draws `text` on one line in the face `font` resolves to, antialiased,
    /// for font selectors. `None` for unknown families, empty text and
    /// sizes outside 1 to 512 px. Fonts come from the last
    /// [`Renderer::load_fonts`] or render.
    pub fn font_sample(&mut self, font: &FontRef, text: &str, size_px: f32) -> Option<FontSample> {
        draw_sample(&mut self.fonts, font, text, size_px)
    }

    /// Binds `data`, lays out the tree and computes the label length.
    fn prepare(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        profile: &DeviceProfile,
        resources: &dyn Resources,
    ) -> Result<Prepared, RenderError> {
        let tape = brother_tape(template)?;
        let cassette = tape.cassette();
        // Heat-shrink tubes and flat tape of the same nominal size differ in
        // geometry (e.g. HS 3:1 9.0 mm vs TZe 9 mm), so look up by family.
        let tape_width = profile.tape_for(&cassette).cloned().ok_or_else(|| {
            RenderError::UnsupportedTapeWidth {
                width_mm: cassette.size,
                device: profile.id.clone(),
            }
        })?;
        let t = bind(template, data)?.template;
        self.fonts.sync(resources);
        // The stored printable size is the design canvas; the raster keeps
        // the profile's pin count.
        let boxes = resolve::resolve(&t, profile, tape.printable.size, &mut self.fonts);
        let extent = t
            .walk()
            .zip(&boxes)
            .filter(|(n, _)| n.depth == 0)
            .fold(0.0, |acc: f64, (_, b)| acc.max(b.right()));
        let length_mm = tape.length_for(extent);
        if !(length_mm.is_finite() && length_mm > 0.0) {
            return Err(RenderError::InvalidLength { length_mm });
        }
        let max_mm = profile.max_length_for(&cassette);
        if length_mm > max_mm {
            return Err(RenderError::LengthTooLong { length_mm, max_mm });
        }
        Ok(Prepared {
            template: t,
            tape_width,
            length_mm,
            boxes,
        })
    }

    /// Binds each row of `rows` into the template and returns the label
    /// length and resolved element boxes [`Renderer::render`] would use,
    /// without drawing. Fails per row where `render` fails.
    pub fn measure_labels(
        &mut self,
        template: &Template,
        rows: &[Map<String, Value>],
        profile: &DeviceProfile,
        resources: &dyn Resources,
    ) -> Vec<Result<MeasuredLabel, RenderError>> {
        rows.iter()
            .map(|row| {
                let p = self.prepare(template, row, profile, resources)?;
                Ok(MeasuredLabel {
                    length: p.length_mm,
                    bounds: p.element_bounds().collect(),
                })
            })
            .collect()
    }

    /// Binds `data` into the template's placeholders, lays out the tree
    /// and renders the label for `profile`. Problems with single elements
    /// become issues; only media, binding and geometry failures are
    /// errors.
    pub fn render(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        profile: &DeviceProfile,
        resources: &dyn Resources,
    ) -> Result<RenderedLabel, RenderError> {
        let prepared = self.prepare(template, data, profile, resources)?;
        let t = &prepared.template;
        let tape = brother_tape(t)?;
        let cassette = tape.cassette();
        let length_mm = prepared.length_mm;
        let length_dots = (profile.x_mm_to_dots(length_mm).round() as usize).max(1);
        let mut issues = Vec::new();
        if length_mm < profile.min_length_mm {
            issues.push(RenderIssue::new(
                RenderIssueCode::LabelTooShort,
                None,
                format!(
                    "Invalid label length {length_mm:.1} mm, expected at least {:.1} mm",
                    profile.min_length_mm
                ),
            ));
        }

        let printable_h = profile.printable_height_for(&cassette);
        let content_len = tape.fixed_content_length();
        for (n, b) in t.walk().zip(&prepared.boxes) {
            // Validation checks boxes that do not depend on layout.
            let e = n.element;
            let stored = n.absolute.is_some()
                && e.known_size(Axis::X).is_some()
                && e.known_size(Axis::Y).is_some();
            if stored {
                continue;
            }
            if let Some(message) = outside_printable_area(e.id(), b, printable_h, content_len) {
                issues.push(RenderIssue::new(
                    RenderIssueCode::OutsidePrintableArea,
                    Some(e.id()),
                    message,
                ));
            }
        }

        let mut canvas = Coverage::new(length_dots, prepared.tape_width.pin_count as usize);
        let scale = Scale {
            dots_per_mm: f64::from(profile.dpi_y) / 25.4,
            px_per_pt: f64::from(profile.dpi_y) / 72.0,
        };
        let leading = tape.margins.leading;
        // From the template's media, not the loaded tape, so preview and
        // print stay identical.
        let inverted_codes = preview::inverts_codes(&cassette.material);
        let mut facts = Vec::new();
        let bounds = prepared
            .element_bounds()
            .filter(|b| {
                let f = b.bounds;
                [f.x, f.y, f.width, f.height].iter().all(|v| v.is_finite())
            })
            .collect();
        // Binding keeps the element tree, so the walks of the bound and the
        // source template visit the same elements in the same order.
        for ((node, source), b) in t.walk().zip(template.walk()).zip(&prepared.boxes) {
            let mut out = Drawn {
                issues: &mut issues,
                facts: &mut facts,
            };
            self.draw_element(
                node.element,
                b,
                source.element,
                leading,
                profile,
                &scale,
                inverted_codes,
                resources,
                &mut canvas,
                &mut out,
            );
        }
        Ok(RenderedLabel {
            bitmap: to_bitmap(&canvas, &prepared.tape_width, profile.head_pins as usize),
            length_mm,
            length_dots,
            geometry: LabelGeometry {
                cassette,
                tape_width: prepared.tape_width.clone(),
                dpi_x: profile.dpi_x,
                dpi_y: profile.dpi_y,
                head_pins: profile.head_pins,
                margins: tape.margins,
            },
            issues,
            facts,
            bounds,
        })
    }

    /// Draws one bound element at `f`, its box in label coordinates;
    /// `source` is the element before binding. A frame draws only its own
    /// stroke and fill; its children are drawn as elements of their own.
    /// `inverted_codes` draws QR codes and barcodes inverted for dark tape.
    #[allow(clippy::too_many_arguments)]
    fn draw_element(
        &mut self,
        element: ElementRef<'_>,
        f: &Bounds,
        source: ElementRef<'_>,
        leading_mm: f64,
        profile: &DeviceProfile,
        scale: &Scale,
        inverted_codes: bool,
        resources: &dyn Resources,
        canvas: &mut Coverage,
        out: &mut Drawn<'_>,
    ) {
        if let ElementKind::Frame(g) = element.kind()
            && !g.fill
            && g.stroke.is_none_or(|s| s.width <= 0.0)
        {
            // Invisible: nothing to draw, so no size limit applies either.
            return;
        }
        let issues = &mut *out.issues;
        let id = element.id();
        let edges = [
            profile.x_mm_to_dots(leading_mm + f.x),
            profile.y_mm_to_dots(f.y),
            profile.x_mm_to_dots(leading_mm + f.right()),
            profile.y_mm_to_dots(f.bottom()),
        ];
        if !edges.iter().all(|v| v.is_finite()) {
            // Validation reports non-finite sizes and positions.
            return;
        }
        let bounds = DotBounds {
            x0: edges[0].round() as i64,
            y0: edges[1].round() as i64,
            x1: edges[2].round() as i64,
            y1: edges[3].round() as i64,
            rotation: element.node().rotation(),
        };
        let (cw, ch) = bounds.content_size();
        if cw == 0 || ch == 0 {
            return;
        }
        if cw.saturating_mul(ch) > MAX_CONTENT_DOTS {
            issues.push(RenderIssue::new(
                RenderIssueCode::ElementTooLarge,
                Some(id),
                format!("Invalid size of `{id}`: {cw} x {ch} dots, expected at most {MAX_CONTENT_DOTS} dots"),
            ));
            return;
        }
        let mut cov = Coverage::new(cw, ch);
        let push = |issues: &mut Vec<RenderIssue>, (code, msg): (RenderIssueCode, String)| {
            issues.push(RenderIssue::new(code, Some(id), msg));
        };
        let mut fact = |kind: FactsKind| {
            out.facts.push(ElementFacts {
                element_id: id.to_owned(),
                kind,
            });
        };
        match element.kind() {
            ElementKind::Text(p) => {
                let spec = TextSpec {
                    element: id,
                    content: &p.content,
                    font: &p.font,
                    size: match p.size {
                        FontSize::Fixed(pt) => SizeRule::Fixed(pt),
                        FontSize::FitBox { max } => SizeRule::Fit(max),
                    },
                    align_h: p.align.horizontal,
                    align_v: p.align.vertical,
                    line_spacing: p.line_spacing,
                    px_per_pt: scale.px_per_pt,
                };
                let area = BoxPx {
                    x: 0.0,
                    y: 0.0,
                    w: cw as f32,
                    h: ch as f32,
                };
                let out = draw_text(&mut self.fonts, &mut cov, area, &spec);
                for note in out.notes {
                    push(issues, note);
                }
                // Zero when no font resolved; the issue says why.
                if out.size_pt > 0.0 {
                    fact(FactsKind::Text(TextFacts {
                        size_pt: round2(out.size_pt),
                    }));
                }
                let (ow, oh) = out.overflow_px;
                let mm = |px: f32| f64::from(px) / scale.dots_per_mm;
                let mut parts = Vec::new();
                if ow > OVERFLOW_TOLERANCE_DOTS {
                    parts.push(format!("{:.1} mm too wide", mm(ow)));
                }
                if oh > OVERFLOW_TOLERANCE_DOTS {
                    parts.push(format!("{:.1} mm too tall", mm(oh)));
                }
                if !parts.is_empty() {
                    push(
                        issues,
                        (
                            RenderIssueCode::TextOverflow,
                            format!(
                                "Cannot fit text of `{id}` in bounds at {:.1} pt: {}",
                                out.size_pt,
                                parts.join(", ")
                            ),
                        ),
                    );
                }
            }
            ElementKind::Barcode(p) => {
                match barcode::draw_barcode(
                    &mut self.fonts,
                    &mut cov,
                    p,
                    scale.px_per_pt,
                    scale.dots_per_mm,
                    id,
                    inverted_codes,
                ) {
                    Ok((notes, facts)) => {
                        notes.into_iter().for_each(|n| push(issues, n));
                        fact(FactsKind::Barcode(facts));
                    }
                    Err((note, facts)) => {
                        push(issues, note);
                        facts.into_iter().for_each(|f| fact(FactsKind::Barcode(f)));
                        shapes::draw_cross(&mut cov);
                    }
                }
            }
            ElementKind::Qr(p) => {
                match barcode::draw_qr(&mut cov, p, scale.dots_per_mm, id, inverted_codes) {
                    Ok((notes, facts)) => {
                        notes.into_iter().for_each(|n| push(issues, n));
                        fact(FactsKind::Qr(facts));
                    }
                    Err((note, facts)) => {
                        push(issues, note);
                        facts.into_iter().for_each(|f| fact(FactsKind::Qr(f)));
                        shapes::draw_cross(&mut cov);
                    }
                }
            }
            ElementKind::Image(p) => {
                // An empty path, typically an optional field left blank,
                // means no image, as empty content means no text.
                if p.asset.trim().is_empty() {
                    return;
                }
                let result = match resources.asset(&p.asset) {
                    Some(data) => picture::draw_image(&mut cov, p, data, id),
                    None => Err((
                        RenderIssueCode::MissingAsset,
                        missing_asset_message(&p.asset, source.kind(), id),
                    )),
                };
                if let Err(note) = result {
                    push(issues, note);
                    shapes::draw_cross(&mut cov);
                }
            }
            ElementKind::Frame(p) => shapes::draw_rect(&mut cov, p, scale.dots_per_mm),
            ElementKind::Line(p) => shapes::draw_line(&mut cov, p, scale.dots_per_mm),
        }
        bounds.composite(&cov, canvas);
    }
}

/// Issues and facts collected while drawing elements.
struct Drawn<'a> {
    issues: &'a mut Vec<RenderIssue>,
    facts: &'a mut Vec<ElementFacts>,
}

/// Names the resolved path and, when a placeholder produced it, the
/// expression it came from.
fn missing_asset_message(resolved: &str, source: &ElementKind, id: &str) -> String {
    match source {
        ElementKind::Image(src) if src.asset != resolved => {
            format!(
                "Missing asset `{resolved}` (from `{}`) for `{id}`",
                src.asset
            )
        }
        _ => format!("Missing asset `{resolved}` for `{id}`"),
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use crate::resources::MemoryResources;

    /// Returns resources holding the DejaVu Sans fixture fonts.
    pub fn fixture_resources() -> MemoryResources {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fonts");
        let mut r = MemoryResources::default();
        for name in ["DejaVuSans.ttf", "DejaVuSans-Bold.ttf"] {
            r.fonts.insert(
                name.to_owned(),
                std::fs::read(format!("{dir}/{name}")).unwrap(),
            );
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{
        Arrangement, BarcodeProps, FrameProps, FreeChild, ImageProps, LabelLength, Media, Node,
        Point, Size, Stroke, Symbology, WhenMissing, pt_p750w,
    };

    fn renderer() -> Renderer {
        Renderer::new(RendererOptions {
            system_fonts: false,
        })
    }

    fn template(elements: Vec<FreeChild>) -> Template {
        let mut t = Template::new("t", Media::default());
        t.elements = elements;
        t
    }

    fn tape_mut(t: &mut Template) -> &mut TapeMedia {
        t.media.as_tape_mut().unwrap()
    }

    fn el(id: &str, b: Bounds, kind: ElementKind) -> FreeChild {
        FreeChild {
            position: Point::new(b.x, b.y),
            size: Size::<stripsmith_model::FreeRule>::fixed(b.width, b.height),
            node: Node::new(id, kind),
        }
    }

    #[test]
    fn label_length_fixed_and_auto() {
        let p = pt_p750w();
        let res = test_util::fixture_resources();
        let mut r = renderer();
        let mut t = template(vec![]);
        tape_mut(&mut t).length = LabelLength::Fixed(25.4);
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert_eq!(out.length_dots, 180);
        assert_eq!(out.bitmap.length(), 180);
        assert_eq!(out.bitmap.width(), 128);

        let rect = ElementKind::Frame(FrameProps::rectangle());
        let mut t = template(vec![el("rect-1", Bounds::new(0.0, 0.0, 21.4, 5.0), rect)]);
        tape_mut(&mut t).margins = TapeMargins {
            leading: 2.0,
            trailing: 2.0,
        };
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert_eq!(out.length_mm, 25.4);
        assert_eq!(out.length_dots, 180);
        // Frame outline starts after the 2 mm leading margin (14 dots) on the
        // first printable pin.
        let pin0 = p.tape_width(12.0).unwrap().pin_offset as usize;
        assert!(out.bitmap.get(14, pin0));
        assert!(!out.bitmap.get(13, pin0));
        assert!(!out.bitmap.get(14, pin0 - 1));
    }

    /// A frame draws its stroke below its children, whose bounds are
    /// relative to the frame's origin.
    #[test]
    fn frames_draw_outline_and_offset_children() {
        let p = pt_p750w();
        let res = MemoryResources::default();
        let mut r = renderer();
        let child = el(
            "rect-1",
            Bounds::new(2.0, 2.0, 3.0, 2.0),
            ElementKind::Frame(FrameProps {
                fill: true,
                ..FrameProps::default()
            }),
        );
        let group = el(
            "group-1",
            Bounds::new(10.0, 1.0, 10.0, 6.0),
            ElementKind::Frame(FrameProps {
                stroke: Some(Stroke::new(0.3)),
                arrangement: Arrangement::Free {
                    children: vec![child],
                },
                ..Default::default()
            }),
        );
        let t = template(vec![group]);
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        let pin0 = p.tape_width(12.0).unwrap().pin_offset as usize;
        // Leading margin 2 mm: the frame spans 12 to 22 mm (85 to 156
        // dots), 1 to 7 mm across (7 to 50 dots); the child fills 14 to
        // 17 mm (99 to 120 dots), 3 to 5 mm across (21 to 35 dots).
        assert!(out.bitmap.get(90, pin0 + 7), "frame top edge");
        assert!(!out.bitmap.get(90, pin0 + 14), "frame inside blank");
        assert!(out.bitmap.get(110, pin0 + 28), "child at absolute position");
        assert!(
            !out.bitmap.get(35, pin0 + 28),
            "child not at relative position"
        );
        let ids: Vec<&str> = out.bounds.iter().map(|f| f.element_id.as_str()).collect();
        assert_eq!(ids, ["group-1", "rect-1"]);
        assert_eq!(out.bounds[1].bounds, Bounds::new(12.0, 3.0, 3.0, 2.0));
        assert!(out.facts.is_empty());
        assert!(out.issues.is_empty(), "{:?}", out.issues);
    }

    #[test]
    fn unsupported_width_and_bad_length_are_errors() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let mut t = template(vec![]);
        tape_mut(&mut t).size = 13.0;
        let err = r.render(&t, &Map::new(), &pt_p750w(), &res).unwrap_err();
        assert_eq!(
            err.to_string(),
            "[render error]: Unsupported tape width 13 mm for device `brother-pt-p750w`"
        );
        let mut t = template(vec![]);
        tape_mut(&mut t).length = LabelLength::Fixed(0.0);
        assert!(matches!(
            r.render(&t, &Map::new(), &pt_p750w(), &res),
            Err(RenderError::InvalidLength { .. })
        ));
    }

    #[test]
    fn unsupported_media_is_error() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let mut t = template(vec![]);
        t.media =
            serde_json::from_value(serde_json::json!({"type": "label", "width": 50, "height": 30}))
                .unwrap();
        let err = r.render(&t, &Map::new(), &pt_p750w(), &res).unwrap_err();
        assert_eq!(
            err.to_string(),
            "[media error]: Unsupported media `label`, expected `tape`"
        );
        assert!(matches!(err, RenderError::Media(_)));
        let mut t = template(vec![]);
        tape_mut(&mut t).common.system = None;
        let err = r.measure_labels(&t, &[Map::new()], &pt_p750w(), &res);
        assert!(matches!(err[0], Err(RenderError::Media(_))));
    }

    #[test]
    fn invalid_barcode_data_gives_issue_and_cross() {
        let mut r = renderer();
        let kind = ElementKind::Barcode(BarcodeProps {
            symbology: Symbology::Ean13,
            data: "ABC".into(),
            show_text: true,
            ..BarcodeProps::default()
        });
        let t = template(vec![el(
            "barcode-1",
            Bounds::new(0.0, 0.0, 30.0, 9.0),
            kind,
        )]);
        let out = r
            .render(
                &t,
                &Map::new(),
                &pt_p750w(),
                &test_util::fixture_resources(),
            )
            .unwrap();
        assert_eq!(out.issues.len(), 1);
        let issue = &out.issues[0];
        assert_eq!(issue.code, RenderIssueCode::InvalidBarcodeData);
        assert_eq!(issue.element_id.as_deref(), Some("barcode-1"));
        assert_eq!(
            issue.to_string(),
            "[render error]: Invalid EAN-13 data `ABC` in `barcode-1`: expected digits only"
        );
        assert!(out.bitmap.get(14, 29), "cross outline printed");
    }

    #[test]
    fn missing_asset_gives_issue() {
        let mut r = renderer();
        let kind = ElementKind::Image(ImageProps {
            asset: "assets/logo.png".into(),
            ..ImageProps::default()
        });
        let t = template(vec![el("image-1", Bounds::new(0.0, 0.0, 9.0, 9.0), kind)]);
        let out = r
            .render(&t, &Map::new(), &pt_p750w(), &MemoryResources::default())
            .unwrap();
        assert_eq!(out.issues.len(), 1);
        assert_eq!(out.issues[0].code, RenderIssueCode::MissingAsset);
        assert_eq!(
            out.issues[0].to_string(),
            "[render error]: Missing asset `assets/logo.png` for `image-1`"
        );
    }

    #[test]
    fn empty_image_path_draws_nothing() {
        let mut r = renderer();
        let kind = ElementKind::Image(ImageProps {
            asset: "{{ icon }}".into(),
            ..ImageProps::default()
        });
        let mut t = template(vec![el("icon", Bounds::new(0.0, 0.0, 9.0, 9.0), kind)]);
        let mut field = stripsmith_model::Field::new("icon");
        field.when_missing = WhenMissing::Empty;
        t.fields.push(field);
        let res = MemoryResources::default();
        let out = r.render(&t, &Map::new(), &pt_p750w(), &res).unwrap();
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        assert!((0..out.bitmap.length()).all(|x| (0..128).all(|y| !out.bitmap.get(x, y))));

        let data = serde_json::json!({"icon": "assets/x.svg"});
        let out = r
            .render(&t, data.as_object().unwrap(), &pt_p750w(), &res)
            .unwrap();
        assert_eq!(
            out.issues[0].to_string(),
            "[render error]: Missing asset `assets/x.svg` (from `{{ icon }}`) for `icon`"
        );
    }

    #[test]
    fn element_facts() {
        let mut r = renderer();
        let res = test_util::fixture_resources();
        let text = |size| {
            ElementKind::Text(stripsmith_model::TextProps {
                content: "Hi".into(),
                size,
                ..Default::default()
            })
        };
        let ean = ElementKind::Barcode(BarcodeProps {
            symbology: Symbology::Ean13,
            data: "590123412345".into(),
            show_text: false,
            ..BarcodeProps::default()
        });
        let qr = ElementKind::Qr(stripsmith_model::QrProps {
            data: "x".into(),
            ..Default::default()
        });
        let t = template(vec![
            el(
                "fixed",
                Bounds::new(0.0, 0.0, 20.0, 8.0),
                text(FontSize::Fixed(10.0)),
            ),
            el(
                "fit",
                Bounds::new(0.0, 0.0, 20.0, 8.0),
                text(FontSize::FitBox { max: 72.0 }),
            ),
            el("b", Bounds::new(0.0, 0.0, 20.0, 8.0), ean),
            el("q", Bounds::new(0.0, 0.0, 8.0, 8.0), qr),
        ]);
        let out = r.render(&t, &Map::new(), &pt_p750w(), &res).unwrap();
        let ids: Vec<&str> = out.facts.iter().map(|f| f.element_id.as_str()).collect();
        assert_eq!(ids, ["fixed", "fit", "b", "q"]);
        assert_eq!(
            out.facts[0].kind,
            FactsKind::Text(TextFacts { size_pt: 10.0 })
        );
        let FactsKind::Text(fit) = &out.facts[1].kind else {
            panic!("expected text facts")
        };
        assert!(fit.size_pt > 10.0 && fit.size_pt < 72.0, "{fit:?}");
        // EAN-13 with quiet zones: 113 modules; 20 mm = 141 dots.
        assert_eq!(
            out.facts[2].kind,
            FactsKind::Barcode(BarcodeFacts {
                modules: 113,
                bar_dots: 1,
                width_mm: 15.95,
                min_width_mm: 15.95,
                inverted: false,
            })
        );
        let warning = out
            .issues
            .iter()
            .find(|i| i.element_id.as_deref() == Some("b"))
            .unwrap();
        assert_eq!(warning.code, RenderIssueCode::BarcodeLowResolution);
        assert_eq!(
            warning.to_string(),
            "[render warning]: EAN-13 `b` has 1-dot bars: enlarge bounds to 31.9 mm for 2-dot bars"
        );
        let FactsKind::Qr(q) = &out.facts[3].kind else {
            panic!("expected qr facts")
        };
        assert_eq!((q.modules, q.quiet_zone, q.module_dots), (21, 4, 1));
        let json = serde_json::to_value(&out.facts[3]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "element_id": "q", "type": "qr", "modules": 21, "quiet_zone": 4,
                "module_dots": 1, "size_mm": 4.09, "inverted": false
            })
        );
    }

    #[test]
    fn codes_invert_on_dark_template_tape() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let qr = ElementKind::Qr(stripsmith_model::QrProps {
            data: "x".into(),
            module_size: stripsmith_model::ModuleSize::Fixed(2),
            ..Default::default()
        });
        let mut t = template(vec![el("q", Bounds::new(0.0, 0.0, 9.0, 9.0), qr)]);
        let material = &mut tape_mut(&mut t).common.material;
        material.color = stripsmith_model::Color::Black;
        material.text_color = stripsmith_model::Color::White;
        let out = r.render(&t, &Map::new(), &pt_p750w(), &res).unwrap();
        let FactsKind::Qr(q) = &out.facts[0].kind else {
            panic!("expected qr facts")
        };
        assert!(q.inverted);
        // 9 mm = 64 dots; 29 modules at 2 dots = 58, centred: the code
        // starts 3 dots in, after the 14-dot leading margin.
        let pin0 = pt_p750w().tape_width(12.0).unwrap().pin_offset as usize;
        assert!(out.bitmap.get(14 + 3, pin0 + 3), "quiet zone ink");
        assert!(!out.bitmap.get(14 + 2, pin0 + 3), "outside code blank");
        assert!(
            !out.bitmap.get(14 + 3 + 8, pin0 + 3 + 8),
            "dark module blank"
        );
    }

    #[test]
    fn barcode_modules_are_whole_dots() {
        let mut r = renderer();
        let kind = ElementKind::Barcode(BarcodeProps {
            symbology: Symbology::Ean8,
            data: "9638507".into(),
            show_text: false,
            ..BarcodeProps::default()
        });
        // 67 modules + 14 quiet = 81; 40 mm = 283.46 → 283 dots → module 3.
        let t = template(vec![el(
            "barcode-1",
            Bounds::new(0.0, 0.0, 40.0, 9.0),
            kind,
        )]);
        let out = r
            .render(&t, &Map::new(), &pt_p750w(), &MemoryResources::default())
            .unwrap();
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        let pin = 29 + 20;
        let lead = 14;
        let runs: Vec<usize> = {
            let mut runs = Vec::new();
            let mut prev = false;
            let mut len = 0;
            for line in lead..lead + 283 {
                let on = out.bitmap.get(line, pin);
                if on == prev {
                    len += 1;
                } else {
                    if len > 0 && line > lead {
                        runs.push(len);
                    }
                    prev = on;
                    len = 1;
                }
            }
            runs
        };
        // Every bar and space between the first and last bar is a multiple of 3.
        assert!(runs.len() > 10);
        assert!(
            runs[1..runs.len() - 1].iter().all(|r| r % 3 == 0),
            "{runs:?}"
        );
        // Centred: quiet zone 7 modules = 21 dots plus (283 - 243) / 2 = 20.
        assert!(!out.bitmap.get(lead + 40, pin));
        assert!(out.bitmap.get(lead + 41, pin));
    }

    #[test]
    fn font_catalogue_lists_embedded() {
        let mut r = renderer();
        r.load_fonts(&test_util::fixture_resources());
        let fams = r.font_families();
        assert_eq!(fams[0].family, "DejaVu Sans");
        let file = r
            .font_file_for(&FontRef {
                family: "DejaVu Sans".into(),
                weight: 400,
                italic: false,
            })
            .unwrap();
        assert_eq!(file.file_name, "DejaVuSans.ttf");
        assert_eq!(file.embedding, Embedding::Installable);
    }
}
