//! Colour preview of a rendered label as it comes out of the printer.

use image::{ImageFormat, Rgba, RgbaImage};
use schemars::JsonSchema;
use serde::Serialize;
use stripsmith_model::{Color, Material, PaperSpec, mm_to_dots};

use crate::issue::RenderError;
use crate::raster::{Coverage, DotBounds, INK_THRESHOLD, row_to_pin};
use crate::scene::{
    MAX_RASTER_PIXELS, PixelRect, RasterMode, RasterScale, Rasterizer, Scene, ScenePage,
};
use crate::{ElementBounds, LabelGeometry, PageGeometry, RenderedLabel, SheetLayout, TapeGeometry};

/// Preview settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewOptions {
    /// Preview pixels per printer dot across the tape or page.
    pub scale: f32,
    /// Outlines the printable area of the head; on a page, the area
    /// inside the margins.
    pub show_printable_area: bool,
    /// Marks the leading and trailing margins; on a page, all four.
    pub show_margins: bool,
    /// Outlines the bounds of every element, so elements that draw nothing (an
    /// image without an asset, empty text) still show where they sit.
    pub show_bounds: bool,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            scale: 4.0,
            show_printable_area: false,
            show_margins: false,
            show_bounds: false,
        }
    }
}

impl PreviewOptions {
    /// Returns the overlays the options ask for.
    pub fn overlays(&self) -> Overlays {
        Overlays {
            printable_area: self.show_printable_area,
            margins: self.show_margins,
            bounds: self.show_bounds,
        }
    }
}

/// Marks drawn over a preview; they look the same in every
/// [`PreviewMode`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Overlays {
    /// Outlines the printable area of the head; on a page, the area
    /// inside the margins.
    pub printable_area: bool,
    /// Marks the leading and trailing margins; on a page, all four.
    pub margins: bool,
    /// Outlines the bounds of every element.
    pub bounds: bool,
}

const PRINTABLE_OUTLINE: [u8; 4] = [0, 140, 255, 170];
const MARGIN_MARK: [u8; 4] = [230, 0, 120, 190];
const BOUNDS_OUTLINE: [u8; 4] = [0, 170, 80, 200];
/// Outline of a label on the preview of a whole label sheet.
const LABEL_OUTLINE: [u8; 4] = [110, 110, 110, 255];
/// Frame and fill over the box of an element with missing values.
const MISSING_FRAME: [u8; 4] = [220, 20, 40, 255];
const MISSING_FILL: [u8; 4] = [220, 20, 40, 40];
const CLEAR_LIGHT: [u8; 3] = [246, 246, 246];
const CLEAR_DARK: [u8; 3] = [222, 222, 222];

/// Returns the approximate sRGB colour of a tape or ink colour; `None` for
/// transparent (clear) tape.
pub fn color_rgb(color: &Color) -> Option<[u8; 3]> {
    Some(match color {
        Color::Clear | Color::MatteClear => return None,
        Color::White => [255, 255, 255],
        Color::MatteWhite => [244, 244, 238],
        Color::Black => [24, 24, 24],
        Color::Red => [200, 32, 40],
        Color::Blue => [24, 72, 170],
        Color::Yellow => [255, 218, 40],
        Color::Green => [36, 140, 64],
        Color::Gold => [200, 160, 64],
        Color::SatinGold => [206, 172, 96],
        Color::Silver => [192, 192, 198],
        Color::MatteSilver => [180, 180, 186],
        Color::SatinSilver => [202, 202, 208],
        Color::Orange => [240, 130, 30],
        Color::Pink => [242, 156, 186],
        Color::Purple => [118, 60, 150],
        Color::Brown => [120, 80, 44],
        Color::Grey => [128, 128, 128],
        Color::Navy => [22, 32, 90],
        Color::LightBlue => [150, 200, 240],
        Color::LimeGreen => [150, 210, 60],
        Color::FluorescentOrange => [255, 120, 40],
        Color::FluorescentYellow => [238, 255, 60],
        Color::FluorescentGreen => [90, 255, 100],
        Color::FluorescentPink => [255, 90, 170],
        Color::Other(name) => other_rgb(name).unwrap_or(FALLBACK_RGB),
    })
}

/// Grey for colour names without a known value.
const FALLBACK_RGB: [u8; 3] = [160, 160, 160];

/// Returns the sRGB colour of a vendor colour name without a [`Color`]
/// variant. Patterned tapes (hearts, gingham, lace, geometric) get their
/// base colour, since the preview draws no pattern.
fn other_rgb(name: &str) -> Option<[u8; 3]> {
    Some(match name {
        "navy blue" => [22, 32, 90],
        "wine red" => [110, 20, 40],
        "berry pink" => [200, 50, 110],
        "light gray" | "light grey" => [205, 205, 208],
        "pastel blue" => [178, 208, 238],
        "pastel pink" => [244, 200, 214],
        "pastel purple" => [208, 188, 226],
        "gold geometric" => [200, 160, 64],
        "pink hearts" => [242, 156, 186],
        "red gingham" => [200, 32, 40],
        "silver lace" => [192, 192, 198],
        _ => return None,
    })
}

/// Surface assumed behind clear tape when deciding code inversion: 50 %
/// grey, so light inks invert and dark inks do not.
const CLEAR_BACKING: [u8; 3] = [128, 128, 128];

/// Ink colour the preview draws when the cassette's ink has no colour.
const DEFAULT_INK: [u8; 3] = [24, 24, 24];

/// Returns the relative luminance (WCAG 2) of an sRGB colour, 0 to 1.
fn luminance(rgb: [u8; 3]) -> f64 {
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

/// Returns whether QR codes and barcodes print inverted on `material`:
/// ink around light modules, so the code reads dark on light as scanners
/// expect. True when the tape is darker than its ink. Clear tape counts as
/// [`CLEAR_BACKING`], since the surface behind it is unknown.
pub(crate) fn inverts_codes(material: &Material) -> bool {
    let tape = color_rgb(&material.color).unwrap_or(CLEAR_BACKING);
    let ink = color_rgb(&material.text_color).unwrap_or(DEFAULT_INK);
    luminance(tape) < luminance(ink)
}

fn blend(img: &mut RgbaImage, x: u32, y: u32, c: [u8; 4]) {
    if x >= img.width() || y >= img.height() {
        return;
    }
    let p = img.get_pixel_mut(x, y);
    let a = u32::from(c[3]);
    for i in 0..3 {
        p.0[i] = ((u32::from(c[i]) * a + u32::from(p.0[i]) * (255 - a)) / 255) as u8;
    }
}

/// Draws a one-pixel rectangle outline through the corners `a` and `b`
/// (inclusive), clipped to the image.
fn outline(img: &mut RgbaImage, a: (u32, u32), b: (u32, u32), c: [u8; 4]) {
    let w = img.width().saturating_sub(1);
    let h = img.height().saturating_sub(1);
    if a.0 > w || a.1 > h {
        return;
    }
    let (x1, y1) = (b.0.min(w), b.1.min(h));
    for x in a.0..=x1 {
        blend(img, x, a.1, c);
        if y1 != a.1 && b.1 <= h {
            blend(img, x, y1, c);
        }
    }
    for y in a.1 + 1..y1 {
        blend(img, a.0, y, c);
        if x1 != a.0 && b.0 <= w {
            blend(img, x1, y, c);
        }
    }
}

/// Draws the `overlays` on `img`, an image of `frame`.
fn draw_overlays(img: &mut RgbaImage, frame: &Frame<'_>, bounds: &[ElementBounds], o: Overlays) {
    match frame {
        Frame::Tape(f) => tape_overlays(img, f, bounds, o),
        Frame::Page(f) => page_overlays(img, f, bounds, o),
    }
}

fn tape_overlays(img: &mut RgbaImage, f: &TapeFrame<'_>, bounds: &[ElementBounds], o: Overlays) {
    let TapeFrame {
        g,
        width,
        height,
        s: scale,
        sx,
        top,
        pins,
        ..
    } = *f;
    if o.bounds {
        let lines = |mm: f64| mm_to_dots(g.margins.leading + mm, g.dpi_x) * sx;
        let pins = |mm: f64| top + mm_to_dots(mm, g.dpi_y) * scale;
        for b in bounds {
            let f = &b.bounds;
            let x0 = lines(f.x).round().max(0.0) as u32;
            let x1 = (lines(f.right()).round() as u32).saturating_sub(1);
            let y0 = pins(f.y).round().max(0.0) as u32;
            let y1 = (pins(f.bottom()).round() as u32).saturating_sub(1);
            outline(img, (x0, y0), (x1.max(x0), y1.max(y0)), BOUNDS_OUTLINE);
        }
    }

    let thick = (scale / 4.0).round().max(1.0) as u32;
    if o.printable_area {
        let y0 = top as u32;
        let y1 = (top + pins as f64 * scale).round() as u32;
        for t in 0..thick {
            for x in 0..width {
                blend(img, x, y0 + t, PRINTABLE_OUTLINE);
                blend(img, x, y1.saturating_sub(1 + t), PRINTABLE_OUTLINE);
            }
            for y in y0 + thick..y1.saturating_sub(thick) {
                blend(img, t, y, PRINTABLE_OUTLINE);
                blend(img, width.saturating_sub(1 + t), y, PRINTABLE_OUTLINE);
            }
        }
    }
    if o.margins {
        let to_px = |mm: f64| (mm * f64::from(g.dpi_x) / 25.4 * sx).round() as u32;
        let dash = (3.0 * scale).round().max(2.0) as u32;
        let lead = to_px(g.margins.leading);
        let trail = width.saturating_sub(to_px(g.margins.trailing));
        for x in [lead, trail.saturating_sub(thick)] {
            for y in (0..height).filter(|y| (y / dash).is_multiple_of(2)) {
                for t in 0..thick {
                    blend(img, x + t, y, MARGIN_MARK);
                }
            }
        }
    }
}

fn page_overlays(img: &mut RgbaImage, f: &PageFrame<'_>, bounds: &[ElementBounds], o: Overlays) {
    let PageFrame {
        g,
        width,
        height,
        s: scale,
        content: (cx0, cy0, cx1, cy1),
        ..
    } = *f;
    let to_px = |mm: f64| mm_to_dots(mm, g.dpi) * scale;
    if o.bounds {
        let m = &g.margins;
        for b in bounds {
            let f = &b.bounds;
            let x0 = to_px(m.left + f.x).round().max(0.0) as u32;
            let x1 = (to_px(m.left + f.right()).round() as u32).saturating_sub(1);
            let y0 = to_px(m.top + f.y).round().max(0.0) as u32;
            let y1 = (to_px(m.top + f.bottom()).round() as u32).saturating_sub(1);
            outline(img, (x0, y0), (x1.max(x0), y1.max(y0)), BOUNDS_OUTLINE);
        }
    }
    let px = |dots: usize| (dots as f64 * scale).round() as u32;
    let (x0, y0, x1, y1) = (px(cx0), px(cy0), px(cx1), px(cy1));
    let thick = (scale / 4.0).round().max(1.0) as u32;
    if o.printable_area {
        for t in 0..thick {
            outline(
                img,
                (x0 + t, y0 + t),
                (
                    x1.saturating_sub(1 + t).max(x0 + t),
                    y1.saturating_sub(1 + t).max(y0 + t),
                ),
                PRINTABLE_OUTLINE,
            );
        }
    }
    if o.margins {
        let dash = (3.0 * scale).round().max(2.0) as u32;
        let on = |v: u32| (v / dash).is_multiple_of(2);
        for t in 0..thick {
            for x in (0..width).filter(|x| on(*x)) {
                blend(img, x, y0 + t, MARGIN_MARK);
                blend(img, x, y1.saturating_sub(1 + t), MARGIN_MARK);
            }
            for y in (0..height).filter(|y| on(*y)) {
                blend(img, x0 + t, y, MARGIN_MARK);
                blend(img, x1.saturating_sub(1 + t), y, MARGIN_MARK);
            }
        }
    }
}

/// Renders the label on its media: tape colour or paper as background,
/// dots in the ink colour. Tape shows its full physical width with the
/// printable area centred across it; a page shows the whole sheet in the
/// design view.
pub fn preview(label: &RenderedLabel, opts: &PreviewOptions) -> RgbaImage {
    let scale = if opts.scale.is_finite() && opts.scale > 0.0 {
        f64::from(opts.scale)
    } else {
        1.0
    };
    match &label.geometry {
        LabelGeometry::Tape(g) => tape_preview(label, g, scale, opts),
        LabelGeometry::Page(g) => page_preview(label, g, scale, opts),
    }
}

/// Returns the background of a media colour at preview pixel `x`, `y`: the
/// colour, or a checkerboard of `cell` pixels for clear media.
fn background(color: Option<[u8; 3]>, cell: u32, x: u32, y: u32) -> Rgba<u8> {
    let c = color.unwrap_or(if ((x / cell) + (y / cell)).is_multiple_of(2) {
        CLEAR_LIGHT
    } else {
        CLEAR_DARK
    });
    Rgba([c[0], c[1], c[2], 255])
}

fn tape_preview(
    label: &RenderedLabel,
    g: &TapeGeometry,
    scale: f64,
    opts: &PreviewOptions,
) -> RgbaImage {
    let frame = TapeFrame::new(g, label.length_dots, scale);
    let TapeFrame {
        width,
        height,
        sx,
        top,
        pins,
        ..
    } = frame;

    let ink = color_rgb(&g.cassette.material.text_color).unwrap_or(DEFAULT_INK);
    let tape = color_rgb(&g.cassette.material.color);
    let cell = (2.0 * scale).round().max(4.0) as u32;
    let mut img = RgbaImage::from_fn(width, height, |x, y| background(tape, cell, x, y));

    for py in 0..height {
        let rel = f64::from(py) - top;
        if rel < 0.0 {
            continue;
        }
        let row = (rel / scale) as usize;
        if row >= pins {
            continue;
        }
        let pin = row_to_pin(&g.tape_width, row);
        for px in 0..width {
            let line = (f64::from(px) / sx) as usize;
            if label.bitmap.get(line, pin) {
                img.put_pixel(px, py, Rgba([ink[0], ink[1], ink[2], 255]));
            }
        }
    }

    draw_overlays(
        &mut img,
        &Frame::Tape(frame),
        &label.bounds,
        opts.overlays(),
    );
    img
}

fn page_preview(
    label: &RenderedLabel,
    g: &PageGeometry,
    scale: f64,
    opts: &PreviewOptions,
) -> RgbaImage {
    let frame = PageFrame::new(g, scale);
    let PageFrame {
        width,
        height,
        dots: (w, h),
        ..
    } = frame;
    let material = PaperSpec::material();
    let ink = color_rgb(&material.text_color).unwrap_or(DEFAULT_INK);
    let paper = color_rgb(&material.color);
    let cell = (2.0 * scale).round().max(4.0) as u32;
    let dot = |px: u32, size: usize| ((f64::from(px) / scale) as usize).min(size - 1);
    let mut img = RgbaImage::from_fn(width, height, |px, py| {
        let (x, y) = (dot(px, w), dot(py, h));
        let (line, pin) = g.to_feed(x, y);
        if label.bitmap.get(line, pin) {
            Rgba([ink[0], ink[1], ink[2], 255])
        } else {
            background(paper, cell, px, py)
        }
    });

    draw_overlays(
        &mut img,
        &Frame::Page(frame),
        &label.bounds,
        opts.overlays(),
    );
    img
}

/// How [`Scene::preview`] turns coverage into colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreviewMode {
    /// Printer dots: the scene rasterized at the design grid with images
    /// dithered, thresholded like the print bitmap; each dot covers a
    /// block of preview pixels. Equals the same window of [`preview`].
    Dots,
    /// Coverage at the preview scale, blended from the media colour to the
    /// ink colour, images in grey levels: the screen view of a scale
    /// below one pixel per dot.
    Smooth,
}

/// Placement of the canvas in a preview image at one scale.
#[derive(Debug, Clone, Copy)]
enum Frame<'a> {
    Tape(TapeFrame<'a>),
    Page(PageFrame<'a>),
}

/// Tape: the image spans the nominal tape width; the printable pins start
/// at row `top`. Raster lines are `sx` pixels wide, pins `s` pixels high.
#[derive(Debug, Clone, Copy)]
struct TapeFrame<'a> {
    g: &'a TapeGeometry,
    width: u32,
    height: u32,
    s: f64,
    sx: f64,
    top: f64,
    lines: usize,
    pins: usize,
}

impl<'a> TapeFrame<'a> {
    fn new(g: &'a TapeGeometry, lines: usize, s: f64) -> Self {
        let pins = g.tape_width.pin_count as usize;
        let tape_dots = g.cassette.size * f64::from(g.dpi_y) / 25.4;
        let height = ((tape_dots * s).round() as u32).max((pins as f64 * s).ceil() as u32);
        let top = ((f64::from(height) / s - pins as f64) / 2.0 * s).round();
        // Lines along the tape keep their physical length if dpi_x != dpi_y.
        let sx = s * f64::from(g.dpi_y) / f64::from(g.dpi_x);
        let width = ((lines as f64 * sx).round() as u32).max(1);
        Self {
            g,
            width,
            height,
            s,
            sx,
            top,
            lines,
            pins,
        }
    }
}

/// Page: the whole sheet, `s` pixels per dot; ink only inside the margins
/// (`content`, in dots: x0, y0, x1, y1 exclusive).
#[derive(Debug, Clone, Copy)]
struct PageFrame<'a> {
    g: &'a PageGeometry,
    width: u32,
    height: u32,
    s: f64,
    dots: (usize, usize),
    content: (usize, usize, usize, usize),
}

impl<'a> PageFrame<'a> {
    fn new(g: &'a PageGeometry, s: f64) -> Self {
        let (w, h) = g.size_dots();
        Self {
            g,
            width: ((w as f64 * s).round() as u32).max(1),
            height: ((h as f64 * s).round() as u32).max(1),
            s,
            dots: (w, h),
            content: g.content_dots(),
        }
    }
}

impl Frame<'_> {
    fn size(&self) -> (u32, u32) {
        match self {
            Frame::Tape(f) => (f.width, f.height),
            Frame::Page(f) => (f.width, f.height),
        }
    }

    /// Returns the preview pixels per printer dot across the media.
    fn scale(&self) -> f64 {
        match self {
            Frame::Tape(f) => f.s,
            Frame::Page(f) => f.s,
        }
    }

    /// Returns the preview pixels a box in canvas dots covers: x0, y0, x1,
    /// y1 exclusive; at least one pixel per axis. Rotation turns the
    /// content inside the box, not the box.
    fn pixels(&self, b: &DotBounds) -> [i64; 4] {
        let (sx, sy, top) = match self {
            Frame::Tape(f) => (f.sx, f.s, f.top as i64),
            Frame::Page(f) => (f.s, f.s, 0),
        };
        let edge = |dots: i64, s: f64| (dots as f64 * s).round() as i64;
        let (x0, y0) = (edge(b.x0, sx), top + edge(b.y0, sy));
        [
            x0,
            y0,
            edge(b.x1, sx).max(x0 + 1),
            (top + edge(b.y1, sy)).max(y0 + 1),
        ]
    }
}

/// Returns the width in preview pixels of the highlight frame at `scale`
/// pixels per dot: one pixel up to 2 px per dot, so thumbnails show it, and
/// at most three, so it covers little of an enlarged element.
fn highlight_width(scale: f64) -> i64 {
    ((scale / 2.0).round() as i64).clamp(1, 3)
}

/// Draws the highlight of an element with missing values over its box `b`
/// on `img`, which shows `window` of the preview image `frame`.
fn highlight(img: &mut RgbaImage, window: PixelRect, frame: &Frame<'_>, b: &DotBounds) {
    let [x0, y0, x1, y1] = frame.pixels(b);
    let (w, h) = frame.size();
    let line = highlight_width(frame.scale());
    let end = |start: i64, len: usize| start + len as i64;
    let xs = x0.max(window.x).max(0)..x1.min(end(window.x, window.width)).min(w.into());
    let ys = y0.max(window.y).max(0)..y1.min(end(window.y, window.height)).min(h.into());
    for y in ys {
        let edge_row = y < y0 + line || y >= y1 - line;
        for x in xs.clone() {
            let edge = edge_row || x < x0 + line || x >= x1 - line;
            let c = if edge { MISSING_FRAME } else { MISSING_FILL };
            blend(img, (x - window.x) as u32, (y - window.y) as u32, c);
        }
    }
}

/// Returns the smallest range `start..end` that holds every value of
/// `v`; `None` when all are `None`.
fn bounds(v: &[Option<i64>]) -> Option<(i64, i64)> {
    let mut it = v.iter().flatten();
    let first = *it.next()?;
    let (lo, hi) = it.fold((first, first), |(a, b), &x| (a.min(x), b.max(x)));
    Some((lo, hi + 1))
}

/// Returns, row by row, the coverage of the canvas pixel each window
/// column and row maps to (`None`: no ink), read from a raster of the
/// smallest rectangle that holds them all.
fn sample(
    cols: &[Option<i64>],
    rows: &[Option<i64>],
    raster: impl FnOnce(PixelRect) -> Result<Coverage, RenderError>,
) -> Result<Vec<u8>, RenderError> {
    let mut out = vec![0; cols.len() * rows.len()];
    let (Some(xs), Some(ys)) = (bounds(cols), bounds(rows)) else {
        return Ok(out);
    };
    let cov = raster(PixelRect {
        x: xs.0,
        y: ys.0,
        width: (xs.1 - xs.0) as usize,
        height: (ys.1 - ys.0) as usize,
    })?;
    for (y, row) in rows.iter().enumerate() {
        let Some(row) = row else { continue };
        for (x, col) in cols.iter().enumerate() {
            if let Some(col) = col {
                out[y * cols.len() + x] = cov.get((col - xs.0) as usize, (row - ys.0) as usize);
            }
        }
    }
    Ok(out)
}

/// Returns `bg` with `ink` laid over it at coverage `c`.
fn mix(bg: Rgba<u8>, ink: [u8; 3], c: u8) -> Rgba<u8> {
    let c = u32::from(c);
    let ch = |b: u8, i: u8| ((u32::from(b) * (255 - c) + u32::from(i) * c + 127) / 255) as u8;
    Rgba([ch(bg[0], ink[0]), ch(bg[1], ink[1]), ch(bg[2], ink[2]), 255])
}

impl Scene {
    fn frame(&self, s: f64) -> Frame<'_> {
        match self.geometry() {
            LabelGeometry::Tape(g) => Frame::Tape(TapeFrame::new(g, self.size_dots().0, s)),
            LabelGeometry::Page(g) => Frame::Page(PageFrame::new(g, s)),
        }
    }

    /// Returns the size of the scene's preview image at `scale` preview
    /// pixels per printer dot across the tape or page, as [`preview`]
    /// sizes it.
    pub fn preview_size(&self, scale: RasterScale) -> (u32, u32) {
        self.frame(scale.px_per_dot()).size()
    }

    /// Draws the whole preview image at `scale` like [`Scene::preview`]
    /// and lays `overlays` over it, with `bounds` the element boxes of
    /// the label. Rasterizes at the preview scale in
    /// [`PreviewMode::Smooth`], never the full print raster.
    pub fn preview_image(
        &self,
        rasterizer: &mut Rasterizer,
        scale: RasterScale,
        mode: PreviewMode,
        overlays: Overlays,
        bounds: &[ElementBounds],
    ) -> Result<RgbaImage, RenderError> {
        let frame = self.frame(scale.px_per_dot());
        let (width, height) = frame.size();
        let window = PixelRect {
            x: 0,
            y: 0,
            width: width as usize,
            height: height as usize,
        };
        let mut img = self.preview(rasterizer, scale, window, mode)?;
        draw_overlays(&mut img, &frame, bounds, overlays);
        Ok(img)
    }

    /// Draws `window` (preview pixels) of the scene's preview image at
    /// `scale` (see [`Scene::preview_size`]): the media colour, or a
    /// checkerboard for clear tape, with the ink as `mode` says. Boxes of
    /// elements with missing values are highlighted: a red frame and a
    /// translucent red fill. Pixels outside the image are transparent.
    /// Fails for windows over [`MAX_RASTER_PIXELS`].
    pub fn preview(
        &self,
        rasterizer: &mut Rasterizer,
        scale: RasterScale,
        window: PixelRect,
        mode: PreviewMode,
    ) -> Result<RgbaImage, RenderError> {
        if window.width.saturating_mul(window.height) > MAX_RASTER_PIXELS {
            return Err(RenderError::RasterTooLarge {
                width: window.width,
                height: window.height,
                max: MAX_RASTER_PIXELS,
            });
        }
        let frame = self.frame(scale.px_per_dot());
        let (ink, media) = match self.geometry() {
            LabelGeometry::Tape(g) => (
                color_rgb(&g.cassette.material.text_color).unwrap_or(DEFAULT_INK),
                color_rgb(&g.cassette.material.color),
            ),
            LabelGeometry::Page(_) => {
                let m = PaperSpec::material();
                (
                    color_rgb(&m.text_color).unwrap_or(DEFAULT_INK),
                    color_rgb(&m.color),
                )
            }
        };
        let cell = (2.0 * scale.px_per_dot()).round().max(4.0) as u32;
        // Coverage per window pixel; `None` outside the image.
        let coverage = match mode {
            PreviewMode::Dots => self.dots_coverage(rasterizer, &frame, window)?,
            PreviewMode::Smooth => self.smooth_coverage(rasterizer, &frame, scale, window)?,
        };
        let (width, height) = frame.size();
        let mut img = RgbaImage::new(window.width as u32, window.height as u32);
        for (y, row) in coverage.chunks(window.width.max(1)).enumerate() {
            let py = window.y + y as i64;
            for (x, &c) in row.iter().enumerate() {
                let px = window.x + x as i64;
                if px < 0 || py < 0 || px >= i64::from(width) || py >= i64::from(height) {
                    continue;
                }
                let bg = background(media, cell, px as u32, py as u32);
                let colour = match mode {
                    PreviewMode::Dots if c >= INK_THRESHOLD => Rgba([ink[0], ink[1], ink[2], 255]),
                    PreviewMode::Dots => bg,
                    PreviewMode::Smooth => mix(bg, ink, c),
                };
                img.put_pixel(x as u32, y as u32, colour);
            }
        }
        for (group, _) in self.incomplete() {
            highlight(&mut img, window, &frame, &group.bounds());
        }
        Ok(img)
    }

    /// Returns the print coverage of each window pixel's dot, row by row:
    /// the design-grid raster of the dots the window shows.
    fn dots_coverage(
        &self,
        rasterizer: &mut Rasterizer,
        frame: &Frame<'_>,
        window: PixelRect,
    ) -> Result<Vec<u8>, RenderError> {
        let xs = window.x..window.x + window.width as i64;
        let ys = window.y..window.y + window.height as i64;
        // Dot of a preview column and row, with the arithmetic of
        // `tape_preview` and `page_preview`; `None` where no ink can be.
        let (cols, rows): (Vec<Option<i64>>, Vec<Option<i64>>) = match *frame {
            Frame::Tape(TapeFrame {
                sx,
                s,
                top,
                lines,
                pins,
                ..
            }) => (
                xs.map(|px| {
                    let line = (px as f64 / sx) as usize;
                    (px >= 0 && line < lines).then_some(line as i64)
                })
                .collect(),
                ys.map(|py| {
                    let rel = py as f64 - top;
                    let row = (rel / s) as usize;
                    (rel >= 0.0 && row < pins).then_some(row as i64)
                })
                .collect(),
            ),
            Frame::Page(PageFrame {
                s, dots, content, ..
            }) => {
                let dot = |p: i64, size: usize, lo: usize, hi: usize| {
                    let d = ((p as f64 / s) as usize).min(size - 1);
                    (p >= 0 && (lo..hi).contains(&d)).then_some(d as i64)
                };
                (
                    xs.map(|px| dot(px, dots.0, content.0, content.2)).collect(),
                    ys.map(|py| dot(py, dots.1, content.1, content.3)).collect(),
                )
            }
        };
        sample(&cols, &rows, |rect| {
            rasterizer.rasterize(self, RasterScale::DESIGN, Some(rect))
        })
    }

    /// Returns the coverage of each window pixel at the preview scale, row
    /// by row, with images in grey levels.
    fn smooth_coverage(
        &self,
        rasterizer: &mut Rasterizer,
        frame: &Frame<'_>,
        scale: RasterScale,
        window: PixelRect,
    ) -> Result<Vec<u8>, RenderError> {
        let xs = window.x..window.x + window.width as i64;
        let ys = window.y..window.y + window.height as i64;
        let edge = |dots: usize, s: f64| (dots as f64 * s).round() as i64;
        // Canvas pixel of a preview column and row; `None` where no ink
        // can be.
        let (cols, rows): (Vec<Option<i64>>, Vec<Option<i64>>) = match *frame {
            Frame::Tape(TapeFrame {
                s,
                sx,
                top,
                lines,
                pins,
                ..
            }) => {
                let (cw, ch) = (edge(lines, s), edge(pins, s));
                // Canvas x runs at `s` per raster line, the preview at `sx`.
                let k = s / sx;
                (
                    xs.map(|px| {
                        let x = (px as f64 * k).floor() as i64;
                        (0..cw).contains(&x).then_some(x)
                    })
                    .collect(),
                    ys.map(|py| {
                        let y = py - top as i64;
                        (0..ch).contains(&y).then_some(y)
                    })
                    .collect(),
                )
            }
            Frame::Page(PageFrame { s, content, .. }) => {
                let (x0, y0) = (edge(content.0, s), edge(content.1, s));
                let (x1, y1) = (edge(content.2, s), edge(content.3, s));
                (
                    xs.map(|px| (x0..x1).contains(&px).then_some(px)).collect(),
                    ys.map(|py| (y0..y1).contains(&py).then_some(py)).collect(),
                )
            }
        };
        sample(&cols, &rows, |rect| {
            rasterizer.rasterize_as(self, scale, Some(rect), RasterMode::Smooth)
        })
    }
}

impl ScenePage<'_> {
    /// Returns the size of the page's preview image at `scale` preview
    /// pixels per printer dot.
    pub fn preview_size(&self, scale: RasterScale) -> (u32, u32) {
        Frame::Page(PageFrame::new(self.geometry(), scale.px_per_dot())).size()
    }

    /// Draws the page in the design view: white paper with the preview of
    /// every scene ([`Scene::preview`]) in place, elements with missing
    /// values highlighted. Corners round to whole preview pixels, so at
    /// fractional scales a scene may lie up to half a pixel off. Fails for
    /// images over [`MAX_RASTER_PIXELS`].
    pub fn preview(
        &self,
        rasterizer: &mut Rasterizer,
        scale: RasterScale,
        mode: PreviewMode,
    ) -> Result<RgbaImage, RenderError> {
        let (width, height) = self.preview_size(scale);
        let max = MAX_RASTER_PIXELS;
        if (width as usize).saturating_mul(height as usize) > max {
            return Err(RenderError::RasterTooLarge {
                width: width as usize,
                height: height as usize,
                max,
            });
        }
        let paper = color_rgb(&PaperSpec::material().color);
        let mut img = RgbaImage::from_pixel(width, height, background(paper, 1, 0, 0));
        let px = |dots: usize| (dots as f64 * scale.px_per_dot()).round() as u32;
        for placed in self.scenes() {
            let part =
                placed
                    .scene
                    .preview_image(rasterizer, scale, mode, Overlays::default(), &[])?;
            let (x0, y0) = (px(placed.corner.x), px(placed.corner.y));
            for (x, y, p) in part.enumerate_pixels() {
                let Some(to) = img.get_pixel_mut_checked(x0 + x, y0 + y) else {
                    continue;
                };
                // The darker value: paper of a scene keeps what lies below,
                // as ink adds up in the print.
                for (d, s) in to.0.iter_mut().zip(p.0) {
                    *d = (*d).min(s);
                }
            }
        }
        Ok(img)
    }
}

impl SheetLayout {
    /// Outlines every label of the sheet, used or not, on `img`, the
    /// [`ScenePage::preview`] of [`SheetLayout::page`] at `scale`. Draws
    /// nothing where a label covers fewer than two preview pixels per axis:
    /// the outlines would fill the sheet.
    pub fn outline_labels(&self, img: &mut RgbaImage, scale: RasterScale) {
        let s = scale.px_per_dot();
        let (width, height) = Frame::Page(PageFrame::new(&self.label(), s)).size();
        if width < 2 || height < 2 {
            return;
        }
        let px = |dots: usize| (dots as f64 * s).round() as u32;
        let grid = self.grid();
        for row in 0..grid.rows.get() {
            for column in 0..grid.columns.get() {
                let Some(corner) = self.corner(column, row) else {
                    continue;
                };
                let (x, y) = (px(corner.x), px(corner.y));
                outline(img, (x, y), (x + width - 1, y + height - 1), LABEL_OUTLINE);
            }
        }
    }
}

/// Encodes an image as PNG.
pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, RenderError> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| RenderError::Png(e.to_string()))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::builtin_products;

    fn material(text_color: Color, color: Color) -> Material {
        Material {
            color,
            text_color,
            ..Material::default()
        }
    }

    #[test]
    fn catalogue_colours_have_a_value() {
        for p in builtin_products() {
            for c in [&p.tape_color, &p.text_color] {
                if let Color::Other(name) = c {
                    assert!(
                        other_rgb(name).is_some(),
                        "{}: no colour for `{name}`",
                        p.code
                    );
                }
                if !matches!(c, Color::Clear | Color::MatteClear) {
                    assert!(color_rgb(c).is_some(), "{}: `{c}` has no colour", p.code);
                }
            }
        }
    }

    #[test]
    fn unknown_name_is_grey() {
        assert_eq!(color_rgb(&Color::Other("mint".into())), Some(FALLBACK_RGB));
    }

    #[test]
    fn codes_invert_on_tape_darker_than_ink() {
        let inverted = [
            (Color::White, Color::Black),
            (Color::Gold, Color::Black),
            (Color::White, Color::Red),
            (Color::Gold, Color::Navy),
            (Color::Gold, Color::Other("wine red".into())),
            (Color::White, Color::Clear),
            (Color::Gold, Color::MatteClear),
        ];
        for (ink, tape) in inverted {
            assert!(
                inverts_codes(&material(ink.clone(), tape.clone())),
                "{ink} on {tape}"
            );
        }
        let normal = [
            (Color::Black, Color::White),
            (Color::Black, Color::Clear),
            (Color::Blue, Color::MatteClear),
            (Color::Blue, Color::White),
            (Color::Black, Color::Yellow),
        ];
        for (ink, tape) in normal {
            assert!(
                !inverts_codes(&material(ink.clone(), tape.clone())),
                "{ink} on {tape}"
            );
        }
    }
}
