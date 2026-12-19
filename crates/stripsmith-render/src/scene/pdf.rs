//! Vector backend: writes page scenes as a PDF document (ISO 32000-1), one
//! page per [`ScenePage`].
//!
//! # Placement
//!
//! Pages land on the sheet exactly where the print raster puts them:
//!
//! - The sheet is the printer's paper, portrait. A landscape design lies
//!   turned 90° clockwise on it, as [`PageGeometry::to_feed`] maps it.
//! - The page is centred on the sheet in whole design dots, as the page
//!   job centres the bitmap on paper that differs from the template's page
//!   by up to 0.5 mm. The scenes of a page move together.
//! - Ink outside the margins of a scene is clipped, as its bitmap clips it
//!   ([`PageGeometry::content_dots`]).
//! - Group boxes, rotations and content coordinates are those of the
//!   rasterizer; one design dot is `72 / dpi` points.
//!
//! # Items
//!
//! - Glyphs: outlines from the font, scaled and hinted as the rasterizer
//!   scales them (variable `wght`, synthesized italics), each distinct
//!   outline one form XObject. Pen positions snap as in the rasterizer:
//!   quarter dots across, whole dots down. Fonts with colour glyphs
//!   (emoji) embed the rasterized glyph instead.
//! - Paths: filled by the non-zero rule or stroked with mitred joins.
//! - Modules: filled rectangles.
//! - Images, raster and SVG: grey coverage at the design grid, as
//!   [`super::RasterMode::Smooth`] shades them, painted in black through a
//!   soft mask, so blank parts leave what is below untouched as the raster
//!   compositing does.
//!
//! Everything is black ink; the paper is white.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use cosmic_text::{CacheKeyFlags, SubpixelBin};
use stripsmith_model::{Orientation, Rotation, mm_to_dots};
use swash::GlyphId;
use swash::scale::ScaleContext;
use swash::scale::image::Content as ImageContent;
use swash::zeno::{Command, PathData, Point as ZenoPoint};

use super::rasterize::{GlyphKey, fake_italic, glyph_offset, glyph_scaler, render_glyph};
use super::{
    DotPoint, GlyphRun, Group, ImageItem, Item, Modules, PathItem, PathPaint, Scene, ScenePage,
};
use crate::issue::RenderError;
use crate::raster::DotBounds;
use crate::{MAX_CONTENT_DOTS, PageGeometry, picture};

/// zlib compression level of the streams.
const LEVEL: u8 = 6;

/// Sheet the pages print on, in portrait: the printer's paper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paper {
    pub width_mm: f64,
    pub height_mm: f64,
}

impl Paper {
    /// Returns the sheet size in points (1/72 inch).
    fn points(self) -> (f64, f64) {
        (self.width_mm * 72.0 / 25.4, self.height_mm * 72.0 / 25.4)
    }
}

/// Writes `scenes` as a PDF document, one page per scene on `paper`.
/// Fails for tape scenes, no scenes, a sheet without area, and with
/// [`RenderError::MissingValue`] for a scene that shows stand-ins.
pub fn write(scenes: &[Scene], paper: Paper) -> Result<Vec<u8>, RenderError> {
    let pages = scenes
        .iter()
        .map(ScenePage::plain)
        .collect::<Result<Vec<_>, _>>()?;
    write_pages(&pages, paper)
}

/// Writes `pages` as a PDF document on `paper`. The pages share glyph
/// outlines. Fails for no pages, a sheet without area, and with
/// [`RenderError::MissingValue`] for a scene that shows stand-ins.
pub fn write_pages(pages: &[ScenePage<'_>], paper: Paper) -> Result<Vec<u8>, RenderError> {
    if pages.is_empty() {
        return Err(RenderError::MissingPages);
    }
    if !(paper.width_mm > 0.0 && paper.height_mm > 0.0)
        || !paper.width_mm.is_finite()
        || !paper.height_mm.is_finite()
    {
        return Err(RenderError::InvalidPageSize {
            width_mm: paper.width_mm,
            height_mm: paper.height_mm,
        });
    }
    pages.iter().try_for_each(ScenePage::check_complete)?;
    let mut w = Writer::new();
    let catalog = w.doc.alloc();
    let tree = w.doc.alloc();
    let mut kids = Vec::with_capacity(pages.len());
    for page in pages {
        kids.push(w.page(page, paper, tree));
    }
    w.doc
        .dict(catalog, &format!("<< /Type /Catalog /Pages {tree} 0 R >>"));
    let mut list = String::new();
    for id in &kids {
        let _ = write!(list, "{id} 0 R ");
    }
    w.doc.dict(
        tree,
        &format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            list.trim_end(),
            kids.len()
        ),
    );
    Ok(w.doc.finish(catalog))
}

/// Affine matrix `[a b c d e f]`: (x, y) maps to (a·x + c·y + e,
/// b·x + d·y + f) (ISO 32000-1 section 8.3.3).
type Matrix = [f64; 6];

/// Returns the matrix from design dots (y down, origin at the design's
/// top-left corner) to sheet points (y up, origin at the sheet's
/// bottom-left corner).
fn page_matrix(g: &PageGeometry, paper: Paper) -> Matrix {
    let k = 72.0 / f64::from(g.dpi);
    let dots = |mm: f64| mm_to_dots(mm, g.dpi).round() as isize;
    let (paper_w, paper_h) = (dots(paper.width_mm), dots(paper.height_mm));
    let (pins, lines) = g.feed_size();
    // Whole-dot centring of the page job (`fit_bitmap` in the app).
    let dp = (paper_w - pins as isize) / 2;
    let dl = (paper_h - lines as isize) / 2;
    let (dp, dl) = (dp as f64, dl as f64);
    let (_, sheet_h) = paper.points();
    match g.orientation {
        // Sheet column x + dp, row y + dl.
        Orientation::Vertical => [k, 0.0, 0.0, -k, k * dp, sheet_h - k * dl],
        // Turned clockwise: sheet column h - y + dp, row x + dl.
        Orientation::Horizontal => {
            let h = g.size_dots().1 as f64;
            [0.0, -k, -k, 0.0, k * (h + dp), sheet_h - k * dl]
        }
    }
}

/// Returns `m` for coordinates that count from `origin`.
fn moved(m: &Matrix, origin: DotPoint) -> Matrix {
    let (x, y) = (origin.x as f64, origin.y as f64);
    let [a, b, c, d, e, f] = *m;
    [a, b, c, d, a * x + c * y + e, b * x + d * y + f]
}

/// Returns the matrix from a group's content dots to design dots: the
/// content turned clockwise by the box rotation, as
/// [`DotBounds::to_canvas`] maps pixels.
fn group_matrix(b: &DotBounds) -> Matrix {
    let (x0, y0, x1, y1) = (b.x0 as f64, b.y0 as f64, b.x1 as f64, b.y1 as f64);
    match b.rotation {
        Rotation::R0 => [1.0, 0.0, 0.0, 1.0, x0, y0],
        Rotation::R90 => [0.0, 1.0, -1.0, 0.0, x1, y0],
        Rotation::R180 => [-1.0, 0.0, 0.0, -1.0, x1, y1],
        Rotation::R270 => [0.0, -1.0, 1.0, 0.0, x0, y1],
    }
}

/// Appends `v` as a PDF real with up to three decimals, then a space.
fn num(out: &mut String, v: f64) {
    real(out, v, 3);
}

/// Appends `v` as a PDF real with up to `decimals` decimals (ISO 32000-1
/// section 7.3.3), then a space.
fn real(out: &mut String, v: f64, decimals: u32) {
    let unit = 10u64.pow(decimals);
    let r = (v * unit as f64).round();
    if r == 0.0 || !r.is_finite() {
        out.push_str("0 ");
        return;
    }
    if r < 0.0 {
        out.push('-');
    }
    let a = r.abs() as u64;
    let _ = write!(out, "{}", a / unit);
    let frac = a % unit;
    if frac != 0 {
        let digits = format!("{frac:0width$}", width = decimals as usize);
        out.push('.');
        out.push_str(digits.trim_end_matches('0'));
    }
    out.push(' ');
}

/// Content stream text.
#[derive(Default)]
struct Content(String);

impl Content {
    /// Appends `values`, then `op` and a line break.
    fn op(&mut self, values: &[f64], op: &str) {
        for v in values {
            num(&mut self.0, *v);
        }
        self.0.push_str(op);
        self.0.push('\n');
    }

    /// Appends a `cm` operator with `m`. Six decimals: an error in the
    /// page scale adds up over thousands of dots, and `72 / dpi` has no
    /// short decimal form at resolutions such as 203 dpi.
    fn transform(&mut self, m: &Matrix) {
        for v in m {
            real(&mut self.0, *v, 6);
        }
        self.0.push_str("cm\n");
    }

    /// Appends a rectangle path, then `op`.
    fn rect(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, op: &str) {
        self.op(&[x0, y0, x1 - x0, y1 - y0], op);
    }

    /// Paints form or image XObject `index` at `m`.
    fn draw(&mut self, index: usize, m: &Matrix) {
        self.0.push_str("q ");
        self.transform(m);
        let _ = writeln!(self.0, "/X{index} Do Q");
    }
}

/// Objects of the document: ids count from 1, written in any order.
struct Doc {
    out: Vec<u8>,
    offsets: Vec<Option<usize>>,
}

impl Doc {
    fn new() -> Self {
        Self {
            // The comment line of high bytes marks the file as binary (ISO
            // 32000-1 section 7.5.2). Soft masks need PDF 1.4.
            out: b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec(),
            offsets: Vec::new(),
        }
    }

    /// Returns a new object id.
    fn alloc(&mut self) -> usize {
        self.offsets.push(None);
        self.offsets.len()
    }

    fn begin(&mut self, id: usize) {
        self.offsets[id - 1] = Some(self.out.len());
        self.out
            .extend_from_slice(format!("{id} 0 obj\n").as_bytes());
    }

    fn dict(&mut self, id: usize, dict: &str) {
        self.begin(id);
        self.out.extend_from_slice(dict.as_bytes());
        self.out.extend_from_slice(b"\nendobj\n");
    }

    /// Writes a FlateDecode stream object; `dict` holds the entries
    /// besides `/Filter` and `/Length` (ISO 32000-1 section 7.3.8).
    fn stream(&mut self, id: usize, dict: &str, data: &[u8]) {
        let data = miniz_oxide::deflate::compress_to_vec_zlib(data, LEVEL);
        self.begin(id);
        self.out.extend_from_slice(
            format!(
                "<< {dict} /Filter /FlateDecode /Length {} >>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        self.out.extend_from_slice(&data);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    /// Appends the cross-reference table and trailer (ISO 32000-1 section
    /// 7.5.4) and returns the document.
    fn finish(mut self, root: usize) -> Vec<u8> {
        let xref = self.out.len();
        let count = self.offsets.len() + 1;
        let mut table = format!("xref\n0 {count}\n0000000000 65535 f\r\n");
        for off in &self.offsets {
            let off = off.expect("every allocated object is written");
            let _ = write!(table, "{off:010} 00000 n\r\n");
        }
        let _ = write!(
            table,
            "trailer\n<< /Size {count} /Root {root} 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        );
        self.out.extend_from_slice(table.as_bytes());
        self.out
    }
}

/// How a glyph draws: an outline form, placed at the pen position, or a
/// coverage image with its top-left corner relative to the pen.
#[derive(Debug, Clone, Copy)]
enum GlyphDraw {
    Outline {
        index: usize,
    },
    Image {
        index: usize,
        left: i32,
        top: i32,
        w: u32,
        h: u32,
    },
}

struct Writer {
    doc: Doc,
    context: ScaleContext,
    /// Glyph drawings by face, size and glyph; the subpixel bin counts
    /// only for images. `None`: the glyph draws nothing.
    glyphs: HashMap<GlyphKey, Option<GlyphDraw>>,
    /// Whether a font draws colour glyphs, by the address of its data;
    /// the scenes keep every font alive while writing.
    color_fonts: HashMap<usize, bool>,
    /// Object id of each XObject; `/X<index>` names it.
    xobjects: Vec<usize>,
}

/// XObjects a page uses.
type Used = BTreeSet<usize>;

impl Writer {
    fn new() -> Self {
        Self {
            doc: Doc::new(),
            context: ScaleContext::new(),
            glyphs: HashMap::new(),
            color_fonts: HashMap::new(),
            xobjects: Vec::new(),
        }
    }

    /// Writes `page` and returns its object id.
    fn page(&mut self, page: &ScenePage<'_>, paper: Paper, tree: usize) -> usize {
        let mut c = Content::default();
        let mut used = Used::new();
        let matrix = page_matrix(page.geometry(), paper);
        for placed in page.scenes() {
            c.0.push_str("q\n");
            c.transform(&moved(&matrix, placed.corner));
            let (x0, y0, x1, y1) = placed.clip(page.geometry());
            c.rect(x0 as f64, y0 as f64, x1 as f64, y1 as f64, "re W n");
            c.0.push_str("0 g\n");
            for group in placed.scene.groups() {
                self.group(group, &mut c, &mut used);
            }
            c.0.push_str("Q\n");
        }
        let content = self.doc.alloc();
        self.doc.stream(content, "", c.0.as_bytes());
        let mut resources = String::from("<< /XObject << ");
        for i in &used {
            let _ = write!(resources, "/X{i} {} 0 R ", self.xobjects[*i]);
        }
        resources.push_str(">> >>");
        let (w, h) = paper.points();
        let mut media = String::new();
        for v in [0.0, 0.0, w, h] {
            num(&mut media, v);
        }
        let page = self.doc.alloc();
        self.doc.dict(
            page,
            &format!(
                "<< /Type /Page /Parent {tree} 0 R /MediaBox [{}] /Resources {resources} /Contents {content} 0 R >>",
                media.trim_end()
            ),
        );
        page
    }

    fn group(&mut self, group: &Group, c: &mut Content, used: &mut Used) {
        let (cw, ch) = group.bounds.content_size();
        if cw == 0 || ch == 0 {
            return;
        }
        c.0.push_str("q ");
        c.transform(&group_matrix(&group.bounds));
        c.rect(0.0, 0.0, cw as f64, ch as f64, "re W n");
        for item in group.items() {
            match item {
                Item::Glyphs(run) => self.glyphs(run, c, used),
                Item::Path(path) => draw_path(path, c),
                Item::Modules(modules) => draw_modules(modules, c),
                Item::Image(image) => self.image(image, (cw, ch), c, used),
            }
        }
        c.0.push_str("Q\n");
    }

    fn glyphs(&mut self, run: &GlyphRun, c: &mut Content, used: &mut Used) {
        let r = run.clip;
        c.0.push_str("q ");
        c.rect(r.x0 as f64, r.y0 as f64, r.x1 as f64, r.y1 as f64, "re W n");
        let color = self.is_color_font(&run.face.font);
        for glyph in &run.glyphs {
            // Same binning as the rasterizer: quarter dots across, whole
            // dots down.
            let (x, x_bin) = SubpixelBin::new(glyph.x);
            let y = glyph.y.trunc() as i32;
            let key = GlyphKey {
                font: Arc::clone(&run.face.font),
                glyph: glyph.id,
                size_bits: run.size_px.to_bits(),
                // Outlines are the same in every bin.
                x_bin: if color { x_bin } else { SubpixelBin::Zero },
                weight: run.face.weight.0,
                flags: run.face.flags,
            };
            let Some(draw) = self.glyph(key, color) else {
                continue;
            };
            match draw {
                GlyphDraw::Outline { index } => {
                    used.insert(index);
                    let px = f64::from(x) + f64::from(glyph_offset(x_bin, run.face.flags));
                    c.draw(index, &[1.0, 0.0, 0.0, -1.0, px, f64::from(y)]);
                }
                GlyphDraw::Image {
                    index,
                    left,
                    top,
                    w,
                    h,
                } => {
                    used.insert(index);
                    let (l, t) = (f64::from(x + left), f64::from(y - top));
                    let (w, h) = (f64::from(w), f64::from(h));
                    c.draw(index, &[w, 0.0, 0.0, -h, l, t + h]);
                }
            }
        }
        c.0.push_str("Q\n");
    }

    /// Tells whether `font` draws colour glyphs, which the rasterizer
    /// prefers to outlines.
    fn is_color_font(&mut self, font: &Arc<cosmic_text::Font>) -> bool {
        let addr = Arc::as_ptr(font) as usize;
        if let Some(&color) = self.color_fonts.get(&addr) {
            return color;
        }
        let scaler = glyph_scaler(&mut self.context, font, 16.0, 400, CacheKeyFlags::empty());
        let color =
            scaler.has_color_outlines() || scaler.has_color_bitmaps() || !scaler.has_outlines();
        self.color_fonts.insert(addr, color);
        color
    }

    fn glyph(&mut self, key: GlyphKey, color: bool) -> Option<GlyphDraw> {
        if let Some(d) = self.glyphs.get(&key) {
            return *d;
        }
        let draw = if color {
            self.glyph_image(&key)
        } else {
            self.glyph_outline(&key)
        };
        self.glyphs.insert(key, draw);
        draw
    }

    /// Writes the outline of a glyph as a form XObject in glyph space: y
    /// up from the baseline, content dots.
    fn glyph_outline(&mut self, key: &GlyphKey) -> Option<GlyphDraw> {
        let size = f32::from_bits(key.size_bits);
        let mut scaler = glyph_scaler(&mut self.context, &key.font, size, key.weight, key.flags);
        let mut outline = scaler.scale_outline(GlyphId::from(key.glyph))?;
        if let Some(t) = fake_italic(key.flags) {
            outline.transform(&t);
        }
        let mut path = String::new();
        let mut last = ZenoPoint::new(0.0, 0.0);
        let pt = |s: &mut String, p: ZenoPoint| {
            num(s, f64::from(p.x));
            num(s, f64::from(p.y));
        };
        for cmd in outline.path().commands() {
            match cmd {
                Command::MoveTo(p) => {
                    pt(&mut path, p);
                    path.push_str("m\n");
                    last = p;
                }
                Command::LineTo(p) => {
                    pt(&mut path, p);
                    path.push_str("l\n");
                    last = p;
                }
                Command::QuadTo(q, p) => {
                    // Quadratic to cubic: control points 2/3 of the way
                    // to the quadratic one.
                    let c1 = last + (q - last) * (2.0 / 3.0);
                    let c2 = p + (q - p) * (2.0 / 3.0);
                    pt(&mut path, c1);
                    pt(&mut path, c2);
                    pt(&mut path, p);
                    path.push_str("c\n");
                    last = p;
                }
                Command::CurveTo(c1, c2, p) => {
                    pt(&mut path, c1);
                    pt(&mut path, c2);
                    pt(&mut path, p);
                    path.push_str("c\n");
                    last = p;
                }
                Command::Close => path.push_str("h\n"),
            }
        }
        if path.is_empty() {
            return None;
        }
        path.push_str("f\n");
        let b = outline.bounds();
        let mut bbox = String::new();
        for v in [b.min.x - 1.0, b.min.y - 1.0, b.max.x + 1.0, b.max.y + 1.0] {
            num(&mut bbox, f64::from(v));
        }
        let id = self.doc.alloc();
        self.doc.stream(
            id,
            &format!("/Type /XObject /Subtype /Form /BBox [{}]", bbox.trim_end()),
            path.as_bytes(),
        );
        Some(GlyphDraw::Outline {
            index: self.xobject(id),
        })
    }

    /// Writes the glyph image the rasterizer draws as a coverage image.
    fn glyph_image(&mut self, key: &GlyphKey) -> Option<GlyphDraw> {
        let image = render_glyph(&mut self.context, key)?;
        let p = image.placement;
        let n = p.width as usize * p.height as usize;
        let coverage: Vec<u8> = match image.content {
            ImageContent::Mask => image.data.get(..n)?.to_vec(),
            ImageContent::Color => image
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .take(n)
                .map(|px| px[3])
                .collect(),
            ImageContent::SubpixelMask => return None,
        };
        if n == 0 || coverage.len() != n || coverage.iter().all(|&a| a == 0) {
            return None;
        }
        let index = self.coverage_image(p.width as usize, p.height as usize, &coverage);
        Some(GlyphDraw::Image {
            index,
            left: p.left,
            top: p.top,
            w: p.width,
            h: p.height,
        })
    }

    /// Draws an image asset as grey coverage at the design grid.
    fn image(
        &mut self,
        item: &ImageItem,
        content: (usize, usize),
        c: &mut Content,
        used: &mut Used,
    ) {
        let (cw, ch) = content;
        // The rasterizer draws nothing past this size either.
        if cw.saturating_mul(ch) > MAX_CONTENT_DOTS {
            return;
        }
        let Some(shade) = picture::shade(item, item.place, cw, ch) else {
            return;
        };
        if shade.coverage.iter().all(|&a| a == 0) {
            return;
        }
        let index = self.coverage_image(shade.w, shade.h, &shade.coverage);
        used.insert(index);
        let (x, y, w, h) = (
            shade.x0 as f64,
            shade.y0 as f64,
            shade.w as f64,
            shade.h as f64,
        );
        c.draw(index, &[w, 0.0, 0.0, -h, x, y + h]);
    }

    /// Writes a `w` × `h` image of black ink through a soft mask of
    /// `coverage` (0 blank to 255 full ink, rows top down) and returns its
    /// XObject index. The image maps to the unit square, first row at the
    /// top (ISO 32000-1 section 8.9.4).
    fn coverage_image(&mut self, w: usize, h: usize, coverage: &[u8]) -> usize {
        let mask = self.doc.alloc();
        self.doc.stream(
            mask,
            &format!(
                "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8"
            ),
            coverage,
        );
        // All-zero 1-bit DeviceGray: black, and compresses to almost
        // nothing.
        let black = vec![0u8; w.div_ceil(8) * h];
        let id = self.doc.alloc();
        self.doc.stream(
            id,
            &format!(
                "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 1 /SMask {mask} 0 R"
            ),
            &black,
        );
        self.xobject(id)
    }

    fn xobject(&mut self, id: usize) -> usize {
        self.xobjects.push(id);
        self.xobjects.len() - 1
    }
}

/// Fills or strokes a path in black: non-zero fill, or a stroke with
/// mitred joins and tiny-skia's miter limit of 4.
fn draw_path(item: &PathItem, c: &mut Content) {
    use tiny_skia::{LineCap, PathSegment};
    let mut path = String::new();
    let mut last = tiny_skia::Point::zero();
    let pt = |s: &mut String, p: tiny_skia::Point| {
        num(s, f64::from(p.x));
        num(s, f64::from(p.y));
    };
    for seg in item.path.segments() {
        match seg {
            PathSegment::MoveTo(p) => {
                pt(&mut path, p);
                path.push_str("m\n");
                last = p;
            }
            PathSegment::LineTo(p) => {
                pt(&mut path, p);
                path.push_str("l\n");
                last = p;
            }
            PathSegment::QuadTo(q, p) => {
                let third = |a: tiny_skia::Point, b: tiny_skia::Point| {
                    tiny_skia::Point::from_xy(
                        a.x + (b.x - a.x) * (2.0 / 3.0),
                        a.y + (b.y - a.y) * (2.0 / 3.0),
                    )
                };
                pt(&mut path, third(last, q));
                pt(&mut path, third(p, q));
                pt(&mut path, p);
                path.push_str("c\n");
                last = p;
            }
            PathSegment::CubicTo(c1, c2, p) => {
                pt(&mut path, c1);
                pt(&mut path, c2);
                pt(&mut path, p);
                path.push_str("c\n");
                last = p;
            }
            PathSegment::Close => path.push_str("h\n"),
        }
    }
    match item.paint {
        PathPaint::Fill => {
            c.0.push_str(&path);
            c.0.push_str("f\n");
        }
        PathPaint::Stroke { width, cap } => {
            let cap = match cap {
                LineCap::Butt => 0.0,
                LineCap::Round => 1.0,
                LineCap::Square => 2.0,
            };
            c.0.push_str("q ");
            c.op(&[f64::from(width)], "w");
            c.op(&[cap], "J 0 j 4 M");
            c.0.push_str(&path);
            c.0.push_str("S Q\n");
        }
    }
}

fn draw_modules(modules: &Modules, c: &mut Content) {
    if modules.rects.is_empty() {
        return;
    }
    for r in &modules.rects {
        c.rect(r.x0 as f64, r.y0 as f64, r.x1 as f64, r.y1 as f64, "re");
    }
    c.0.push_str("f\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{ContentRect, GroupContent, Modules as ModuleRects};
    use crate::{LabelGeometry, PageArea};
    use stripsmith_model::Padding;

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// Returns a 50 × 30 mm landscape page at 100 dpi with one square of
    /// modules turned by 90°.
    fn page_scene() -> Scene {
        let geometry = LabelGeometry::Page(PageGeometry {
            width_mm: 50.0,
            height_mm: 30.0,
            margins: Padding::uniform(2.0),
            orientation: Orientation::Horizontal,
            dpi: 100,
            area: PageArea::Page,
        });
        let group = Group {
            element_id: "square".to_owned(),
            bounds: DotBounds {
                x0: 20,
                y0: 10,
                x1: 30,
                y1: 30,
                rotation: Rotation::R90,
            },
            content: GroupContent::Complete(vec![Item::Modules(ModuleRects {
                rects: vec![ContentRect {
                    x0: 0,
                    y0: 0,
                    x1: 5,
                    y1: 5,
                }],
            })]),
        };
        Scene::new(geometry, 50.0, vec![group])
    }

    #[test]
    fn writes_valid_structure() {
        let paper = Paper {
            width_mm: 30.0,
            height_mm: 50.0,
        };
        let doc = write(&[page_scene(), page_scene()], paper).unwrap();
        assert!(doc.starts_with(b"%PDF-1.4\n"));
        assert!(doc.ends_with(b"%%EOF\n"));
        assert!(find(&doc, b"/MediaBox [0 0 85.039 141.732]").is_some());
        assert!(find(&doc, b"/Count 2").is_some());
        // Every xref entry points at its object.
        let x = find(&doc, b"xref\n").unwrap();
        let start: usize = std::str::from_utf8(&doc[find(&doc, b"startxref\n").unwrap() + 10..])
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(start, x);
        let table = std::str::from_utf8(&doc[x..]).unwrap();
        let count: usize = table.lines().nth(1).unwrap()[2..].parse().unwrap();
        let entries: Vec<&str> = table.split("\r\n").skip(1).take(count - 1).collect();
        for (i, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            assert!(
                doc[off..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()),
                "object {}",
                i + 1
            );
        }
        // The first content stream inflates to the page drawing: turned
        // onto the sheet, clipped to the margins, the group turned again.
        let s = find(&doc, b"/FlateDecode /Length ").unwrap();
        let digits: Vec<u8> = doc[s + 21..]
            .iter()
            .copied()
            .take_while(u8::is_ascii_digit)
            .collect();
        let len: usize = String::from_utf8(digits).unwrap().parse().unwrap();
        let at = s + find(&doc[s..], b"stream\n").unwrap() + 7;
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&doc[at..at + len]).unwrap();
        assert_eq!(
            String::from_utf8(raw).unwrap(),
            "q\n0 -0.72 -0.72 0 84.96 141.732283 cm\n8 8 181 102 re W n\n0 g\n\
             q 0 1 -1 0 30 10 cm\n0 0 20 10 re W n\n0 0 5 5 re\nf\nQ\nQ\n"
        );
    }

    #[test]
    fn refuses_tape_and_empty_input() {
        let paper = Paper {
            width_mm: 30.0,
            height_mm: 50.0,
        };
        assert_eq!(
            write(&[], paper).unwrap_err().to_string(),
            "[render error]: Missing pages for PDF output"
        );
        let tape = crate::scene::tests::tape_scene(&crate::scene::tests::mixed_tape()).scene;
        assert_eq!(
            write(&[tape], paper).unwrap_err().to_string(),
            "[render error]: Unsupported tape scene on page, expected page scene"
        );
    }

    #[test]
    fn numbers() {
        let s = |v: f64| {
            let mut out = String::new();
            num(&mut out, v);
            out
        };
        assert_eq!(s(595.2756), "595.276 ");
        assert_eq!(s(612.0), "612 ");
        assert_eq!(s(0.5), "0.5 ");
        assert_eq!(s(-0.05), "-0.05 ");
        assert_eq!(s(-0.0001), "0 ");
        assert_eq!(s(1.0001), "1 ");
    }

    /// The written page scale places the far edge of an A4 page within a
    /// hundredth of a point at every resolution.
    #[test]
    fn page_scale_holds_over_the_sheet() {
        let paper = Paper {
            width_mm: 210.0,
            height_mm: 297.0,
        };
        for dpi in [150, 203, 300, 406, 600, 1200] {
            let g = PageGeometry {
                width_mm: 210.0,
                height_mm: 297.0,
                margins: Padding::uniform(5.0),
                orientation: Orientation::Vertical,
                dpi,
                area: PageArea::Page,
            };
            let mut c = Content::default();
            c.transform(&page_matrix(&g, paper));
            let m: Vec<f64> = c.0.split(' ').take(6).map(|v| v.parse().unwrap()).collect();
            let lines = g.size_dots().1 as f64;
            let length = lines * 72.0 / f64::from(dpi);
            assert!((-m[3] * lines - length).abs() < 0.01, "{dpi} dpi: {}", c.0);
        }
    }

    #[test]
    fn group_matrices_match_pixel_mapping() {
        // Content pixel (u, v) covers [u, u + 1] × [v, v + 1]; its centre
        // must map to the centre of the canvas pixel `to_canvas` names.
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let b = DotBounds {
                x0: 10,
                y0: 20,
                x1: 15,
                y1: 27,
                rotation,
            };
            let m = group_matrix(&b);
            let (cw, ch) = b.content_size();
            for (u, v) in [(0, 0), (cw as i64 - 1, 0), (0, ch as i64 - 1)] {
                let (cx, cy) = (u as f64 + 0.5, v as f64 + 0.5);
                let x = m[0] * cx + m[2] * cy + m[4];
                let y = m[1] * cx + m[3] * cy + m[5];
                let (px, py) = b.to_canvas(u, v);
                assert_eq!((x, y), (px as f64 + 0.5, py as f64 + 0.5), "{rotation:?}");
            }
        }
    }
}
