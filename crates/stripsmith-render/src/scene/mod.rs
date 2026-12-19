//! Display list between layout and pixels.
//!
//! [`crate::Renderer::scene`] binds data, lays out the tree and turns every
//! drawn element into a [`Group`] of drawing [`Item`]s, in draw order. The
//! scene holds no pixels except decoded raster image assets, so a backend
//! can turn it into a print raster, a screen preview at any zoom, or vector
//! output. [`Rasterizer`] is the raster backend.
//!
//! # Coordinates
//!
//! A scene lives on its design dot grid ([`Scene::grid`]): the printer dots
//! of a tape profile (`dpi_x` along the tape, `dpi_y` across it) or of a
//! page printer. The canvas spans [`Scene::size_dots`]: the printable area
//! of the tape (raster lines × printable pins), or the whole page or one
//! label of a sheet in the design view.
//!
//! - A group's box ([`Group::bounds`]) is in whole canvas dots: element
//!   edges round to the nearest dot, so adjacent elements share edges
//!   without gaps or overlap, exactly as the printer grid needs them.
//! - Items are in content coordinates: dots from the top-left corner of the
//!   group's box before rotation, the frame the element draws in. Content
//!   dots are square, `dpi_y` on both axes. Glyph pen positions and path
//!   points are `f32`, module rectangles whole dots, image placements
//!   `f64`, each the type and value the element was drawn with before the
//!   scene existed. Rasterizing at the design grid therefore repeats the
//!   same arithmetic and gives the same coverage, bit for bit.
//!
//! # Rasterizing
//!
//! [`Rasterizer::rasterize`] draws a scene at a [`RasterScale`]: target
//! pixels per design dot. A box edge at dot `e` lands on pixel
//! `round(e · scale)`, a content point `p` on `p · scale` inside its box.
//! Pixel (0, 0) is the canvas corner. Without a window every group draws
//! its whole box, as the print raster always did; at
//! [`RasterScale::DESIGN`] the coverage is the print raster's.
//!
//! An optional window ([`PixelRect`], in target pixels) limits the output
//! and every group buffer to the visible part; the result equals the same
//! crop of the whole raster. Two kinds of item draw more than the window:
//!
//! - Image assets render at their full size at that scale before the
//!   window cuts them: fitting and dithering need the whole picture.
//!   Smooth images in boxes over 4 Mpx sample only the window; their grey
//!   levels can then differ by a few steps.
//! - Paths draw their whole content box up to 4 Mpx, since tiny-skia's
//!   `f32` clipping makes edge pixels depend on the pixmap origin. Larger
//!   boxes draw the window plus a margin; their antialiased edge pixels can
//!   then differ from the whole raster by a few coverage steps.
//!
//! Text over 512 px on a raster finer than the design grid draws its
//! outlines inside the window instead of cached glyph images.
//!
//! # Missing values
//!
//! An element whose template strings reference a required field without a
//! value becomes a group with [`GroupContent::Incomplete`]: text draws a
//! stand-in, codes and images draw nothing. [`Scene::preview`] highlights
//! the boxes of such groups. [`Scene::bitmap`] and [`pdf::write`] refuse
//! the scene, so no stand-in prints.
//!
//! # Vector output
//!
//! [`pdf::write`] writes page scenes as a PDF document with the same
//! placement, clipping and coordinates.
//!
//! # Pages of several scenes
//!
//! [`ScenePage`] holds scenes at whole-dot positions of one page, such as
//! the labels of a label sheet, and draws them as a bitmap, a PDF page
//! ([`pdf::write_pages`]) or a preview.
//!
//! # Benchmark
//!
//! `tests/scene_bench.rs` times scene building and rasterizing for an A4
//! page at 600 dpi:
//!
//! ```text
//! cargo test --release -p stripsmith-render --test scene_bench -- --ignored --nocapture
//! ```

mod build;
mod page;
pub mod pdf;
mod rasterize;

use std::sync::Arc;

use cosmic_text::CacheKeyFlags;
use image::RgbaImage;
use resvg::usvg;
use stripsmith_model::{Bitmap, Dither, mm_to_dots};

use crate::issue::RenderError;
use crate::raster::{DotBounds, to_bitmap, to_page_bitmap};
use crate::{Dpi, ElementBounds, ElementFacts, LabelGeometry, RenderIssue, RenderedLabel};

pub(crate) use build::{Canvas, build_groups};
pub use page::{DotPoint, ScenePage};
pub use rasterize::Rasterizer;

/// Largest raster [`Rasterizer::rasterize`] allocates, in pixels: an A4
/// page at 1200 dpi holds about half of it.
pub const MAX_RASTER_PIXELS: usize = 1 << 28;

/// Drawing of one label: element groups on the design dot grid.
#[derive(Debug, Clone)]
pub struct Scene {
    geometry: LabelGeometry,
    length_mm: f64,
    groups: Vec<Group>,
}

impl Scene {
    pub(crate) fn new(geometry: LabelGeometry, length_mm: f64, groups: Vec<Group>) -> Self {
        Self {
            geometry,
            length_mm,
            groups,
        }
    }

    /// Returns the physical layout the scene was built for.
    pub fn geometry(&self) -> &LabelGeometry {
        &self.geometry
    }

    /// Returns the length along the feed in mm, margins included.
    pub fn length_mm(&self) -> f64 {
        self.length_mm
    }

    /// Returns the design dot grid.
    pub fn grid(&self) -> Dpi {
        match &self.geometry {
            LabelGeometry::Tape(g) => Dpi {
                x: g.dpi_x,
                y: g.dpi_y,
            },
            LabelGeometry::Page(g) => Dpi::square(g.dpi),
        }
    }

    /// Returns the canvas size in design dots (width, height): raster
    /// lines × printable pins on tape, the page in the design view.
    pub fn size_dots(&self) -> (usize, usize) {
        match &self.geometry {
            LabelGeometry::Tape(g) => (
                (mm_to_dots(self.length_mm, g.dpi_x).round() as usize).max(1),
                g.tape_width.pin_count as usize,
            ),
            LabelGeometry::Page(g) => g.size_dots(),
        }
    }

    /// Returns the element groups in draw order.
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// Returns the scale that draws `px_per_mm` pixels per mm. Content
    /// dots are `dpi_y` wide on both axes, so the scale follows `dpi_y`.
    pub fn scale_for_px_per_mm(&self, px_per_mm: f64) -> Result<RasterScale, RenderError> {
        RasterScale::new(px_per_mm * 25.4 / f64::from(self.grid().y))
    }

    /// Returns the groups that show stand-ins for missing values.
    pub(crate) fn incomplete(&self) -> impl Iterator<Item = (&Group, &[String])> {
        self.groups.iter().filter_map(|g| match &g.content {
            GroupContent::Complete(_) => None,
            GroupContent::Incomplete { missing, .. } => Some((g, missing.as_slice())),
        })
    }

    /// Fails with [`RenderError::MissingValue`] when a group shows a
    /// stand-in: such a scene has no printed form.
    pub(crate) fn check_complete(&self) -> Result<(), RenderError> {
        let mut fields: Vec<String> = Vec::new();
        for f in self.incomplete().flat_map(|(_, missing)| missing) {
            if !fields.contains(f) {
                fields.push(f.clone());
            }
        }
        if fields.is_empty() {
            Ok(())
        } else {
            Err(RenderError::MissingValue { fields })
        }
    }

    /// Rasterizes the scene at the design grid and thresholds it into the
    /// print bitmap (see [`RenderedLabel::bitmap`]). Fails with
    /// [`RenderError::MissingValue`] for a scene that shows stand-ins.
    pub fn bitmap(&self, rasterizer: &mut Rasterizer) -> Result<Bitmap, RenderError> {
        self.check_complete()?;
        let canvas = rasterizer.rasterize_design(self);
        Ok(match &self.geometry {
            LabelGeometry::Tape(g) => to_bitmap(&canvas, &g.tape_width, g.head_pins as usize),
            LabelGeometry::Page(g) => to_page_bitmap(&canvas, g),
        })
    }
}

/// Result of [`crate::Renderer::scene`]: the scene plus what building it
/// found out.
#[derive(Debug, Clone)]
pub struct LabelScene {
    pub scene: Scene,
    pub issues: Vec<RenderIssue>,
    /// Resolved sizes of text, barcode and QR elements, in z-order.
    pub facts: Vec<ElementFacts>,
    /// Resolved boxes of all elements with finite boxes, depth-first in
    /// draw order; elements that draw nothing have one too.
    pub bounds: Vec<ElementBounds>,
}

impl LabelScene {
    /// Rasterizes the scene into the print bitmap and returns the rendered
    /// label. Fails where [`Scene::bitmap`] fails.
    pub fn into_rendered(self, rasterizer: &mut Rasterizer) -> Result<RenderedLabel, RenderError> {
        let bitmap = self.scene.bitmap(rasterizer)?;
        Ok(RenderedLabel {
            length_mm: self.scene.length_mm,
            length_dots: bitmap.length(),
            bitmap,
            geometry: self.scene.geometry,
            issues: self.issues,
            facts: self.facts,
            bounds: self.bounds,
        })
    }
}

/// Drawing of one element: its items, clipped to its box and turned by its
/// rotation, composited over what is below (source-over).
#[derive(Debug, Clone)]
pub struct Group {
    element_id: String,
    bounds: DotBounds,
    content: GroupContent,
}

/// What a [`Group`] draws.
#[derive(Debug, Clone)]
pub enum GroupContent {
    /// Content with every value in place.
    Complete(Vec<Item>),
    /// The data row lacks values the element needs.
    Incomplete {
        /// Names of the missing required fields, in field order.
        missing: Vec<String>,
        /// Text with stand-ins for the missing values; empty for codes and
        /// images, where a stand-in would pass for real content.
        stand_in: Vec<Item>,
    },
}

impl Group {
    /// Returns the id of the element drawn.
    pub fn element_id(&self) -> &str {
        &self.element_id
    }

    /// Returns the box in canvas dots and the rotation of the content.
    pub fn bounds(&self) -> DotBounds {
        self.bounds
    }

    /// Returns the content: complete, or a stand-in with the names of the
    /// missing fields.
    pub fn content(&self) -> &GroupContent {
        &self.content
    }

    /// Returns the items in draw order.
    pub fn items(&self) -> &[Item] {
        match &self.content {
            GroupContent::Complete(items)
            | GroupContent::Incomplete {
                stand_in: items, ..
            } => items,
        }
    }
}

/// Drawing operation inside a group, in content coordinates.
#[derive(Debug, Clone)]
pub enum Item {
    /// Shaped text in one face and size.
    Glyphs(GlyphRun),
    /// Filled or stroked outline: frames, lines, the placeholder cross.
    Path(PathItem),
    /// Full-ink rectangles on the dot grid: barcode bars and QR modules,
    /// or for codes inverted on dark tape the quiet zones and light
    /// modules.
    Modules(Modules),
    /// Raster or vector image asset, dithered to 1 bit when rasterized
    /// for print, grey in a smooth preview ([`RasterMode`]).
    Image(ImageItem),
}

/// Glyphs of one face at one size, clipped to a rectangle.
#[derive(Debug, Clone)]
pub struct GlyphRun {
    pub(crate) face: Face,
    /// Font size in content dots.
    pub(crate) size_px: f32,
    /// Ink outside this rectangle is cut.
    pub(crate) clip: ContentRect,
    pub(crate) glyphs: Vec<Glyph>,
}

/// Font face of a glyph run: the font data and the variation and synthesis
/// settings the shaper chose.
#[derive(Debug, Clone)]
pub struct Face {
    pub(crate) font: Arc<cosmic_text::Font>,
    /// Weight for variable fonts with a `wght` axis.
    pub(crate) weight: cosmic_text::fontdb::Weight,
    pub(crate) flags: CacheKeyFlags,
}

impl Face {
    /// Returns whether both draw the same glyph images.
    pub(crate) fn same_as(&self, other: &Face) -> bool {
        Arc::ptr_eq(&self.font, &other.font)
            && self.weight == other.weight
            && self.flags == other.flags
    }
}

/// Positioned glyph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub(crate) id: u16,
    /// Pen position on the baseline. The vertical position truncates to a
    /// whole pixel when rasterized (vertical hinting, as cosmic-text
    /// draws it); the horizontal one snaps to quarter pixels.
    pub(crate) x: f32,
    pub(crate) y: f32,
}

/// Outline with its paint.
#[derive(Debug, Clone)]
pub struct PathItem {
    pub(crate) path: tiny_skia::Path,
    pub(crate) paint: PathPaint,
}

/// How a [`PathItem`] inks its outline; antialiased in both cases.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathPaint {
    /// Inside by the non-zero winding rule.
    Fill,
    /// Along the outline, `width` content dots wide, mitred joins.
    Stroke { width: f32, cap: tiny_skia::LineCap },
}

/// Rectangles inked fully, without antialiasing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modules {
    pub(crate) rects: Vec<ContentRect>,
}

/// Rectangle in whole content dots: `x0..x1` by `y0..y1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRect {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

/// Image asset placed in its group's box.
#[derive(Debug, Clone)]
pub struct ImageItem {
    pub(crate) source: ImageSource,
    /// Placement (x, y, width, height) in content dots; may reach past the
    /// box, which clips it.
    pub(crate) place: (f64, f64, f64, f64),
    pub(crate) dither: Dither,
    pub(crate) invert: bool,
}

/// Decoded image asset.
#[derive(Debug, Clone)]
pub enum ImageSource {
    /// PNG or JPEG pixels.
    Raster(Arc<RgbaImage>),
    /// Parsed SVG, drawn at the target resolution.
    Svg(Arc<usvg::Tree>),
}

/// How [`Rasterizer::rasterize_as`] draws image assets; every other item
/// draws the same in both modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterMode {
    /// Dithered to 1 bit as the printer prints them.
    Print,
    /// Grey levels of the picture, for a smooth screen preview without
    /// dithering noise.
    Smooth,
}

/// Target pixels per design dot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterScale(f64);

impl RasterScale {
    /// One pixel per design dot: the print raster.
    pub const DESIGN: Self = Self(1.0);

    /// Returns the scale of `px_per_dot` target pixels per design dot.
    pub fn new(px_per_dot: f64) -> Result<Self, RenderError> {
        if px_per_dot.is_finite() && px_per_dot > 0.0 {
            Ok(Self(px_per_dot))
        } else {
            Err(RenderError::InvalidRasterScale { scale: px_per_dot })
        }
    }

    /// Returns the target pixels per design dot.
    pub fn px_per_dot(self) -> f64 {
        self.0
    }
}

/// Rectangle of target pixels: `x`, `y` from the canvas corner at the
/// raster scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i64,
    pub y: i64,
    pub width: usize,
    pub height: usize,
}

#[cfg(test)]
mod tests;
