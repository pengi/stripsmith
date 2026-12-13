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
//! Before the length is computed and anything is drawn, hug, fill and auto
//! layout resolve per data row: text with a point size and QR codes with a
//! fixed module size are measured as they draw, and the resulting bounds
//! replace the stored ones. [`Renderer::measure_labels`] runs the same
//! steps without drawing.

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
    Bitmap, Bounds, DeviceProfile, Element, ElementKind, FontRef, FontSize, TapeSpec, TapeWidth,
    Template, bind, outside_printable_area,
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
    pub tape: TapeSpec,
    /// Pin table entry of the tape width.
    pub tape_width: TapeWidth,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub head_pins: u32,
    pub leading_mm: f64,
    pub trailing_mm: f64,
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
    /// Resolved bounds of all elements with finite bounds, in z-order,
    /// for preview overlays; elements that draw nothing have one too.
    pub bounds: Vec<BoundsDots>,
}

/// Element bounds in dots, unrounded: `x` in raster lines from the start of
/// the label (leading margin included), `y` in pins from the top of the
/// printable area.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundsDots {
    pub element_id: String,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

/// Result of [`Renderer::measure_labels`] for one data row: the label as
/// [`Renderer::render`] lays it out, without drawing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MeasuredLabel {
    /// Total length, margins included; equals [`RenderedLabel::length_mm`].
    pub length_mm: f64,
    /// Resolved bounds of all elements, depth-first in draw order.
    pub bounds: Vec<ElementBounds>,
}

/// Resolved bounds of an element in mm, in the coordinates of
/// [`stripsmith_model::Node::absolute`]: `x` along the tape from the end of
/// the leading margin, `y` across the tape from the top of the printable
/// area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ElementBounds {
    pub element_id: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Bound template with resolved layout and the label geometry derived
/// from it, shared by rendering and measuring.
struct Prepared {
    template: Template,
    tape_width: TapeWidth,
    length_mm: f64,
    /// Layout resolution ran, so bounds differ from the stored ones.
    laid_out: bool,
}

impl RenderedLabel {
    /// Returns the colour preview; see [`preview`].
    pub fn preview(&self, opts: &PreviewOptions) -> image::RgbaImage {
        preview(self, opts)
    }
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

    /// Binds `data`, resolves the layout and computes the label length.
    fn prepare(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        profile: &DeviceProfile,
        resources: &dyn Resources,
    ) -> Result<Prepared, RenderError> {
        let mut t = bind(template, data)?.template;
        // Heat-shrink tubes and flat tape of the same nominal width differ in
        // geometry (e.g. HS 3:1 9.0 mm vs TZe 9 mm), so look up by family.
        let tape_width = profile.tape_for(&t.tape).cloned().ok_or_else(|| {
            RenderError::UnsupportedTapeWidth {
                width_mm: t.tape.width_mm,
                device: profile.id.clone(),
            }
        })?;
        self.fonts.sync(resources);
        let laid_out = resolve::needs_layout(&t);
        if laid_out {
            let height_mm = profile.y_dots_to_mm(f64::from(tape_width.pin_count));
            resolve::resolve(&mut t, profile, height_mm, &mut self.fonts);
        }
        let length_mm = t.label_length_mm();
        if !(length_mm.is_finite() && length_mm > 0.0) {
            return Err(RenderError::InvalidLength { length_mm });
        }
        let max_mm = profile.max_length_for(&t.tape);
        if length_mm > max_mm {
            return Err(RenderError::LengthTooLong { length_mm, max_mm });
        }
        Ok(Prepared {
            template: t,
            tape_width,
            length_mm,
            laid_out,
        })
    }

    /// Binds each row of `rows` into the template and returns the label
    /// length and resolved element bounds [`Renderer::render`] would use,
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
                let bounds = p
                    .template
                    .walk()
                    .map(|n| ElementBounds {
                        element_id: n.element.id.clone(),
                        x: n.absolute.x,
                        y: n.absolute.y,
                        w: n.absolute.w,
                        h: n.absolute.h,
                    })
                    .collect();
                Ok(MeasuredLabel {
                    length_mm: p.length_mm,
                    bounds,
                })
            })
            .collect()
    }

    /// Binds `data` into the template's placeholders, resolves the layout
    /// and renders the label for `profile`. Problems with single elements
    /// become issues; only binding and geometry failures are errors.
    pub fn render(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        profile: &DeviceProfile,
        resources: &dyn Resources,
    ) -> Result<RenderedLabel, RenderError> {
        let Prepared {
            template: t,
            tape_width,
            length_mm,
            laid_out,
        } = self.prepare(template, data, profile, resources)?;
        let t = &t;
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

        if laid_out {
            // Without layout the stored bounds are the resolved bounds, which
            // validation checks.
            let printable_h = profile.printable_height_for(&t.tape);
            let content_len = t.fixed_content_length_mm();
            for n in t.walk() {
                if let Some(message) =
                    outside_printable_area(&n.element.id, &n.absolute, printable_h, content_len)
                {
                    issues.push(RenderIssue::new(
                        RenderIssueCode::OutsidePrintableArea,
                        Some(&n.element.id),
                        message,
                    ));
                }
            }
        }

        let mut canvas = Coverage::new(length_dots, tape_width.pin_count as usize);
        let scale = Scale {
            dots_per_mm: f64::from(profile.dpi_y) / 25.4,
            px_per_pt: f64::from(profile.dpi_y) / 72.0,
        };
        let mut facts = Vec::new();
        let bounds = t
            .walk()
            .filter_map(|n| {
                let f = &n.absolute;
                let leading = t.margins.leading_mm;
                let d = BoundsDots {
                    element_id: n.element.id.clone(),
                    x0: profile.x_mm_to_dots(leading + f.x),
                    y0: profile.y_mm_to_dots(f.y),
                    x1: profile.x_mm_to_dots(leading + f.right()),
                    y1: profile.y_mm_to_dots(f.bottom()),
                };
                [d.x0, d.y0, d.x1, d.y1]
                    .iter()
                    .all(|v| v.is_finite())
                    .then_some(d)
            })
            .collect();
        // Binding keeps the element tree, so the walks of the bound and the
        // source template visit the same elements in the same order.
        for (node, source) in t.walk().zip(template.walk()) {
            let mut out = Drawn {
                issues: &mut issues,
                facts: &mut facts,
            };
            self.draw_element(
                node.element,
                &node.absolute,
                source.element,
                t.margins.leading_mm,
                profile,
                &scale,
                resources,
                &mut canvas,
                &mut out,
            );
        }
        Ok(RenderedLabel {
            bitmap: to_bitmap(&canvas, &tape_width, profile.head_pins as usize),
            length_mm,
            length_dots,
            geometry: LabelGeometry {
                tape: t.tape.clone(),
                tape_width,
                dpi_x: profile.dpi_x,
                dpi_y: profile.dpi_y,
                head_pins: profile.head_pins,
                leading_mm: t.margins.leading_mm,
                trailing_mm: t.margins.trailing_mm,
            },
            issues,
            facts,
            bounds,
        })
    }

    /// Draws one bound element at `f`, its bounds in label coordinates;
    /// `source` is the element before binding. A frame draws only its own
    /// stroke and fill; its children are drawn as elements of their own.
    #[allow(clippy::too_many_arguments)]
    fn draw_element(
        &mut self,
        element: &Element,
        f: &Bounds,
        source: &Element,
        leading_mm: f64,
        profile: &DeviceProfile,
        scale: &Scale,
        resources: &dyn Resources,
        canvas: &mut Coverage,
        out: &mut Drawn<'_>,
    ) {
        if let ElementKind::Frame(g) = &element.kind
            && !g.fill
            && g.stroke_mm <= 0.0
        {
            // Invisible: nothing to draw, so no size limit applies either.
            return;
        }
        let issues = &mut *out.issues;
        let id = element.id.as_str();
        let edges = [
            profile.x_mm_to_dots(leading_mm + f.x),
            profile.y_mm_to_dots(f.y),
            profile.x_mm_to_dots(leading_mm + f.right()),
            profile.y_mm_to_dots(f.bottom()),
        ];
        if !edges.iter().all(|v| v.is_finite()) {
            // Validation reports non-finite bounds.
            return;
        }
        let bounds = DotBounds {
            x0: edges[0].round() as i64,
            y0: edges[1].round() as i64,
            x1: edges[2].round() as i64,
            y1: edges[3].round() as i64,
            rotation: f.rotation,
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
        match &element.kind {
            ElementKind::Text(p) => {
                let spec = TextSpec {
                    element: id,
                    content: &p.content,
                    font: &p.font,
                    size: match p.size {
                        FontSize::Points { pt } => SizeRule::Fixed(pt),
                        FontSize::FitFrame { max_pt } => SizeRule::Fit(max_pt),
                    },
                    align_h: p.align_h,
                    align_v: p.align_v,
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
            ElementKind::Qr(p) => match barcode::draw_qr(&mut cov, p, scale.dots_per_mm, id) {
                Ok((note, facts)) => {
                    note.into_iter().for_each(|n| push(issues, n));
                    fact(FactsKind::Qr(facts));
                }
                Err((note, facts)) => {
                    push(issues, note);
                    facts.into_iter().for_each(|f| fact(FactsKind::Qr(f)));
                    shapes::draw_cross(&mut cov);
                }
            },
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
                        missing_asset_message(&p.asset, &source.kind, id),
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
        BarcodeProps, Bounds, FrameProps, ImageProps, LabelLength, Margins, Symbology, pt_p750w,
    };

    fn renderer() -> Renderer {
        Renderer::new(RendererOptions {
            system_fonts: false,
        })
    }

    fn template(elements: Vec<Element>) -> Template {
        let mut t = Template::new("t", TapeSpec::default());
        t.elements = elements;
        t
    }

    fn el(id: &str, bounds: Bounds, kind: ElementKind) -> Element {
        Element::new(id, bounds, kind)
    }

    #[test]
    fn label_length_fixed_and_auto() {
        let p = pt_p750w();
        let res = test_util::fixture_resources();
        let mut r = renderer();
        let mut t = template(vec![]);
        t.length = LabelLength::Fixed { mm: 25.4 };
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert_eq!(out.length_dots, 180);
        assert_eq!(out.bitmap.length(), 180);
        assert_eq!(out.bitmap.width(), 128);

        let rect = ElementKind::Frame(FrameProps::rectangle());
        let mut t = template(vec![el("rect-1", Bounds::new(0.0, 0.0, 21.4, 5.0), rect)]);
        t.margins = Margins {
            leading_mm: 2.0,
            trailing_mm: 2.0,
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
        let mut group = el(
            "group-1",
            Bounds::new(10.0, 1.0, 10.0, 6.0),
            ElementKind::Frame(stripsmith_model::FrameProps {
                stroke_mm: 0.3,
                ..Default::default()
            }),
        );
        group.children.push(child);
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
        assert!((out.bounds[1].x0 - p.x_mm_to_dots(14.0)).abs() < 1e-9);
        assert!(out.facts.is_empty());
        assert!(out.issues.is_empty(), "{:?}", out.issues);
    }

    #[test]
    fn unsupported_width_and_bad_length_are_errors() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let mut t = template(vec![]);
        t.tape.width_mm = 13.0;
        let err = r.render(&t, &Map::new(), &pt_p750w(), &res).unwrap_err();
        assert_eq!(
            err.to_string(),
            "[render error]: Unsupported tape width 13 mm for device `brother-pt-p750w`"
        );
        let mut t = template(vec![]);
        t.length = LabelLength::Fixed { mm: 0.0 };
        assert!(matches!(
            r.render(&t, &Map::new(), &pt_p750w(), &res),
            Err(RenderError::InvalidLength { .. })
        ));
    }

    #[test]
    fn invalid_barcode_data_gives_issue_and_cross() {
        let mut r = renderer();
        let kind = ElementKind::Barcode(BarcodeProps {
            symbology: Symbology::Ean13,
            data: "ABC".into(),
            show_text: true,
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
        field.required = false;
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
        });
        let qr = ElementKind::Qr(stripsmith_model::QrProps {
            data: "x".into(),
            ..Default::default()
        });
        let t = template(vec![
            el(
                "fixed",
                Bounds::new(0.0, 0.0, 20.0, 8.0),
                text(FontSize::Points { pt: 10.0 }),
            ),
            el(
                "fit",
                Bounds::new(0.0, 0.0, 20.0, 8.0),
                text(FontSize::FitFrame { max_pt: 72.0 }),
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
                "module_dots": 1, "size_mm": 4.09
            })
        );
    }

    #[test]
    fn barcode_modules_are_whole_dots() {
        let mut r = renderer();
        let kind = ElementKind::Barcode(BarcodeProps {
            symbology: Symbology::Ean8,
            data: "9638507".into(),
            show_text: false,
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
