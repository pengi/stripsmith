//! Text shaping, fit-to-frame sizing and glyph rasterisation.

use std::collections::BTreeSet;

use cosmic_text::{Attrs, Buffer, Color, Family, Metrics, Shaping, Style, Weight, Wrap};
use stripsmith_model::{AlignH, AlignV, FontRef};

use crate::fonts::{FontStore, ResolvedFont};
use crate::issue::RenderIssueCode;
use crate::raster::Coverage;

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
    width: f32,
    height: f32,
    ascent_px: f32,
    pitch: f32,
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
        let mut width: f32 = 0.0;
        let mut faces = BTreeSet::new();
        for run in self.buffer.layout_runs() {
            width = width.max(run.line_w);
            faces.extend(run.glyphs.iter().map(|g| g.font_id));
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
            width,
            height,
            ascent_px: asc * px,
            pitch,
        }
    }
}

fn fits(m: &Measure, b: &BoxPx) -> bool {
    m.width <= b.w + FIT_EPS_PX && m.height <= b.h + FIT_EPS_PX
}

/// Extent of a text block at a fixed size, laid out as [`draw_text`] lays
/// it out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextExtent {
    /// Advance width of the longest line in pixels.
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
        width_px: m.width,
        height_px: m.height,
        ascent_px: m.ascent_px,
    })
}

/// Shapes and draws `spec` into `cov`, clipped to `area`.
pub(crate) fn draw_text(
    store: &mut FontStore,
    cov: &mut Coverage,
    area: BoxPx,
    spec: &TextSpec<'_>,
) -> TextOutcome {
    let mut out = TextOutcome::default();
    let Some((mut shaper, resolved)) = shaper(store, spec) else {
        out.notes.push((
            RenderIssueCode::NoFonts,
            format!(
                "Missing fonts for `{}`: none installed or embedded",
                spec.element
            ),
        ));
        return out;
    };
    out.notes.extend(resolved.notes.iter().cloned());

    let size_pt = match spec.size {
        SizeRule::Fixed(pt) => pt,
        SizeRule::Fit(max_pt) => fit_size(store, &mut shaper, &area, max_pt),
    };
    out.size_pt = size_pt;
    let m = shaper.measure(store, size_pt);
    if !spec.content.trim().is_empty() {
        out.overflow_px = (m.width - area.w, m.height - area.h);
    }

    let top = block_top(spec.align_v, area.h, m.height);
    let clip = (
        area.x.floor() as i64,
        area.y.floor() as i64,
        (area.x + area.w).ceil() as i64,
        (area.y + area.h).ceil() as i64,
    );
    let mut fallback = BTreeSet::new();
    let mut missing = BTreeSet::new();
    let FontStore { system, swash, .. } = store;
    for run in shaper.buffer.layout_runs() {
        let dx = match spec.align_h {
            AlignH::Left => 0.0,
            AlignH::Center => (area.w - run.line_w) / 2.0,
            AlignH::Right => area.w - run.line_w,
        };
        let baseline = (area.y + top + m.ascent_px + run.line_i as f32 * m.pitch).round();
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
            let physical = glyph.physical((area.x + dx, baseline), 1.0);
            swash.with_pixels(system, physical.cache_key, Color(0xFF00_0000), |x, y, c| {
                let (px, py) = (i64::from(physical.x + x), i64::from(physical.y + y));
                if px >= clip.0 && py >= clip.1 && px < clip.2 && py < clip.3 {
                    cov.blend(px, py, c.a());
                }
            });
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
    let line_w = buffer
        .layout_runs()
        .map(|r| r.line_w)
        .fold(0.0_f32, f32::max);
    let (asc, desc) = store.em_metrics(resolved.face);
    // One pixel of padding keeps antialiased edges inside the image.
    let width = ((line_w.ceil() as usize) + 2).clamp(1, MAX_SAMPLE_WIDTH);
    let height = ((asc + desc) * size_px).ceil() as usize + 2;
    let baseline = (asc * size_px).round() + 1.0;
    let mut alpha = vec![0_u8; width * height];
    let FontStore { system, swash, .. } = store;
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            if glyph.glyph_id == 0 {
                continue;
            }
            let physical = glyph.physical((1.0, baseline), 1.0);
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
}
