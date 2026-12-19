//! Text shaping, fit-to-frame sizing and glyph layout.

use std::collections::BTreeSet;

use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, LayoutRun, Metrics, Shaping, Style, SwashCache,
    Weight, Wrap,
};
use stripsmith_model::{AlignH, AlignV, FontRef};

use crate::fonts::{FontStore, ResolvedFont};
use crate::issue::RenderIssueCode;
#[cfg(test)]
use crate::raster::Coverage;
use crate::scene::{ContentRect, Face, Glyph, GlyphRun};

/// Smallest size fit-to-frame shrinks to, in points.
pub(crate) const MIN_FIT_PT: f64 = 1.0;

/// Slack for float comparisons of text extents, in pixels.
const FIT_EPS_PX: f32 = 0.01;

/// Size rule in points.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SizeRule {
    Fixed(f64),
    Fit(f64),
}

/// Axis-aligned box inside a coverage buffer, in pixels.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BoxPx {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub(crate) struct TextSpec<'a> {
    /// Element id for issue messages.
    pub element: &'a str,
    pub content: &'a str,
    pub font: &'a FontRef,
    pub size: SizeRule,
    pub align_h: AlignH,
    pub align_v: AlignV,
    /// Line pitch as a multiple of the font size.
    pub line_spacing: f64,
    pub px_per_pt: f64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TextOutcome {
    /// Size used, in points.
    pub size_pt: f64,
    /// Extent beyond the box (width, height) in pixels; zero or negative
    /// when the text fits.
    pub overflow_px: (f32, f32),
    pub notes: Vec<(RenderIssueCode, String)>,
}

struct Measure {
    /// Advance width of the longest line.
    advance: f32,
    /// How far ink reaches left of the aligned line start and right of the
    /// aligned line end, over all lines; zero or more.
    overhang: (f32, f32),
    height: f32,
    ascent_px: f32,
    pitch: f32,
}

impl Measure {
    /// Returns the width that holds every line's ink at any alignment.
    fn width(&self) -> f32 {
        self.overhang.0 + self.advance + self.overhang.1
    }
}

struct Shaper {
    buffer: Buffer,
    spacing: f32,
    px_per_pt: f32,
    lines: usize,
    fallback_face: cosmic_text::fontdb::ID,
}

impl Shaper {
    fn measure(&mut self, store: &mut FontStore, pt: f64) -> Measure {
        let px = (pt as f32) * self.px_per_pt;
        let pitch = px * self.spacing;
        self.buffer
            .set_metrics(Metrics::new(px.max(0.01), pitch.max(0.01)));
        self.buffer.shape_until_scroll(&mut store.system, false);
        let mut advance: f32 = 0.0;
        let mut overhang = (0.0_f32, 0.0_f32);
        let mut faces = BTreeSet::new();
        for run in self.buffer.layout_runs() {
            advance = advance.max(run.line_w);
            faces.extend(run.glyphs.iter().map(|g| g.font_id));
            if let Some((left, right)) = line_ink(&mut store.system, &mut store.swash, &run) {
                overhang.0 = overhang.0.max(-left);
                overhang.1 = overhang.1.max(right - run.line_w);
            }
        }
        if faces.is_empty() {
            faces.insert(self.fallback_face);
        }
        let (mut asc, mut desc) = (0.0_f32, 0.0_f32);
        for id in faces {
            let (a, d) = store.em_metrics(id);
            asc = asc.max(a);
            desc = desc.max(d);
        }
        // The first and last line take the font's full ascent and descent so
        // accents and descenders stay inside the bounds; lines in between
        // advance by the pitch.
        let height = (self.lines.saturating_sub(1) as f32) * pitch + (asc + desc) * px;
        Measure {
            advance,
            overhang,
            height,
            ascent_px: asc * px,
            pitch,
        }
    }
}

/// Returns the columns a line's glyphs ink, from the first inked column to
/// one past the last, relative to the line's pen origin; `None` for lines
/// without ink.
///
/// Script exit strokes, italics and negative side bearings put ink outside
/// the advance, so the advance alone does not bound what is drawn. A line
/// drawn from a whole-pixel origin inks exactly these columns; from a
/// fractional origin, subpixel positioning moves them by under a pixel.
fn line_ink(
    system: &mut FontSystem,
    swash: &mut SwashCache,
    run: &LayoutRun<'_>,
) -> Option<(f32, f32)> {
    run.glyphs
        .iter()
        .filter(|g| g.glyph_id != 0)
        .filter_map(|g| {
            let physical = g.physical((0.0, 0.0), 1.0);
            let placement = swash
                .get_image(system, physical.cache_key)
                .as_ref()?
                .placement;
            (placement.width > 0).then(|| {
                let left = physical.x + placement.left;
                (left as f32, (left + placement.width as i32) as f32)
            })
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

fn fits(m: &Measure, b: &BoxPx) -> bool {
    m.width() <= b.w + FIT_EPS_PX && m.height <= b.h + FIT_EPS_PX
}

/// Extent of a text block at a fixed size, laid out as [`draw_text`] lays
/// it out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextExtent {
    /// Width in pixels that holds the ink of every line, including ink
    /// outside the glyph advances.
    pub width_px: f32,
    /// From the first line's full ascent to the last line's full descent.
    pub height_px: f32,
    pub ascent_px: f32,
}

impl TextExtent {
    /// Returns the row of the first baseline from the top of a box `area_h`
    /// pixels high, rounded as [`draw_text`] rounds it.
    pub fn first_baseline_px(&self, area_h: f32, align_v: AlignV) -> f32 {
        (block_top(align_v, area_h, self.height_px) + self.ascent_px).round()
    }
}

/// Returns the offset of the text block's top edge in a box `area_h`
/// pixels high.
fn block_top(align_v: AlignV, area_h: f32, height: f32) -> f32 {
    match align_v {
        AlignV::Top => 0.0,
        AlignV::Center => (area_h - height) / 2.0,
        AlignV::Bottom => area_h - height,
    }
}

/// Resolves the font of `spec` and loads its content into a shaper; `None`
/// when no font resolves.
fn shaper(store: &mut FontStore, spec: &TextSpec<'_>) -> Option<(Shaper, ResolvedFont)> {
    let resolved = store.resolve(spec.font, spec.element)?;
    let style = if spec.font.italic {
        Style::Italic
    } else {
        Style::Normal
    };
    let attrs = Attrs::new()
        .family(Family::Name(&resolved.family))
        .weight(Weight(spec.font.weight))
        .style(style);
    let spacing = if spec.line_spacing.is_finite() && spec.line_spacing > 0.0 {
        spec.line_spacing as f32
    } else {
        1.0
    };
    let mut buffer = Buffer::new(&mut store.system, Metrics::new(10.0, 10.0 * spacing));
    buffer.set_wrap(Wrap::None);
    buffer.set_size(None, None);
    buffer.set_text(spec.content, &attrs, Shaping::Advanced, None);
    let lines = buffer.lines.len().max(1);
    let shaper = Shaper {
        buffer,
        spacing,
        px_per_pt: spec.px_per_pt as f32,
        lines,
        fallback_face: resolved.face,
    };
    Some((shaper, resolved))
}

/// Measures `spec` at its fixed size without drawing; `None` for
/// fit-to-frame sizes and when no font resolves.
pub(crate) fn measure_text(store: &mut FontStore, spec: &TextSpec<'_>) -> Option<TextExtent> {
    let SizeRule::Fixed(pt) = spec.size else {
        return None;
    };
    let (mut shaper, _) = shaper(store, spec)?;
    let m = shaper.measure(store, pt);
    Some(TextExtent {
        width_px: m.width(),
        height_px: m.height,
        ascent_px: m.ascent_px,
    })
}

/// Shapes `spec` and lays it out in `area`, clipped to `area`.
pub(crate) fn layout_text(
    store: &mut FontStore,
    area: BoxPx,
    spec: &TextSpec<'_>,
) -> (TextOutcome, Vec<GlyphRun>) {
    layout_text_clipped(store, area, area, spec)
}

/// Shapes `spec`, lays it out in `area` and returns its glyph runs, clipped
/// to `clip`.
fn layout_text_clipped(
    store: &mut FontStore,
    area: BoxPx,
    clip: BoxPx,
    spec: &TextSpec<'_>,
) -> (TextOutcome, Vec<GlyphRun>) {
    let mut out = TextOutcome::default();
    let mut runs: Vec<GlyphRun> = Vec::new();
    let Some((mut shaper, resolved)) = shaper(store, spec) else {
        out.notes.push((
            RenderIssueCode::NoFonts,
            format!(
                "Missing fonts for `{}`: none installed or embedded",
                spec.element
            ),
        ));
        return (out, runs);
    };
    out.notes.extend(resolved.notes.iter().cloned());

    let size_pt = match spec.size {
        SizeRule::Fixed(pt) => pt,
        SizeRule::Fit(max_pt) => fit_size(store, &mut shaper, &area, max_pt),
    };
    out.size_pt = size_pt;
    let m = shaper.measure(store, size_pt);
    if !spec.content.trim().is_empty() {
        out.overflow_px = (m.width() - area.w, m.height - area.h);
    }

    let top = block_top(spec.align_v, area.h, m.height);
    let clip = ContentRect {
        x0: clip.x.floor() as i64,
        y0: clip.y.floor() as i64,
        x1: (clip.x + clip.w).ceil() as i64,
        y1: (clip.y + clip.h).ceil() as i64,
    };
    let mut fallback = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let FontStore { system, .. } = store;
    // Lines align inside the box less the overhangs, so ink outside the
    // advances stays inside the box.
    let (left, right) = m.overhang;
    let inner_w = area.w - left - right;
    for run in shaper.buffer.layout_runs() {
        let dx = left
            + match spec.align_h {
                AlignH::Left => 0.0,
                AlignH::Center => (inner_w - run.line_w) / 2.0,
                AlignH::Right => inner_w - run.line_w,
            };
        let baseline = (area.y + top + m.ascent_px + run.line_i as f32 * m.pitch).round();
        let origin = area.x + dx;
        for glyph in run.glyphs {
            if glyph.glyph_id == 0 {
                if let Some(s) = run.text.get(glyph.start..glyph.end) {
                    missing.insert(s.to_owned());
                }
                continue;
            }
            if glyph.font_id != resolved.face
                && let Some(face) = system.db().face(glyph.font_id)
                && let Some(name) = face.families.first()
                && name.0 != resolved.family
            {
                fallback.insert(name.0.clone());
            }
            let Some(font) = system.get_font(glyph.font_id, glyph.font_weight) else {
                continue;
            };
            // As `LayoutGlyph::physical` at scale 1 computes the pen
            // position; the rasterizer bins and truncates it.
            let placed = Glyph {
                id: glyph.glyph_id,
                x: (glyph.x + glyph.font_size * glyph.x_offset) + origin,
                y: (glyph.y - glyph.font_size * glyph.y_offset) + baseline,
            };
            let face = Face {
                font,
                weight: glyph.font_weight,
                flags: glyph.cache_key_flags,
            };
            match runs.last_mut() {
                Some(r) if r.face.same_as(&face) && r.size_px == glyph.font_size => {
                    r.glyphs.push(placed);
                }
                _ => runs.push(GlyphRun {
                    face,
                    size_px: glyph.font_size,
                    clip,
                    glyphs: vec![placed],
                }),
            }
        }
    }
    if !fallback.is_empty() {
        let used: Vec<String> = fallback.into_iter().map(|f| format!("`{f}`")).collect();
        out.notes.push((
            RenderIssueCode::FontFallback,
            format!(
                "Missing glyphs in `{}` for `{}`, using {}",
                resolved.family,
                spec.element,
                used.join(", ")
            ),
        ));
    }
    if !missing.is_empty() {
        let chars: String = missing.into_iter().collect();
        out.notes.push((
            RenderIssueCode::MissingGlyphs,
            format!(
                "Missing glyphs for `{chars}` in `{}`: no font covers them",
                spec.element
            ),
        ));
    }
    (out, runs)
}

/// Shapes `spec` and draws it into `cov` at the design grid, clipped to
/// `area`.
#[cfg(test)]
pub(crate) fn draw_text(
    store: &mut FontStore,
    cov: &mut Coverage,
    area: BoxPx,
    spec: &TextSpec<'_>,
) -> TextOutcome {
    draw_text_clipped(store, cov, area, area, spec)
}

/// Shapes `spec`, lays it out in `area` and draws it into `cov` at the
/// design grid, clipped to `clip`.
#[cfg(test)]
fn draw_text_clipped(
    store: &mut FontStore,
    cov: &mut Coverage,
    area: BoxPx,
    clip: BoxPx,
    spec: &TextSpec<'_>,
) -> TextOutcome {
    let (out, runs) = layout_text_clipped(store, area, clip, spec);
    let items: Vec<_> = runs.into_iter().map(crate::scene::Item::Glyphs).collect();
    crate::scene::Rasterizer::new().draw_content(&items, cov);
    out
}

/// Largest sample width, in pixels; longer samples are cut.
const MAX_SAMPLE_WIDTH: usize = 2048;

/// Antialiased coverage of one line of text, for font selectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSample {
    pub width: usize,
    pub height: usize,
    /// Coverage per pixel, rows top to bottom, 0 (none) to 255 (full).
    pub alpha: Vec<u8>,
    /// Family drawn; generic names (`sans-serif`) map to an installed one.
    pub family: String,
}

/// Draws `text` on one line at `size_px` in the face `font` resolves to.
/// Returns `None` for unknown families (no fallback face is drawn), empty
/// text and sizes outside 1 to 512 px.
pub(crate) fn draw_sample(
    store: &mut FontStore,
    font: &FontRef,
    text: &str,
    size_px: f32,
) -> Option<FontSample> {
    if text.trim().is_empty() || !(1.0..=512.0).contains(&size_px) {
        return None;
    }
    let resolved = store.resolve(font, "")?;
    if resolved
        .notes
        .iter()
        .any(|(code, _)| *code == RenderIssueCode::UnknownFontFamily)
    {
        return None;
    }
    let style = if font.italic {
        Style::Italic
    } else {
        Style::Normal
    };
    let attrs = Attrs::new()
        .family(Family::Name(&resolved.family))
        .weight(Weight(font.weight))
        .style(style);
    let line = text.lines().next().unwrap_or("");
    let mut buffer = Buffer::new(&mut store.system, Metrics::new(size_px, size_px));
    buffer.set_wrap(Wrap::None);
    buffer.set_size(None, None);
    buffer.set_text(line, &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut store.system, false);
    let (mut line_w, mut ink) = (0.0_f32, (0.0_f32, 0.0_f32));
    for run in buffer.layout_runs() {
        line_w = line_w.max(run.line_w);
        if let Some(span) = line_ink(&mut store.system, &mut store.swash, &run) {
            ink = (ink.0.min(span.0), ink.1.max(span.1));
        }
    }
    // Ink left of the pen origin shifts the line right; ink past the
    // advance widens the image.
    let origin = 1.0 - ink.0;
    let (asc, desc) = store.em_metrics(resolved.face);
    // One pixel of padding keeps antialiased edges inside the image.
    let width = ((line_w.max(ink.1) - ink.0).ceil() as usize + 2).clamp(1, MAX_SAMPLE_WIDTH);
    let height = ((asc + desc) * size_px).ceil() as usize + 2;
    let baseline = (asc * size_px).round() + 1.0;
    let mut alpha = vec![0_u8; width * height];
    let FontStore { system, swash, .. } = store;
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            if glyph.glyph_id == 0 {
                continue;
            }
            let physical = glyph.physical((origin, baseline), 1.0);
            swash.with_pixels(system, physical.cache_key, Color(0xFF00_0000), |x, y, c| {
                let (px, py) = (physical.x + x, physical.y + y);
                if px >= 0 && py >= 0 && (px as usize) < width && (py as usize) < height {
                    let a = &mut alpha[py as usize * width + px as usize];
                    *a = a.saturating_add(c.a());
                }
            });
        }
    }
    Some(FontSample {
        width,
        height,
        alpha,
        family: resolved.family,
    })
}

/// Returns the largest size in steps of 0.1 pt, at most `max_pt`, at which
/// the text fits `area`; [`MIN_FIT_PT`] when nothing fits.
fn fit_size(store: &mut FontStore, shaper: &mut Shaper, area: &BoxPx, max_pt: f64) -> f64 {
    let hi = (max_pt * 10.0).floor() as i64;
    let lo = (MIN_FIT_PT * 10.0) as i64;
    if hi <= lo {
        return max_pt.max(0.1);
    }
    let fits_at = |store: &mut FontStore, shaper: &mut Shaper, tenths: i64| {
        fits(&shaper.measure(store, tenths as f64 / 10.0), area)
    };
    if fits_at(store, shaper, hi) {
        return hi as f64 / 10.0;
    }
    if !fits_at(store, shaper, lo) {
        return MIN_FIT_PT;
    }
    // Invariant: fits at `good`, not at `bad`.
    let (mut good, mut bad) = (lo, hi);
    while bad - good > 1 {
        let mid = (good + bad) / 2;
        if fits_at(store, shaper, mid) {
            good = mid;
        } else {
            bad = mid;
        }
    }
    good as f64 / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::fixture_resources;

    fn spec<'a>(content: &'a str, font: &'a FontRef, size: SizeRule) -> TextSpec<'a> {
        TextSpec {
            element: "text-1",
            content,
            font,
            size,
            align_h: AlignH::Left,
            align_v: AlignV::Center,
            line_spacing: 1.0,
            px_per_pt: 180.0 / 72.0,
        }
    }

    fn store() -> FontStore {
        let mut s = FontStore::new(false);
        s.sync(&fixture_resources());
        s
    }

    #[test]
    fn fit_picks_largest_size_that_fits() {
        let mut store = store();
        let font = FontRef::default();
        let area = BoxPx {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 60.0,
        };
        let mut cov = Coverage::new(200, 60);
        let s = spec("Hello world", &font, SizeRule::Fit(72.0));
        let out = draw_text(&mut store, &mut cov, area, &s);
        assert!(out.size_pt < 72.0 && out.size_pt > MIN_FIT_PT);
        assert!(out.overflow_px.0 <= FIT_EPS_PX && out.overflow_px.1 <= FIT_EPS_PX);
        // 0.1 pt larger must overflow.
        let mut cov2 = Coverage::new(200, 60);
        let bigger = spec("Hello world", &font, SizeRule::Fixed(out.size_pt + 0.1));
        let o2 = draw_text(&mut store, &mut cov2, area, &bigger);
        assert!(o2.overflow_px.0 > FIT_EPS_PX || o2.overflow_px.1 > FIT_EPS_PX);
        assert!(out.notes.is_empty(), "{:?}", out.notes);
        assert!((0..60).any(|y| (0..200).any(|x| cov.is_ink(x, y))));
    }

    #[test]
    fn fit_respects_max_size() {
        let mut store = store();
        let font = FontRef::default();
        let area = BoxPx {
            x: 0.0,
            y: 0.0,
            w: 500.0,
            h: 120.0,
        };
        let mut cov = Coverage::new(500, 120);
        let out = draw_text(
            &mut store,
            &mut cov,
            area,
            &spec("A", &font, SizeRule::Fit(12.0)),
        );
        assert_eq!(out.size_pt, 12.0);
    }

    #[test]
    fn multiline_height_grows_with_lines() {
        let mut store = store();
        let font = FontRef::default();
        let area = BoxPx {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 60.0,
        };
        let mut cov = Coverage::new(400, 60);
        let one = draw_text(
            &mut store,
            &mut cov,
            area,
            &spec("Ab", &font, SizeRule::Fit(72.0)),
        );
        let two = draw_text(
            &mut store,
            &mut cov,
            area,
            &spec("Ab\nAb", &font, SizeRule::Fit(72.0)),
        );
        assert!(
            two.size_pt < one.size_pt * 0.6,
            "{} {}",
            one.size_pt,
            two.size_pt
        );
    }

    #[test]
    fn sample_draws_known_families_only() {
        let mut store = store();
        let font = FontRef::default();
        let s = draw_sample(&mut store, &font, "Sample", 24.0).unwrap();
        assert_eq!(s.family, "DejaVu Sans");
        assert_eq!(s.alpha.len(), s.width * s.height);
        assert!(s.width > 60 && s.height >= 24, "{}x{}", s.width, s.height);
        assert!(s.alpha.contains(&255));
        assert!(s.alpha.iter().any(|a| *a > 0 && *a < 255), "antialiased");
        let unknown = FontRef {
            family: "No Such Font".into(),
            ..FontRef::default()
        };
        assert!(draw_sample(&mut store, &unknown, "Sample", 24.0).is_none());
        assert!(draw_sample(&mut store, &font, " ", 24.0).is_none());
        assert!(draw_sample(&mut store, &font, "Sample", 0.0).is_none());
    }

    #[test]
    fn fixed_size_overflow_reported() {
        let mut store = store();
        let font = FontRef::default();
        let area = BoxPx {
            x: 0.0,
            y: 0.0,
            w: 20.0,
            h: 20.0,
        };
        let mut cov = Coverage::new(20, 20);
        let out = draw_text(
            &mut store,
            &mut cov,
            area,
            &spec("Wide text", &font, SizeRule::Fixed(20.0)),
        );
        assert!(out.overflow_px.0 > 0.0 && out.overflow_px.1 > 0.0);
    }

    /// Draws `spec` in a box `w` x `h` pixels and compares it with the
    /// same layout shifted by whole pixels into a larger buffer and drawn
    /// unclipped: the box must hold all of that ink.
    fn assert_ink_inside(store: &mut FontStore, s: &TextSpec<'_>, w: usize, h: usize) {
        const PAD: usize = 8;
        let area = |x: usize| BoxPx {
            x: x as f32,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        };
        let mut clipped = Coverage::new(w, h);
        draw_text(store, &mut clipped, area(0), s);
        let full_w = w + 2 * PAD;
        let mut full = Coverage::new(full_w, h);
        let everything = BoxPx {
            x: 0.0,
            y: 0.0,
            w: full_w as f32,
            h: h as f32,
        };
        draw_text_clipped(store, &mut full, area(PAD), everything, s);
        for y in 0..h {
            for x in 0..full_w {
                let shown = x
                    .checked_sub(PAD)
                    .filter(|x| *x < w)
                    .map_or(0, |x| clipped.get(x, y));
                assert_eq!(
                    shown,
                    full.get(x, y),
                    "{:?} {:?} at ({x}, {y}) of {w} x {h} shifted by {PAD}",
                    s.content,
                    s.align_h
                );
            }
        }
        assert!((0..h).any(|y| (0..w).any(|x| clipped.is_ink(x, y))));
    }

    #[test]
    fn overhanging_glyphs_widen_extent() {
        let mut store = store();
        let font = FontRef::default();
        // DejaVu Sans `J` descends left of its origin and `f` hooks past
        // its advance.
        let ink = |store: &mut FontStore, content: &str| {
            let s = spec(content, &font, SizeRule::Fixed(40.0));
            let (mut shaper, _) = shaper(store, &s).unwrap();
            let m = shaper.measure(store, 40.0);
            (
                m.overhang,
                m.advance,
                measure_text(store, &s).unwrap().width_px,
            )
        };
        let (overhang, advance, width) = ink(&mut store, "J");
        assert!(overhang.0 >= 1.0 && overhang.1 == 0.0, "{overhang:?}");
        assert_eq!(width, overhang.0 + advance);
        let (overhang, advance, width) = ink(&mut store, "f");
        assert!(overhang.0 == 0.0 && overhang.1 >= 1.0, "{overhang:?}");
        assert_eq!(width, advance + overhang.1);
        let (overhang, advance, width) = ink(&mut store, "Ab");
        assert_eq!(overhang, (0.0, 0.0));
        assert_eq!(width, advance);
    }

    #[test]
    fn hug_width_holds_overhanging_ink() {
        let mut store = store();
        let font = FontRef::default();
        for content in ["Jf", "f", "J", "fJ\nof", "Hello"] {
            for tenths in (80..=320).step_by(37) {
                for align_h in [AlignH::Left, AlignH::Center, AlignH::Right] {
                    let s = TextSpec {
                        align_h,
                        ..spec(content, &font, SizeRule::Fixed(f64::from(tenths) / 10.0))
                    };
                    let extent = measure_text(&mut store, &s).unwrap();
                    let w = extent.width_px.ceil() as usize;
                    let h = extent.height_px.ceil() as usize;
                    assert_ink_inside(&mut store, &s, w, h);
                }
            }
        }
    }

    #[test]
    fn aligned_overhanging_ink_stays_in_box() {
        let mut store = store();
        let font = FontRef::default();
        for content in ["Jf", "lines of\nJ"] {
            for align_h in [AlignH::Left, AlignH::Center, AlignH::Right] {
                let s = TextSpec {
                    align_h,
                    ..spec(content, &font, SizeRule::Fixed(18.0))
                };
                for w in [181, 197, 224] {
                    assert_ink_inside(&mut store, &s, w, 120);
                }
            }
        }
    }

    #[test]
    fn fit_keeps_overhanging_ink_inside() {
        let mut store = store();
        let font = FontRef::default();
        for align_h in [AlignH::Left, AlignH::Center, AlignH::Right] {
            let s = TextSpec {
                align_h,
                ..spec("Jaff", &font, SizeRule::Fit(72.0))
            };
            let mut cov = Coverage::new(97, 60);
            let area = BoxPx {
                x: 0.0,
                y: 0.0,
                w: 97.0,
                h: 60.0,
            };
            let out = draw_text(&mut store, &mut cov, area, &s);
            assert!(out.overflow_px.0 <= FIT_EPS_PX, "{:?}", out.overflow_px);
            assert_ink_inside(&mut store, &s, 97, 60);
        }
    }

    #[test]
    fn sample_holds_overhanging_ink() {
        let mut store = store();
        let font = FontRef::default();
        let s = draw_sample(&mut store, &font, "Jf", 40.0).unwrap();
        let column = |x: usize| (0..s.height).any(|y| s.alpha[y * s.width + x] > 0);
        // The one-pixel padding stays blank on both sides.
        assert!(!column(0) && !column(s.width - 1));
        assert!(column(1) && column(s.width - 2));
    }
}
