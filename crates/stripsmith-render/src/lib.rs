//! Renders stripsmith templates to the 1-bit print raster and to colour
//! previews.
//!
//! Rendering builds a [`Scene`] first: every drawn element becomes a group
//! of glyphs, paths, module rectangles and images on the printer's dot grid
//! ([`Renderer::scene`]). The [`Rasterizer`] draws the scene at device
//! resolution into a coverage buffer, thresholded at 50 % into the
//! [`Bitmap`] the printer takes ([`RenderTarget`]). On a tape printer the
//! buffer is the printable area (raster lines × printable pins), placed
//! into a head-wide bitmap at the tape's pin offset. On a page printer it
//! is the page in the design view, clipped to the area inside the margins
//! and turned into feed order. The preview is produced from that bitmap,
//! so preview equals print. The rasterizer also draws a scene at other
//! scales and in windows, for screen display.
//!
//! On label sheet media the design is one label, which renders as a small
//! page. [`SheetLayout`] places labels on sheets, and [`ScenePage`] draws a
//! sheet as a bitmap, a PDF page or a preview.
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
pub mod scene;
mod shapes;
mod sheet;
mod text;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use stripsmith_model::{
    Axis, Bitmap, BoundTemplate, Bounds, Cassette, DeviceProfile, FontRef, LabelSheetMedia, Media,
    ModelError, Orientation, Padding, PageMedia, PaperSpec, TapeMargins, TapeMedia, TapeWidth,
    Template, bind, dots_to_mm, mm_to_dots, outside_printable_area,
};

pub use facts::{BarcodeFacts, ElementFacts, FactsKind, QrFacts, TextFacts};
pub use fonts::{Embedding, FaceInfo, FontFamilyInfo, FontFile, FontSource};
pub use issue::{RenderError, RenderIssue, RenderIssueCode};
pub use preview::{Overlays, PreviewMode, PreviewOptions, color_rgb, encode_png, preview};
pub use resources::{MemoryResources, Resources};
pub use scene::{
    DotPoint, GroupContent, LabelScene, PixelRect, RasterMode, RasterScale, Rasterizer, Scene,
    ScenePage, pdf,
};
pub use sheet::{
    ComposedSheet, FillFromStart, PlacedLabel, SheetAllocator, SheetCell, SheetLayout,
    allocate_cells,
};
pub use text::FontSample;

use text::draw_sample;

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
    /// `page` media, and `label_sheet` media for one label of the sheet.
    Page { dpi: u32 },
}

impl<'a> From<&'a DeviceProfile> for RenderTarget<'a> {
    fn from(profile: &'a DeviceProfile) -> Self {
        RenderTarget::Tape(profile)
    }
}

/// Resolution of the design axes in dots per inch: `x` along the tape,
/// `y` across it; equal on a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dpi {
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

    /// Returns `mm` along `x` in dots.
    pub fn x_mm_to_dots(self, mm: f64) -> f64 {
        mm_to_dots(mm, self.x)
    }

    /// Returns `mm` along `y` in dots.
    pub fn y_mm_to_dots(self, mm: f64) -> f64 {
        mm_to_dots(mm, self.y)
    }

    /// Returns `dots` along `x` in mm.
    pub fn x_dots_to_mm(self, dots: f64) -> f64 {
        dots_to_mm(dots, self.x)
    }

    /// Returns `dots` along `y` in mm.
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

/// Share of a dot that counts as rounding noise when mm turn into dots on a
/// label sheet: sizes and corners that are exact in mm, such as half an
/// inch, miss whole and half dots by the error of `f64`.
const DOT_NOISE: f64 = 1e-6;

/// What a [`PageGeometry`] covers; decides how its size in mm becomes whole
/// dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageArea {
    /// Whole page: rounds to the nearest dot.
    Page,
    /// One label of a label sheet: rounds down, at least one dot. Corners of
    /// the labels round to the nearest dot each on its own
    /// ([`SheetLayout::corner`]), so two of them may lie one dot closer than
    /// the rounded distance, never closer than the distance rounded down.
    /// Labels of this size neither overlap nor leave the sheet, and all have
    /// the same size.
    SheetLabel,
}

/// Page a label was drawn on, in the design view: the whole page, or one
/// label of a label sheet with its label margins and the orientation of the
/// sheet.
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
    pub area: PageArea,
}

impl PageGeometry {
    /// Returns the geometry of a whole page of `media`.
    fn page(media: &PageMedia, dpi: u32) -> Self {
        Self {
            width_mm: media.paper.width,
            height_mm: media.paper.height,
            margins: media.margins,
            orientation: media.paper.orientation(),
            dpi,
            area: PageArea::Page,
        }
    }

    /// Returns the geometry of one label of `media`.
    fn sheet_label(media: &LabelSheetMedia, dpi: u32) -> Self {
        Self {
            width_mm: media.label_size(Axis::X),
            height_mm: media.label_size(Axis::Y),
            margins: media.label_margins,
            orientation: media.paper.orientation(),
            dpi,
            area: PageArea::SheetLabel,
        }
    }

    /// Returns the geometry a page printer draws a design on `media` with.
    fn of_media(media: &Media, dpi: u32) -> Result<Self, RenderError> {
        match media {
            Media::Page(p) => Self::page(p, dpi),
            Media::LabelSheet(s) => Self::sheet_label(s, dpi),
            Media::Tape(_) | Media::Label(_) => {
                return Err(RenderError::Media(ModelError::UnsupportedPageMedia(
                    media.type_name(),
                )));
            }
        }
        .checked()
    }

    /// Fails for a resolution of 0 and without an area inside the margins.
    fn checked(self) -> Result<Self, RenderError> {
        if self.dpi == 0 {
            return Err(RenderError::InvalidResolution { dpi: self.dpi });
        }
        let positive = |axis| {
            let v = self.inner(axis);
            v.is_finite() && v > 0.0
        };
        if positive(Axis::X) && positive(Axis::Y) {
            return Ok(self);
        }
        let (width_mm, height_mm) = (self.width_mm, self.height_mm);
        Err(match self.area {
            PageArea::Page => RenderError::InvalidPageSize {
                width_mm,
                height_mm,
            },
            PageArea::SheetLabel => RenderError::InvalidLabelSize {
                width_mm,
                height_mm,
            },
        })
    }

    fn outer(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.width_mm,
            Axis::Y => self.height_mm,
        }
    }

    /// Returns the size inside the margins on `axis` in mm.
    fn inner(&self, axis: Axis) -> f64 {
        self.outer(axis) - self.margins.across(axis)
    }

    fn dots(&self, mm: f64) -> usize {
        mm_to_dots(mm, self.dpi).round().max(0.0) as usize
    }

    /// Returns the page size in dots in the design view (width, height),
    /// rounded as [`PageArea`] says.
    pub fn size_dots(&self) -> (usize, usize) {
        let size = |mm: f64| match self.area {
            PageArea::Page => self.dots(mm).max(1),
            PageArea::SheetLabel => {
                ((mm_to_dots(mm, self.dpi) + DOT_NOISE).floor() as usize).max(1)
            }
        };
        (size(self.width_mm), size(self.height_mm))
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
    /// Required fields the row has no value for, in field order; length and
    /// boxes then hold for their stand-ins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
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
    /// Required fields without a value, see [`BoundTemplate::missing`].
    missing: Vec<String>,
    /// Missing fields per element id, see [`BoundTemplate::incomplete`].
    incomplete: BTreeMap<String, Vec<String>>,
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
    Page(PageGeometry),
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

/// Template renderer. Holds the font database and glyph cache; create one
/// and reuse it, since loading system fonts takes time.
pub struct Renderer {
    fonts: fonts::FontStore,
    rasterizer: Rasterizer,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer").finish_non_exhaustive()
    }
}

impl Renderer {
    /// Returns a renderer; with `system_fonts` it scans installed fonts.
    pub fn new(options: RendererOptions) -> Self {
        Self {
            fonts: fonts::FontStore::new(options.system_fonts),
            rasterizer: Rasterizer::new(),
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
        let BoundTemplate {
            template: t,
            missing,
            incomplete,
            ..
        } = bind(template, data)?;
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
            missing,
            incomplete,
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
        let geometry = PageGeometry::of_media(&template.media, dpi)?;
        let BoundTemplate {
            template: t,
            missing,
            incomplete,
            ..
        } = bind(template, data)?;
        self.fonts.sync(resources);
        let boxes = resolve::resolve(
            &t,
            Dpi::square(dpi),
            Some(geometry.inner(Axis::X)),
            geometry.inner(Axis::Y),
            &mut self.fonts,
        );
        Ok(Prepared {
            template: t,
            missing,
            incomplete,
            length_mm: geometry.outer(geometry.orientation.feed_axis()),
            sheet: Sheet::Page(geometry),
            boxes,
        })
    }

    /// Binds each row of `rows` into the template and returns the label
    /// length and resolved element boxes [`Renderer::render`] would use,
    /// without drawing. Fails per row where [`Renderer::scene`] fails. The
    /// length of a page, or of one label of a sheet, is its size along the
    /// feed.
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
                    missing: p.missing,
                })
            })
            .collect()
    }

    /// Binds `data` into the template's placeholders, lays out the tree
    /// and renders the label as printed on `target`. Problems with single
    /// elements become issues; media, binding and geometry failures are
    /// errors, and so is a missing required value an element shows
    /// ([`RenderError::MissingValue`]): [`Renderer::scene`] builds that
    /// label for previews. Tape media need a tape target, page and label
    /// sheet media a page target.
    pub fn render<'a>(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        target: impl Into<RenderTarget<'a>>,
        resources: &dyn Resources,
    ) -> Result<RenderedLabel, RenderError> {
        let label = self.scene(template, data, target, resources)?;
        self.rasterize(label)
    }

    /// Rasterizes the print bitmap of `label`, the second half of
    /// [`Renderer::render`]: callers check the issues of all labels first.
    pub fn rasterize(&mut self, label: LabelScene) -> Result<RenderedLabel, RenderError> {
        label.into_rendered(&mut self.rasterizer)
    }

    /// Binds `data`, lays out the tree and builds the label's [`Scene`] for
    /// `target`, with the issues, facts and bounds [`Renderer::render`]
    /// reports. A missing required value gives
    /// [`RenderIssueCode::MissingValue`] issues and stand-ins; `render`'s
    /// other errors fail here too.
    pub fn scene<'a>(
        &mut self,
        template: &Template,
        data: &Map<String, Value>,
        target: impl Into<RenderTarget<'a>>,
        resources: &dyn Resources,
    ) -> Result<LabelScene, RenderError> {
        let prepared = self.prepare(template, data, target.into(), resources)?;
        match &prepared.sheet {
            Sheet::Tape {
                profile,
                tape_width,
            } => self.scene_tape(template, &prepared, profile, tape_width, resources),
            Sheet::Page(geometry) => self.scene_page(template, &prepared, geometry, resources),
        }
    }

    fn scene_tape(
        &mut self,
        template: &Template,
        prepared: &Prepared<'_>,
        profile: &DeviceProfile,
        tape_width: &TapeWidth,
        resources: &dyn Resources,
    ) -> Result<LabelScene, RenderError> {
        let t = &prepared.template;
        let tape = brother_tape(t)?;
        let cassette = tape.cassette();
        let length_mm = prepared.length_mm;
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

        let canvas = scene::Canvas {
            origin: (tape.margins.leading, 0.0),
            dpi: Dpi::of(profile),
            // From the template's media, not the loaded tape, so preview
            // and print stay identical.
            inverted_codes: preview::inverts_codes(&cassette.material),
        };
        let (groups, facts) = scene::build_groups(
            &mut self.fonts,
            template,
            prepared,
            &canvas,
            resources,
            &mut issues,
        );
        let geometry = LabelGeometry::Tape(TapeGeometry {
            cassette,
            tape_width: tape_width.clone(),
            dpi_x: profile.dpi_x,
            dpi_y: profile.dpi_y,
            head_pins: profile.head_pins,
            margins: tape.margins,
        });
        Ok(LabelScene {
            scene: Scene::new(geometry, length_mm, groups),
            issues,
            facts,
            bounds: finite_bounds(prepared),
        })
    }

    fn scene_page(
        &mut self,
        template: &Template,
        prepared: &Prepared<'_>,
        page: &PageGeometry,
        resources: &dyn Resources,
    ) -> Result<LabelScene, RenderError> {
        let mut issues = Vec::new();
        check_outside(
            prepared,
            Some(page.inner(Axis::Y)),
            Some(page.inner(Axis::X)),
            &mut issues,
        );
        let canvas = scene::Canvas {
            origin: (page.margins.left, page.margins.top),
            dpi: Dpi::square(page.dpi),
            inverted_codes: preview::inverts_codes(PaperSpec::material()),
        };
        let (groups, facts) = scene::build_groups(
            &mut self.fonts,
            template,
            prepared,
            &canvas,
            resources,
            &mut issues,
        );
        let geometry = LabelGeometry::Page(page.clone());
        Ok(LabelScene {
            scene: Scene::new(geometry, prepared.length_mm, groups),
            issues,
            facts,
            bounds: finite_bounds(prepared),
        })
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
        Arrangement, BarcodeProps, ElementKind, FontSize, FrameProps, FreeChild, ImageProps,
        LabelLength, Media, Node, Point, Size, Stroke, Symbology, WhenMissing, pt_p750w,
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
            "[media error]: Unsupported media `tape` for page printer, expected `page` or `label_sheet`"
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
            "[media error]: Unsupported media `label` for page printer, expected `page` or `label_sheet`"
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
