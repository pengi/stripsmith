//! Renders stripsmith templates to the 1-bit print raster and to colour
//! previews.
//!
//! Drawing happens at device resolution into a coverage buffer, thresholded
//! at 50 % into the [`Bitmap`] the printer takes ([`RenderTarget`]). On a
//! tape printer the buffer is the printable area (raster lines × printable
//! pins), placed into a head-wide bitmap at the tape's pin offset. On a page
//! printer it is the page in the design view, clipped to the area inside
//! the margins and turned into feed order. The preview is produced from
//! that bitmap, so preview equals print.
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
    ModelError, Orientation, Padding, PageMedia, TapeMargins, TapeMedia, TapeWidth, Template, bind,
    dots_to_mm, mm_to_dots, outside_printable_area,
};

pub use facts::{BarcodeFacts, ElementFacts, FactsKind, QrFacts, TextFacts};
pub use fonts::{Embedding, FaceInfo, FontFamilyInfo, FontFile, FontSource};
pub use issue::{RenderError, RenderIssue, RenderIssueCode};
pub use preview::{PreviewOptions, color_rgb, encode_png, preview};
pub use resources::{MemoryResources, Resources};
pub use text::FontSample;

use facts::round2;
use raster::{Coverage, DotBounds, to_bitmap, to_page_bitmap};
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

/// Printer a template renders for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RenderTarget<'a> {
    /// Tape printer: the profile gives the tape widths, head pins, length
    /// limits and resolution. Takes horizontal `brother_ptouch` tape.
    Tape(&'a DeviceProfile),
    /// Page printer printing `dpi` dots per inch on both axes. Takes
    /// `page` media.
    Page { dpi: u32 },
}

impl<'a> From<&'a DeviceProfile> for RenderTarget<'a> {
    fn from(profile: &'a DeviceProfile) -> Self {
        RenderTarget::Tape(profile)
    }
}

/// Resolution of the design axes: `x` along the tape, `y` across it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dpi {
    pub x: u32,
    pub y: u32,
}

impl Dpi {
    fn of(profile: &DeviceProfile) -> Self {
        Self {
            x: profile.dpi_x,
            y: profile.dpi_y,
        }
    }

    fn square(dpi: u32) -> Self {
        Self { x: dpi, y: dpi }
    }

    pub fn x_mm_to_dots(self, mm: f64) -> f64 {
        mm_to_dots(mm, self.x)
    }

    pub fn y_mm_to_dots(self, mm: f64) -> f64 {
        mm_to_dots(mm, self.y)
    }

    pub fn x_dots_to_mm(self, dots: f64) -> f64 {
        dots_to_mm(dots, self.x)
    }

    pub fn y_dots_to_mm(self, dots: f64) -> f64 {
        dots_to_mm(dots, self.y)
    }
}

/// Physical layout a rendered label was drawn for, per [`RenderTarget`].
#[derive(Debug, Clone, PartialEq)]
pub enum LabelGeometry {
    Tape(TapeGeometry),
    Page(PageGeometry),
}

impl LabelGeometry {
    /// Returns the tape geometry; `None` for a page.
    pub fn as_tape(&self) -> Option<&TapeGeometry> {
        match self {
            LabelGeometry::Tape(g) => Some(g),
            LabelGeometry::Page(_) => None,
        }
    }

    /// Returns the page geometry; `None` for tape.
    pub fn as_page(&self) -> Option<&PageGeometry> {
        match self {
            LabelGeometry::Page(g) => Some(g),
            LabelGeometry::Tape(_) => None,
        }
    }
}

/// Tape a label was drawn on and the head that prints it.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeGeometry {
    /// Cassette of the template's tape media.
    pub cassette: Cassette,
    /// Pin table entry of the tape size.
    pub tape_width: TapeWidth,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub head_pins: u32,
    pub margins: TapeMargins,
}

/// Page a label was drawn on, in the design view.
///
/// The bitmap holds the page in feed order, as the portrait sheet reads:
/// line 0 is its top row, the edge the printer takes first, and pin 0 its
/// left column. A vertical page feeds its top edge first, so lines are
/// design rows and pins design columns. A horizontal (landscape) page feeds
/// its left edge first: lines are design columns from the left, pins design
/// rows from the bottom, so the design lies turned 90° clockwise on the
/// sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct PageGeometry {
    /// Horizontal size in the design view, mm.
    pub width_mm: f64,
    /// Vertical size in the design view, mm.
    pub height_mm: f64,
    /// Unprintable edges in the design view, mm.
    pub margins: Padding,
    /// Direction the page feeds in the design view.
    pub orientation: Orientation,
    /// Dots per inch on both axes.
    pub dpi: u32,
}

impl PageGeometry {
    fn new(page: &PageMedia, dpi: u32) -> Self {
        Self {
            width_mm: page.width,
            height_mm: page.height,
            margins: page.margins,
            orientation: page.orientation(),
            dpi,
        }
    }

    fn dots(&self, mm: f64) -> usize {
        mm_to_dots(mm, self.dpi).round().max(0.0) as usize
    }

    /// Returns the page size in dots in the design view (width, height).
    pub fn size_dots(&self) -> (usize, usize) {
        (
            self.dots(self.width_mm).max(1),
            self.dots(self.height_mm).max(1),
        )
    }

    /// Returns the printable area inside the margins in dots in the design
    /// view: left, top, right, bottom (exclusive).
    pub fn content_dots(&self) -> (usize, usize, usize, usize) {
        let (w, h) = self.size_dots();
        let m = &self.margins;
        let x0 = self.dots(m.left).min(w);
        let y0 = self.dots(m.top).min(h);
        let x1 = self.dots(self.width_mm - m.right).clamp(x0, w);
        let y1 = self.dots(self.height_mm - m.bottom).clamp(y0, h);
        (x0, y0, x1, y1)
    }

    /// Returns the bitmap size: (pins across the feed, lines along it).
    pub fn feed_size(&self) -> (usize, usize) {
        let (w, h) = self.size_dots();
        match self.orientation {
            Orientation::Vertical => (w, h),
            Orientation::Horizontal => (h, w),
        }
    }

    /// Returns the bitmap line and pin of design dot `x`, `y`.
    pub fn to_feed(&self, x: usize, y: usize) -> (usize, usize) {
        let (_, h) = self.size_dots();
        match self.orientation {
            Orientation::Vertical => (y, x),
            Orientation::Horizontal => (x, (h - 1).saturating_sub(y)),
        }
    }
}

/// Result of [`Renderer::render`].
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedLabel {
    /// Print raster at device resolution, margins included: head-wide
    /// lines on tape, the whole page in feed order on a page printer (see
    /// [`PageGeometry`]).
    pub bitmap: Bitmap,
    /// Length along the feed in mm, margins included.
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
/// top of the printable area; on a page, from the top-left corner inside
/// the margins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ElementBounds {
    pub element_id: String,
    pub bounds: Bounds,
}

/// Bound template with its resolved layout and the label geometry derived
/// from it, shared by rendering and measuring.
struct Prepared<'a> {
    template: Template,
    sheet: Sheet<'a>,
    length_mm: f64,
    /// Resolved box of every element in the order of [`Template::walk`].
    boxes: Vec<Bounds>,
}

/// Printer-specific part of a [`Prepared`] label.
enum Sheet<'a> {
    Tape {
        profile: &'a DeviceProfile,
        tape_width: TapeWidth,
    },
    Page {
        dpi: u32,
    },
}

impl Prepared<'_> {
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

/// Returns the page of `t`, which page printers take.
fn page_media(t: &Template) -> Result<&PageMedia, RenderError> {
    t.media
        .as_page()
        .ok_or(RenderError::Media(ModelError::UnsupportedPageMedia(
            t.media.type_name(),
        )))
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
    fn prepare<'a>(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        target: RenderTarget<'a>,
        resources: &dyn Resources,
    ) -> Result<Prepared<'a>, RenderError> {
        match target {
            RenderTarget::Tape(profile) => self.prepare_tape(template, data, profile, resources),
            RenderTarget::Page { dpi } => self.prepare_page(template, data, dpi, resources),
        }
    }

    fn prepare_tape<'a>(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        profile: &'a DeviceProfile,
        resources: &dyn Resources,
    ) -> Result<Prepared<'a>, RenderError> {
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
        let boxes = resolve::resolve(
            &t,
            Dpi::of(profile),
            None,
            tape.printable.size,
            &mut self.fonts,
        );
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
            sheet: Sheet::Tape {
                profile,
                tape_width,
            },
            length_mm,
            boxes,
        })
    }

    fn prepare_page(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        dpi: u32,
        resources: &dyn Resources,
    ) -> Result<Prepared<'static>, RenderError> {
        if dpi == 0 {
            return Err(RenderError::InvalidResolution { dpi });
        }
        let page = page_media(template)?;
        let inner = [Axis::X, Axis::Y].map(|axis| page.inner(axis));
        if !inner.iter().all(|v| v.is_finite() && *v > 0.0) {
            return Err(RenderError::InvalidPageSize {
                width_mm: page.width,
                height_mm: page.height,
            });
        }
        let t = bind(template, data)?.template;
        self.fonts.sync(resources);
        let boxes = resolve::resolve(
            &t,
            Dpi::square(dpi),
            Some(inner[0]),
            inner[1],
            &mut self.fonts,
        );
        Ok(Prepared {
            template: t,
            sheet: Sheet::Page { dpi },
            length_mm: page.outer(page.orientation().feed_axis()),
            boxes,
        })
    }

    /// Binds each row of `rows` into the template and returns the label
    /// length and resolved element boxes [`Renderer::render`] would use,
    /// without drawing. Fails per row where `render` fails. A page's length
    /// is its size along the feed.
    pub fn measure_labels<'a>(
        &mut self,
        template: &Template,
        rows: &[Map<String, Value>],
        target: impl Into<RenderTarget<'a>>,
        resources: &dyn Resources,
    ) -> Vec<Result<MeasuredLabel, RenderError>> {
        let target = target.into();
        rows.iter()
            .map(|row| {
                let p = self.prepare(template, row, target, resources)?;
                Ok(MeasuredLabel {
                    length: p.length_mm,
                    bounds: p.element_bounds().collect(),
                })
            })
            .collect()
    }

    /// Binds `data` into the template's placeholders, lays out the tree
    /// and renders the label for `target`. Problems with single elements
    /// become issues; only media, binding and geometry failures are
    /// errors. Tape media need a tape target, page media a page target.
    pub fn render<'a>(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        target: impl Into<RenderTarget<'a>>,
        resources: &dyn Resources,
    ) -> Result<RenderedLabel, RenderError> {
        let prepared = self.prepare(template, data, target.into(), resources)?;
        match &prepared.sheet {
            Sheet::Tape {
                profile,
                tape_width,
            } => self.render_tape(template, &prepared, profile, tape_width, resources),
            Sheet::Page { dpi } => self.render_page(template, &prepared, *dpi, resources),
        }
    }

    fn render_tape(
        &mut self,
        template: &Template,
        prepared: &Prepared<'_>,
        profile: &DeviceProfile,
        tape_width: &TapeWidth,
        resources: &dyn Resources,
    ) -> Result<RenderedLabel, RenderError> {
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
        check_outside(prepared, printable_h, content_len, &mut issues);

        let mut canvas = Coverage::new(length_dots, tape_width.pin_count as usize);
        // From the template's media, not the loaded tape, so preview and
        // print stay identical.
        let inverted_codes = preview::inverts_codes(&cassette.material);
        let facts = self.draw_all(
            template,
            prepared,
            (tape.margins.leading, 0.0),
            Dpi::of(profile),
            inverted_codes,
            resources,
            &mut canvas,
            &mut issues,
        );
        Ok(RenderedLabel {
            bitmap: to_bitmap(&canvas, tape_width, profile.head_pins as usize),
            length_mm,
            length_dots,
            geometry: LabelGeometry::Tape(TapeGeometry {
                cassette,
                tape_width: tape_width.clone(),
                dpi_x: profile.dpi_x,
                dpi_y: profile.dpi_y,
                head_pins: profile.head_pins,
                margins: tape.margins,
            }),
            issues,
            facts,
            bounds: finite_bounds(prepared),
        })
    }

    fn render_page(
        &mut self,
        template: &Template,
        prepared: &Prepared<'_>,
        dpi: u32,
        resources: &dyn Resources,
    ) -> Result<RenderedLabel, RenderError> {
        let page = page_media(&prepared.template)?;
        let geometry = PageGeometry::new(page, dpi);
        let mut issues = Vec::new();
        check_outside(
            prepared,
            Some(page.inner(Axis::Y)),
            Some(page.inner(Axis::X)),
            &mut issues,
        );
        let (w, h) = geometry.size_dots();
        let mut canvas = Coverage::new(w, h);
        let inverted_codes = preview::inverts_codes(PageMedia::material());
        let facts = self.draw_all(
            template,
            prepared,
            (page.margins.left, page.margins.top),
            Dpi::square(dpi),
            inverted_codes,
            resources,
            &mut canvas,
            &mut issues,
        );
        let bitmap = to_page_bitmap(&canvas, &geometry);
        Ok(RenderedLabel {
            length_mm: prepared.length_mm,
            length_dots: bitmap.length(),
            bitmap,
            geometry: LabelGeometry::Page(geometry),
            issues,
            facts,
            bounds: finite_bounds(prepared),
        })
    }

    /// Draws every element of the prepared template onto `canvas`, the
    /// label origin `origin` mm (along, across) from the canvas corner, and
    /// returns the element facts.
    #[allow(clippy::too_many_arguments)]
    fn draw_all(
        &mut self,
        source: &Template,
        prepared: &Prepared<'_>,
        origin: (f64, f64),
        dpi: Dpi,
        inverted_codes: bool,
        resources: &dyn Resources,
        canvas: &mut Coverage,
        issues: &mut Vec<RenderIssue>,
    ) -> Vec<ElementFacts> {
        let scale = Scale {
            dots_per_mm: f64::from(dpi.y) / 25.4,
            px_per_pt: f64::from(dpi.y) / 72.0,
        };
        let mut facts = Vec::new();
        // Binding keeps the element tree, so the walks of the bound and the
        // source template visit the same elements in the same order.
        let t = &prepared.template;
        for ((node, src), b) in t.walk().zip(source.walk()).zip(&prepared.boxes) {
            let mut out = Drawn {
                issues: &mut *issues,
                facts: &mut facts,
            };
            self.draw_element(
                node.element,
                b,
                src.element,
                origin,
                dpi,
                &scale,
                inverted_codes,
                resources,
                canvas,
                &mut out,
            );
        }
        facts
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
        origin: (f64, f64),
        dpi: Dpi,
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
            dpi.x_mm_to_dots(origin.0 + f.x),
            dpi.y_mm_to_dots(origin.1 + f.y),
            dpi.x_mm_to_dots(origin.0 + f.right()),
            dpi.y_mm_to_dots(origin.1 + f.bottom()),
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

/// Reports resolved boxes that leave the printable area: `printable_h`
/// across, `content_len` along.
fn check_outside(
    prepared: &Prepared<'_>,
    printable_h: Option<f64>,
    content_len: Option<f64>,
    issues: &mut Vec<RenderIssue>,
) {
    for (n, b) in prepared.template.walk().zip(&prepared.boxes) {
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
}

/// Returns the resolved boxes with finite coordinates.
fn finite_bounds(prepared: &Prepared<'_>) -> Vec<ElementBounds> {
    prepared
        .element_bounds()
        .filter(|b| {
            let f = b.bounds;
            [f.x, f.y, f.width, f.height].iter().all(|v| v.is_finite())
        })
        .collect()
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

    fn a4_page(elements: Vec<FreeChild>) -> Template {
        let a4 = stripsmith_model::PageSize::from_pwg("iso_a4_210x297mm").unwrap();
        let mut t = Template::new("page", Media::page(a4));
        t.elements = elements;
        t
    }

    fn filled(id: &str, b: Bounds) -> FreeChild {
        el(
            id,
            b,
            ElementKind::Frame(FrameProps {
                fill: true,
                ..FrameProps::default()
            }),
        )
    }

    /// Returns the inked (line, pin) dots of a bitmap.
    fn ink(b: &Bitmap) -> Vec<(usize, usize)> {
        (0..b.length())
            .flat_map(|line| (0..b.width()).map(move |pin| (line, pin)))
            .filter(|&(line, pin)| b.get(line, pin))
            .collect()
    }

    /// A4 at 300 dpi is 2480 × 3508 dots in feed order, ink only inside the
    /// 5 mm (59 dot) margins, element boxes relative to the content area.
    #[test]
    fn page_renders_whole_page_in_feed_order() {
        let mut r = renderer();
        let res = test_util::fixture_resources();
        let text = ElementKind::Text(stripsmith_model::TextProps {
            content: "Hello".into(),
            size: FontSize::Fixed(24.0),
            ..Default::default()
        });
        let qr = ElementKind::Qr(stripsmith_model::QrProps {
            data: "page".into(),
            ..Default::default()
        });
        let t = a4_page(vec![
            el("text", Bounds::new(0.0, 0.0, 60.0, 12.0), text),
            el("qr", Bounds::new(150.0, 237.0, 50.0, 50.0), qr),
        ]);
        let out = r
            .render(&t, &Map::new(), RenderTarget::Page { dpi: 300 }, &res)
            .unwrap();
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        assert_eq!((out.bitmap.width(), out.bitmap.length()), (2480, 3508));
        assert_eq!((out.length_mm, out.length_dots), (297.0, 3508));
        let g = out.geometry.as_page().unwrap();
        assert_eq!((g.dpi, g.orientation), (300, Orientation::Vertical));
        assert_eq!(g.content_dots(), (59, 59, 2421, 3449));
        assert_eq!(
            out.bounds_of("qr"),
            Some(Bounds::new(150.0, 237.0, 50.0, 50.0))
        );
        let dots = ink(&out.bitmap);
        assert!(!dots.is_empty());
        assert!(
            dots.iter()
                .all(|&(line, pin)| (59..3449).contains(&line) && (59..2421).contains(&pin)),
            "ink in margins"
        );
        // Text at the top-left of the content area, the QR code at its
        // bottom-right corner.
        assert!(
            dots.iter()
                .any(|&(line, pin)| line < 59 + 142 && pin < 59 + 709)
        );
        assert!(
            dots.iter()
                .any(|&(line, pin)| line > 3449 - 591 && pin > 2421 - 591)
        );

        let m = r.measure_labels(&t, &[Map::new()], RenderTarget::Page { dpi: 300 }, &res);
        let m = m[0].as_ref().unwrap();
        assert_eq!(m.length, 297.0);
        assert_eq!(m.bounds_of("qr"), out.bounds_of("qr"));
    }

    /// Content past the margins clips and is reported like tape's
    /// printable band.
    #[test]
    fn page_clips_to_margins() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let row = FrameProps {
            arrangement: Arrangement::Auto {
                layout: stripsmith_model::AutoLayout::default(),
                children: vec![stripsmith_model::AutoChild {
                    size: Size::<stripsmith_model::SizeRule>::fixed(250.0, 10.0),
                    node: Node::new(
                        "wide",
                        ElementKind::Frame(FrameProps {
                            fill: true,
                            ..FrameProps::default()
                        }),
                    ),
                }],
            },
            ..FrameProps::default()
        };
        let t = a4_page(vec![FreeChild {
            position: Point::new(0.0, 0.0),
            size: Size::<stripsmith_model::FreeRule>::both(stripsmith_model::FreeRule::hug()),
            node: Node::new("row", ElementKind::Frame(row)),
        }]);
        let out = r
            .render(&t, &Map::new(), RenderTarget::Page { dpi: 300 }, &res)
            .unwrap();
        let outside: Vec<_> = out
            .issues
            .iter()
            .filter(|i| i.code == RenderIssueCode::OutsidePrintableArea)
            .collect();
        assert!(!outside.is_empty(), "{:?}", out.issues);
        let dots = ink(&out.bitmap);
        assert!(dots.iter().any(|&(_, pin)| pin == 2420));
        assert!(dots.iter().all(|&(_, pin)| pin < 2421));
    }

    /// A landscape page feeds its left edge first: the design lies turned
    /// 90° clockwise on the portrait sheet.
    #[test]
    fn landscape_page_turns_into_portrait_feed() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let media = PageMedia::new(297.0, 210.0, Padding::uniform(5.0), 300);
        let mut t = Template::new("landscape", Media::Page(media));
        // 5 mm square at the top-left corner of the content area.
        t.elements = vec![filled("corner", Bounds::new(0.0, 0.0, 5.0, 5.0))];
        let out = r
            .render(&t, &Map::new(), RenderTarget::Page { dpi: 300 }, &res)
            .unwrap();
        assert_eq!((out.bitmap.width(), out.bitmap.length()), (2480, 3508));
        assert_eq!(out.length_mm, 297.0);
        // Design x 59..118, y 59..118: lines 59..118, pins from the right.
        let dots = ink(&out.bitmap);
        let lines = dots.iter().map(|d| d.0);
        let pins = dots.iter().map(|d| d.1);
        assert_eq!((lines.clone().min(), lines.max()), (Some(59), Some(117)));
        assert_eq!(
            (pins.clone().min(), pins.max()),
            (Some(2479 - 117), Some(2479 - 59))
        );

        // The preview shows the design view again.
        let img = out.preview(&PreviewOptions {
            scale: 0.5,
            ..PreviewOptions::default()
        });
        assert_eq!(img.dimensions(), (1754, 1240));
        let ink_px = image::Rgba([24, 24, 24, 255]);
        assert_eq!(*img.get_pixel(44, 44), ink_px);
        assert_eq!(
            *img.get_pixel(1754 - 44, 44),
            image::Rgba([255, 255, 255, 255])
        );
    }

    #[test]
    fn media_and_target_must_match() {
        let mut r = renderer();
        let res = MemoryResources::default();
        let page = RenderTarget::Page { dpi: 300 };
        let err = r
            .render(&template(vec![]), &Map::new(), page, &res)
            .unwrap_err();
        assert!(matches!(err, RenderError::Media(_)));
        assert_eq!(
            err.to_string(),
            "[media error]: Unsupported media `tape` for page printer, expected `page`"
        );
        let err = r
            .render(&a4_page(vec![]), &Map::new(), &pt_p750w(), &res)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "[media error]: Unsupported media `page`, expected `tape`"
        );
        let mut t = a4_page(vec![]);
        t.media =
            serde_json::from_value(serde_json::json!({"type": "label", "width": 50, "height": 30}))
                .unwrap();
        let m = r.measure_labels(&t, &[Map::new()], page, &res);
        assert_eq!(
            m[0].as_ref().unwrap_err().to_string(),
            "[media error]: Unsupported media `label` for page printer, expected `page`"
        );
        let err = r
            .render(
                &a4_page(vec![]),
                &Map::new(),
                RenderTarget::Page { dpi: 0 },
                &res,
            )
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "[render error]: Invalid resolution 0 dpi, expected positive"
        );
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
