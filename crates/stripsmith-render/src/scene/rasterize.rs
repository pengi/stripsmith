//! Raster backend: draws a [`Scene`] into an 8-bit coverage buffer.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::{CacheKeyFlags, SubpixelBin};
use swash::scale::image::{Content, Image};
use swash::scale::outline::Outline;
use swash::scale::{Render, ScaleContext, Scaler, Source, StrikeWith};
use swash::zeno::{Angle, Command, Format, PathData, Transform as ZenoTransform, Vector};
use tiny_skia::{FillRule, Paint, Pixmap, Stroke, Transform};

use super::{
    GlyphRun, Group, ImageItem, Item, MAX_RASTER_PIXELS, Modules, PathItem, PathPaint, PixelRect,
    RasterMode, RasterScale, Scene,
};
use crate::issue::RenderError;
use crate::raster::{Coverage, DotBounds};
use crate::{MAX_CONTENT_DOTS, picture};

/// Glyph images kept before the cache starts over; a few zoom levels of a
/// page of text.
const MAX_CACHED_GLYPHS: usize = 8192;

/// Largest font size, in pixels, drawn from cached glyph images on a
/// raster finer than the design grid. Larger text, as in a zoomed-in
/// vector page, draws its outlines inside the window: a glyph image there
/// takes megabytes.
const MAX_GLYPH_IMAGE_PX: f32 = 512.0;

/// Raster backend. Holds the glyph scaler and a glyph image cache; keep
/// one per thread and reuse it.
#[derive(Default)]
pub struct Rasterizer {
    context: ScaleContext,
    glyphs: HashMap<GlyphKey, Option<Image>>,
}

impl std::fmt::Debug for Rasterizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rasterizer")
            .field("cached_glyphs", &self.glyphs.len())
            .finish_non_exhaustive()
    }
}

/// Identity of a glyph image. The font is compared by address; holding
/// the `Arc` keeps the address from being reused while cached.
#[derive(Clone)]
pub(super) struct GlyphKey {
    pub(super) font: Arc<cosmic_text::Font>,
    pub(super) glyph: u16,
    pub(super) size_bits: u32,
    pub(super) x_bin: SubpixelBin,
    pub(super) weight: u16,
    pub(super) flags: CacheKeyFlags,
}

impl PartialEq for GlyphKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.font, &other.font)
            && (
                self.glyph,
                self.size_bits,
                self.x_bin,
                self.weight,
                self.flags,
            ) == (
                other.glyph,
                other.size_bits,
                other.x_bin,
                other.weight,
                other.flags,
            )
    }
}

impl Eq for GlyphKey {}

impl std::hash::Hash for GlyphKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.font).hash(state);
        (
            self.glyph,
            self.size_bits,
            self.x_bin,
            self.weight,
            self.flags,
        )
            .hash(state);
    }
}

/// Maps content coordinates of one group into its buffer: content point
/// `p` lands on `p · scale - offset`.
#[derive(Debug, Clone, Copy)]
struct Place {
    scale: f64,
    /// Content pixel of the buffer's top-left corner.
    offset: (i64, i64),
    /// Content box at this scale, in pixels.
    content: (usize, usize),
    mode: RasterMode,
}

impl Place {
    /// Returns a content edge in content pixels (not offset).
    fn edge(&self, dots: i64) -> i64 {
        scale_edge(dots, self.scale)
    }
}

/// Where and how [`Rasterizer::draw_group`] draws.
#[derive(Debug, Clone, Copy)]
struct At {
    scale: f64,
    /// Canvas pixels to draw; all of each group for `None`.
    visible: Option<Edges>,
    /// Output buffer's rectangle in canvas pixels.
    target: PixelRect,
    mode: RasterMode,
}

/// Returns the pixel of a whole-dot edge at `scale`. Exact at scale 1.
fn scale_edge(dots: i64, scale: f64) -> i64 {
    (dots as f64 * scale).round() as i64
}

impl Rasterizer {
    /// Returns a rasterizer with an empty glyph cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Rasterizes `scene` at `scale` as printed ([`RasterMode::Print`]).
    /// With a window, returns only those pixels (blank outside the
    /// canvas); without one, the whole canvas. Fails for rasters over
    /// [`MAX_RASTER_PIXELS`].
    pub fn rasterize(
        &mut self,
        scene: &Scene,
        scale: RasterScale,
        window: Option<PixelRect>,
    ) -> Result<Coverage, RenderError> {
        self.rasterize_as(scene, scale, window, RasterMode::Print)
    }

    /// Rasterizes `scene` like [`Rasterizer::rasterize`], drawing images
    /// as `mode` says.
    pub fn rasterize_as(
        &mut self,
        scene: &Scene,
        scale: RasterScale,
        window: Option<PixelRect>,
        mode: RasterMode,
    ) -> Result<Coverage, RenderError> {
        let target = window.unwrap_or_else(|| canvas_rect(scene, scale.px_per_dot()));
        if target.width.saturating_mul(target.height) > MAX_RASTER_PIXELS {
            return Err(RenderError::RasterTooLarge {
                width: target.width,
                height: target.height,
                max: MAX_RASTER_PIXELS,
            });
        }
        Ok(self.draw(scene, scale.px_per_dot(), window, mode))
    }

    /// Rasterizes the whole canvas at the design grid: the print raster.
    pub(crate) fn rasterize_design(&mut self, scene: &Scene) -> Coverage {
        self.draw(scene, 1.0, None, RasterMode::Print)
    }

    fn draw(
        &mut self,
        scene: &Scene,
        scale: f64,
        window: Option<PixelRect>,
        mode: RasterMode,
    ) -> Coverage {
        let full = canvas_rect(scene, scale);
        let target = window.unwrap_or(full);
        let mut canvas = Coverage::new(target.width, target.height);
        // Without a window every group draws whole, as the print raster's
        // element buffers always did; parts past the canvas clip when
        // composited.
        let visible = match window {
            None => None,
            Some(w) => match intersect(rect_edges(&full), rect_edges(&w)) {
                Some(v) => Some(v),
                None => return canvas,
            },
        };
        let at = At {
            scale,
            visible,
            target,
            mode,
        };
        for group in &scene.groups {
            self.draw_group(group, at, &mut canvas);
        }
        canvas
    }

    /// Draws the part of `group` inside `at.visible` and composites it
    /// into `canvas`, which starts at the corner of `at.target`.
    fn draw_group(&mut self, group: &Group, at: At, canvas: &mut Coverage) {
        let At {
            scale,
            visible,
            target,
            mode,
        } = at;
        let b = group.bounds;
        let px = DotBounds {
            x0: scale_edge(b.x0, scale),
            y0: scale_edge(b.y0, scale),
            x1: scale_edge(b.x1, scale),
            y1: scale_edge(b.y1, scale),
            rotation: b.rotation,
        };
        let whole = (px.x0, px.y0, px.x1, px.y1);
        let Some(shown) = visible.map_or(Some(whole), |v| intersect(whole, v)) else {
            return;
        };
        let (u0, v0, u1, v1) = px.content_rect(shown);
        let mut buffer = Coverage::new((u1 - u0) as usize, (v1 - v0) as usize);
        let place = Place {
            scale,
            offset: (u0, v0),
            content: px.content_size(),
            mode,
        };
        self.draw_items(group.items(), place, &mut buffer);
        for v in 0..buffer.height() {
            for (u, &c) in buffer.row(v).iter().enumerate() {
                if c != 0 {
                    let (x, y) = px.to_canvas(u0 + u as i64, v0 + v as i64);
                    canvas.blend(x - target.x, y - target.y, c);
                }
            }
        }
    }

    fn draw_items(&mut self, items: &[Item], place: Place, buffer: &mut Coverage) {
        for item in items {
            match item {
                Item::Glyphs(run) => self.draw_glyphs(run, place, buffer),
                Item::Path(path) => draw_path(path, place, buffer),
                Item::Modules(modules) => draw_modules(modules, place, buffer),
                Item::Image(image) => draw_image(image, place, buffer),
            }
        }
    }

    /// Draws `items` into `cov` as their content box at the design grid.
    #[cfg(test)]
    pub(crate) fn draw_content(&mut self, items: &[Item], cov: &mut Coverage) {
        let place = Place {
            scale: 1.0,
            offset: (0, 0),
            content: (cov.width(), cov.height()),
            mode: RasterMode::Print,
        };
        self.draw_items(items, place, cov);
    }

    fn draw_glyphs(&mut self, run: &GlyphRun, place: Place, buffer: &mut Coverage) {
        let s = place.scale;
        // f32 -> f64 -> f32 round trips are exact at scale 1.
        let size = (f64::from(run.size_px) * s) as f32;
        let clip = (
            place.edge(run.clip.x0),
            place.edge(run.clip.y0),
            place.edge(run.clip.x1),
            place.edge(run.clip.y1),
        );
        if place.scale > 1.0 && size > MAX_GLYPH_IMAGE_PX {
            self.draw_large_glyphs(run, size, clip, place, buffer);
            return;
        }
        let (ox, oy) = place.offset;
        for glyph in &run.glyphs {
            // Same binning as cosmic-text's `LayoutGlyph::physical`: quarter
            // pixels across, whole pixels down.
            let (x, x_bin) = SubpixelBin::new((f64::from(glyph.x) * s) as f32);
            let y = ((f64::from(glyph.y) * s) as f32).trunc() as i32;
            let key = GlyphKey {
                font: Arc::clone(&run.face.font),
                glyph: glyph.id,
                size_bits: size.to_bits(),
                x_bin,
                weight: run.face.weight.0,
                flags: run.face.flags,
            };
            let Some(image) = self.glyph_image(key) else {
                continue;
            };
            let p = image.placement;
            let (left, top) = (i64::from(x + p.left), i64::from(y - p.top));
            let alpha_at = |i: usize| match image.content {
                Content::Mask => Some(image.data[i]),
                Content::Color => Some(image.data[i * 4 + 3]),
                Content::SubpixelMask => None,
            };
            for row in 0..p.height as usize {
                let cy = top + row as i64;
                if cy < clip.1 || cy >= clip.3 {
                    continue;
                }
                for col in 0..p.width as usize {
                    let cx = left + col as i64;
                    if cx < clip.0 || cx >= clip.2 {
                        continue;
                    }
                    if let Some(a) = alpha_at(row * p.width as usize + col) {
                        buffer.blend(cx - ox, cy - oy, a);
                    }
                }
            }
        }
    }

    /// Draws the outlines of a run of `size` pixels clipped to the buffer,
    /// without glyph images. Colour fonts draw their plain outlines.
    fn draw_large_glyphs(
        &mut self,
        run: &GlyphRun,
        size: f32,
        clip: Edges,
        place: Place,
        buffer: &mut Coverage,
    ) {
        let (ox, oy) = place.offset;
        let (w, h) = (buffer.width(), buffer.height());
        let shown = (ox, oy, ox + w as i64, oy + h as i64);
        let Some(shown) = intersect(shown, clip) else {
            return;
        };
        let (sw, sh) = ((shown.2 - shown.0) as u32, (shown.3 - shown.1) as u32);
        let face = &run.face;
        let mut scaler = glyph_scaler(
            &mut self.context,
            &face.font,
            size,
            face.weight.0,
            face.flags,
        );
        for glyph in &run.glyphs {
            let Some(mut outline) = scaler.scale_outline(glyph.id) else {
                continue;
            };
            if let Some(t) = fake_italic(face.flags) {
                outline.transform(&t);
            }
            // Pen position in the pixmap, as the glyph images round it.
            let (x, x_bin) = SubpixelBin::new((f64::from(glyph.x) * place.scale) as f32);
            let y = (f64::from(glyph.y) * place.scale).trunc() as i64;
            let dx = (i64::from(x) - shown.0) as f32 + glyph_offset(x_bin, face.flags);
            let dy = (y - shown.1) as f32;
            let b = outline.bounds();
            if b.max.x + dx < 0.0
                || b.min.x + dx > sw as f32
                || dy - b.min.y < 0.0
                || dy - b.max.y > sh as f32
            {
                continue;
            }
            let Some(path) = outline_path(&outline, dx, dy) else {
                continue;
            };
            let Some(mut pm) = Pixmap::new(sw, sh) else {
                return;
            };
            pm.fill_path(
                &path,
                &ink(),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
            buffer.blend_pixmap(&pm, (shown.0 - ox, shown.1 - oy));
        }
    }

    fn glyph_image(&mut self, key: GlyphKey) -> Option<&Image> {
        if self.glyphs.len() >= MAX_CACHED_GLYPHS && !self.glyphs.contains_key(&key) {
            self.glyphs.clear();
        }
        let context = &mut self.context;
        self.glyphs
            .entry(key)
            .or_insert_with_key(|key| render_glyph(context, key))
            .as_ref()
    }
}

/// Returns the outline (y up) with its origin at (`dx`, `dy`), y down;
/// `None` when it is empty.
fn outline_path(outline: &Outline, dx: f32, dy: f32) -> Option<tiny_skia::Path> {
    let mut path = tiny_skia::PathBuilder::new();
    for command in outline.path().commands() {
        match command {
            Command::MoveTo(p) => path.move_to(p.x + dx, dy - p.y),
            Command::LineTo(p) => path.line_to(p.x + dx, dy - p.y),
            Command::QuadTo(c, p) => path.quad_to(c.x + dx, dy - c.y, p.x + dx, dy - p.y),
            Command::CurveTo(a, b, p) => {
                path.cubic_to(a.x + dx, dy - a.y, b.x + dx, dy - b.y, p.x + dx, dy - p.y)
            }
            Command::Close => path.close(),
        }
    }
    path.finish()
}

/// Returns the antialiased black paint of paths and outlines.
fn ink() -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    paint.anti_alias = true;
    paint
}

/// Returns the glyph scaler of a face at `size` content pixels, set up as
/// cosmic-text's `SwashCache` sets it up: hinting unless disabled, and
/// the `wght` axis of variable fonts at the face's weight.
pub(super) fn glyph_scaler<'a>(
    context: &'a mut ScaleContext,
    font: &'a cosmic_text::Font,
    size: f32,
    weight: u16,
    flags: CacheKeyFlags,
) -> Scaler<'a> {
    let font = font.as_swash();
    let wght = swash::Tag::from_be_bytes(*b"wght");
    let mut builder = context
        .builder(font)
        .size(size)
        .hint(!flags.contains(CacheKeyFlags::DISABLE_HINTING));
    if let Some(axis) = font.variations().find_by_tag(wght) {
        let weight = f32::from(weight).clamp(axis.min_value(), axis.max_value());
        builder = builder.normalized_coords(font.variations().normalized_coords([(wght, weight)]));
    }
    builder.build()
}

/// Returns the horizontal offset a glyph image renders at: its subpixel
/// bin, whole pixels for pixel fonts.
pub(super) fn glyph_offset(x_bin: SubpixelBin, flags: CacheKeyFlags) -> f32 {
    if flags.contains(CacheKeyFlags::PIXEL_FONT) {
        x_bin.as_float().round()
    } else {
        x_bin.as_float()
    }
}

/// Returns the slant of synthesized italics, as cosmic-text draws them.
pub(super) fn fake_italic(flags: CacheKeyFlags) -> Option<ZenoTransform> {
    flags
        .contains(CacheKeyFlags::FAKE_ITALIC)
        .then(|| ZenoTransform::skew(Angle::from_degrees(14.0), Angle::from_degrees(0.0)))
}

/// Renders a glyph image as cosmic-text's `SwashCache` does, so glyphs
/// match those measured while shaping.
pub(super) fn render_glyph(context: &mut ScaleContext, key: &GlyphKey) -> Option<Image> {
    let mut scaler = glyph_scaler(
        context,
        &key.font,
        f32::from_bits(key.size_bits),
        key.weight,
        key.flags,
    );
    Render::new(&[
        Source::ColorOutline(0),
        Source::ColorBitmap(StrikeWith::BestFit),
        Source::Outline,
    ])
    .format(Format::Alpha)
    .offset(Vector::new(glyph_offset(key.x_bin, key.flags), 0.0))
    .transform(fake_italic(key.flags))
    .render(&mut scaler, key.glyph)
}

/// Largest content box, in pixels, a path draws whole when only part of
/// it shows.
const PATH_WHOLE_PIXELS: usize = 1 << 22;

/// Pixels a path pixmap reaches past its buffer on each side when the
/// content box is too large to draw whole.
const PATH_MARGIN: i64 = 16;

/// Draws a path into a pixmap and composites its alpha into the buffer.
///
/// tiny-skia works in `f32` and clips at the pixmap edge, so moving a path
/// by whole pixels can change antialiased edge pixels. The pixmap
/// therefore covers the whole content box, as the whole raster draws it,
/// up to [`PATH_WHOLE_PIXELS`]. Larger boxes, such as a zoomed-in page
/// frame, draw only the buffer plus [`PATH_MARGIN`]; their edge pixels can
/// differ from the whole raster by a few coverage steps.
fn draw_path(item: &PathItem, place: Place, buffer: &mut Coverage) {
    let (ox, oy) = place.offset;
    let (cw, ch) = (place.content.0 as i64, place.content.1 as i64);
    let (x0, y0, x1, y1) = if place.content.0.saturating_mul(place.content.1) <= PATH_WHOLE_PIXELS {
        (0, 0, cw, ch)
    } else {
        (
            (ox - PATH_MARGIN).max(0),
            (oy - PATH_MARGIN).max(0),
            (ox + buffer.width() as i64 + PATH_MARGIN).min(cw),
            (oy + buffer.height() as i64 + PATH_MARGIN).min(ch),
        )
    };
    let Some(mut pm) = Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32) else {
        return;
    };
    let s = place.scale as f32;
    let path = if place.scale == 1.0 && (x0, y0) == (0, 0) {
        Cow::Borrowed(&item.path)
    } else {
        let ts = Transform::from_row(s, 0.0, 0.0, s, -x0 as f32, -y0 as f32);
        match item.path.clone().transform(ts) {
            Some(p) => Cow::Owned(p),
            None => return,
        }
    };
    let paint = ink();
    match item.paint {
        PathPaint::Fill => {
            pm.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        PathPaint::Stroke { width, cap } => {
            let stroke = Stroke {
                width: (f64::from(width) * place.scale) as f32,
                line_cap: cap,
                ..Stroke::default()
            };
            pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
    buffer.blend_pixmap(&pm, (x0 - ox, y0 - oy));
}

fn draw_modules(modules: &Modules, place: Place, buffer: &mut Coverage) {
    let (ox, oy) = place.offset;
    let (w, h) = (buffer.width() as i64, buffer.height() as i64);
    for r in &modules.rects {
        let x0 = (place.edge(r.x0) - ox).clamp(0, w);
        let x1 = (place.edge(r.x1) - ox).clamp(0, w);
        let y0 = (place.edge(r.y0) - oy).clamp(0, h);
        let y1 = (place.edge(r.y1) - oy).clamp(0, h);
        for y in y0..y1 {
            for x in x0..x1 {
                buffer.set(x as usize, y as usize, 255);
            }
        }
    }
}

/// Largest content box, in pixels, a smooth image draws whole when only
/// part of it shows.
const IMAGE_WHOLE_PIXELS: usize = 1 << 22;

/// Draws an image at its full size at the place's scale, then copies the
/// part inside the buffer: resampling and error diffusion need the whole
/// picture. Dithered for print, grey levels for a smooth preview. Smooth
/// images in boxes over [`IMAGE_WHOLE_PIXELS`] sample only the buffer.
fn draw_image(item: &ImageItem, place: Place, buffer: &mut Coverage) {
    let s = place.scale;
    let p = item.place;
    let placed = (p.0 * s, p.1 * s, p.2 * s, p.3 * s);
    let (cw, ch) = place.content;
    let (ox, oy) = place.offset;
    if place.mode == RasterMode::Smooth && cw.saturating_mul(ch) > IMAGE_WHOLE_PIXELS {
        let placed = (
            placed.0 - ox as f64,
            placed.1 - oy as f64,
            placed.2,
            placed.3,
        );
        if let Some(shade) = picture::shade_part(item, placed, buffer.width(), buffer.height()) {
            set_shade(&shade, (0, 0), buffer);
        }
        return;
    }
    // Holds at the design grid, where element bounds are limited.
    if cw.saturating_mul(ch) > MAX_CONTENT_DOTS {
        return;
    }
    if place.mode == RasterMode::Smooth {
        if let Some(shade) = picture::shade(item, placed, cw, ch) {
            set_shade(&shade, (ox, oy), buffer);
        }
        return;
    }
    let Some(ink) = picture::ink(item, placed, cw, ch) else {
        return;
    };
    for y in 0..ink.h {
        for x in 0..ink.w {
            let on = ink.on[y * ink.w + x] != item.invert;
            let (bx, by) = ((ink.x0 + x) as i64 - ox, (ink.y0 + y) as i64 - oy);
            if bx >= 0 && by >= 0 {
                buffer.set(bx as usize, by as usize, if on { 255 } else { 0 });
            }
        }
    }
}

/// Copies `shade` into `buffer`, whose corner lies at `offset`.
fn set_shade(shade: &picture::Shade, (ox, oy): (i64, i64), buffer: &mut Coverage) {
    for y in 0..shade.h {
        for x in 0..shade.w {
            let (bx, by) = ((shade.x0 + x) as i64 - ox, (shade.y0 + y) as i64 - oy);
            if bx >= 0 && by >= 0 {
                buffer.set(bx as usize, by as usize, shade.coverage[y * shade.w + x]);
            }
        }
    }
}

/// Edges (x0, y0, x1, y1), exclusive at x1 and y1.
type Edges = (i64, i64, i64, i64);

fn rect_edges(r: &PixelRect) -> Edges {
    (r.x, r.y, r.x + r.width as i64, r.y + r.height as i64)
}

fn intersect(a: Edges, b: Edges) -> Option<Edges> {
    let r = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (r.0 < r.2 && r.1 < r.3).then_some(r)
}

/// Returns the whole canvas at `scale`, in target pixels.
fn canvas_rect(scene: &Scene, scale: f64) -> PixelRect {
    let (w, h) = scene.size_dots();
    PixelRect {
        x: 0,
        y: 0,
        width: (scale_edge(w as i64, scale).max(1)) as usize,
        height: (scale_edge(h as i64, scale).max(1)) as usize,
    }
}

impl DotBounds {
    /// Returns the content rectangle (u0, v0, u1, v1) that maps onto the
    /// canvas rectangle `r`, which lies inside the bounds.
    fn content_rect(&self, r: Edges) -> Edges {
        use stripsmith_model::Rotation;
        let (x0, y0, x1, y1) = r;
        match self.rotation {
            Rotation::R0 => (x0 - self.x0, y0 - self.y0, x1 - self.x0, y1 - self.y0),
            Rotation::R90 => (y0 - self.y0, self.x1 - x1, y1 - self.y0, self.x1 - x0),
            Rotation::R180 => (self.x1 - x1, self.y1 - y1, self.x1 - x0, self.y1 - y0),
            Rotation::R270 => (self.y1 - y1, x0 - self.x0, self.y1 - y0, x1 - self.x0),
        }
    }
}
