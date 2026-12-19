//! Rulers along the top and left edges of the canvas, in template
//! coordinates: mm from the top-left corner of the printable area, as
//! [`Mapping::to_mm`] gives them and element positions count. Markers show
//! the label's borders and margins, the extent of the selection and the
//! pointer.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rangef, Rect, Ui,
    emath::GuiRounding as _, epaint::TextShape, pos2, vec2,
};
use stripsmith_model::Axis;

use crate::mapping::Mapping;
use crate::theme::Palette;

/// Extent of a ruler across its axis, points.
pub const THICKNESS: f32 = 20.0;
/// Font size of the numbers, points.
const FONT: f32 = 9.5;
/// Space between a number and its tick along the ruler, points.
const NUMBER_GAP: f32 = 3.0;
/// Distance of the numbers' centre line from the outer edge, points.
const NUMBER_CENTER: f32 = 6.0;
/// Smallest distance of two numbered ticks, points: more than the width
/// of `-1000.5` and its gap.
const MIN_MAJOR: f64 = 48.0;
/// Smallest distance of two ticks, points.
const MIN_MINOR: f64 = 6.0;
/// Tick lengths, points.
const MAJOR_TICK: f32 = 8.0;
const MEDIUM_TICK: f32 = 6.0;
const MINOR_TICK: f32 = 4.0;
/// Length of a line that ends at the foot of the numbers, points.
const BELOW_NUMBER: f32 = 9.0;
/// Width of the lines at the label's borders, hairlines: wider than ticks,
/// so a shortened one does not read as a tick.
const LABEL_BORDER: f32 = 2.0;
/// Thickness of the bar along the selection's extent, points; the border
/// towards the canvas covers its last pixel.
const SELECTION_BAR: f32 = 2.0;

/// Returns the part of `area` inside the rulers.
pub fn canvas_rect(area: Rect) -> Rect {
    let min = (area.min + vec2(THICKNESS, THICKNESS)).min(area.max);
    Rect::from_min_max(min, area.max)
}

/// Positions the rulers mark, on screen.
#[derive(Debug, Clone, Copy)]
pub struct Markers {
    /// Placement of the label as painted.
    pub mapping: Mapping,
    /// Extent of the selected elements.
    pub selection: Option<Rect>,
    /// Pointer over the canvas.
    pub pointer: Option<Pos2>,
}

/// Paints the rulers of the canvas in `area`; empty ones without
/// `markers`, when no label shows.
pub fn paint(ui: &Ui, area: Rect, markers: Option<&Markers>, p: &Palette) {
    let canvas = canvas_rect(area);
    for (axis, rect) in [
        (
            Axis::X,
            Rect::from_min_max(pos2(canvas.left(), area.top()), canvas.right_top()),
        ),
        (
            Axis::Y,
            Rect::from_min_max(pos2(area.left(), canvas.top()), canvas.left_bottom()),
        ),
    ] {
        let strip = Strip {
            painter: ui.painter_at(rect),
            rect,
            axis,
        };
        strip.band(strip.range(), THICKNESS, p.panel);
        if let Some(m) = markers {
            strip.paint(m, p);
        }
    }
    let corner = Rect::from_min_max(area.min, canvas.min);
    let painter = ui.painter_at(area);
    painter.rect_filled(corner, CornerRadius::ZERO, p.panel);
    if markers.is_some() {
        painter.text(
            corner.center(),
            egui::Align2::CENTER_CENTER,
            "mm",
            FontId::proportional(FONT),
            p.text_weak,
        );
    }
    let px = hairline(&painter);
    for edge in [
        Rect::from_min_max(
            pos2(area.left(), canvas.top() - px),
            pos2(area.right(), canvas.top()),
        ),
        Rect::from_min_max(
            pos2(canvas.left() - px, area.top()),
            pos2(canvas.left(), area.bottom()),
        ),
    ] {
        painter.rect_filled(edge, CornerRadius::ZERO, p.border);
    }
}

/// Returns the width of a thin line in whole physical pixels, points.
fn hairline(painter: &Painter) -> f32 {
    let ppp = painter.pixels_per_point();
    ppp.round().max(1.0) / ppp
}

/// Returns the part of `rect` along `axis`.
fn along(rect: Rect, axis: Axis) -> Rangef {
    match axis {
        Axis::X => rect.x_range(),
        Axis::Y => rect.y_range(),
    }
}

/// One ruler.
struct Strip {
    painter: Painter,
    rect: Rect,
    axis: Axis,
}

impl Strip {
    fn range(&self) -> Rangef {
        along(self.rect, self.axis)
    }

    /// Fills `range` of the ruler, `length` points from the canvas edge.
    fn band(&self, range: Rangef, length: f32, fill: Color32) {
        let r = self.rect;
        let rect = match self.axis {
            Axis::X => Rect::from_x_y_ranges(range, r.bottom() - length..=r.bottom()),
            Axis::Y => Rect::from_x_y_ranges(r.right() - length..=r.right(), range),
        };
        self.painter.rect_filled(rect, CornerRadius::ZERO, fill);
    }

    /// Draws a line across the ruler at `at`, `length` points from the
    /// canvas edge. The line fills the pixels after the rounded position,
    /// where a filled rectangle that starts at `at` starts too: ticks meet
    /// the edges of the label and of the bands.
    fn line(&self, at: f32, length: f32, color: Color32) {
        let at = at.round_to_pixels(self.painter.pixels_per_point());
        self.band(Rangef::new(at, at + hairline(&self.painter)), length, color);
    }

    /// Returns the length of a line at `at` across the whole ruler, or up
    /// to the foot of `numbers` where it would cross one.
    fn clear_length(at: f32, numbers: &[Rangef]) -> f32 {
        if numbers.iter().any(|n| n.expand(1.0).contains(at)) {
            BELOW_NUMBER
        } else {
            THICKNESS
        }
    }

    /// Draws a number after the tick at `at`, on the vertical ruler turned
    /// to read upwards, and returns its extent along the ruler. Omits a
    /// number the end of the ruler would cut, which would read as another
    /// one.
    fn number(&self, at: f32, galley: Arc<Galley>, color: Color32) -> Option<Rangef> {
        let size = galley.size();
        let start = at + NUMBER_GAP;
        let end = start + size.x;
        if end > self.range().max {
            return None;
        }
        let shape = match self.axis {
            Axis::X => {
                let top = self.rect.top() + NUMBER_CENTER - size.y / 2.0;
                TextShape::new(pos2(start, top), galley, color)
            }
            Axis::Y => {
                let left = self.rect.left() + NUMBER_CENTER - size.y / 2.0;
                TextShape::new(pos2(left, end), galley, color)
                    .with_angle(-std::f32::consts::FRAC_PI_2)
            }
        };
        self.painter.add(shape);
        Some(Rangef::new(start, end))
    }

    fn paint(&self, m: &Markers, p: &Palette) {
        let label = along(m.mapping.image_rect(), self.axis);
        self.band(label, THICKNESS, p.hover);
        self.band(printable(&m.mapping, self.axis), THICKNESS, p.pressed);
        let selection = m.selection.map(|r| along(r, self.axis));
        if let Some(range) = selection {
            self.band(range, THICKNESS, p.accent_weak);
        }

        let tick_color = p.text_weak;
        let number_color = p.text_weak.lerp_to_gamma(p.text, 0.5);
        let mut numbers = Vec::new();
        for tick in ticks(m.mapping, self.axis, self.range()) {
            let length = match tick.mark {
                Mark::Major(text) => {
                    let galley =
                        self.painter
                            .layout_no_wrap(text, FontId::proportional(FONT), number_color);
                    numbers.extend(self.number(tick.at, galley, number_color));
                    MAJOR_TICK
                }
                Mark::Medium => MEDIUM_TICK,
                Mark::Minor => MINOR_TICK,
            };
            self.line(tick.at, length, tick_color);
        }

        for at in [label.min, label.max] {
            let half = LABEL_BORDER * hairline(&self.painter) / 2.0;
            let edge = at.round_to_pixels(self.painter.pixels_per_point());
            let length = Self::clear_length(at, &numbers);
            self.band(Rangef::new(edge - half, edge + half), length, p.text_weak);
        }
        if let Some(range) = selection {
            self.band(range, SELECTION_BAR, p.accent);
            for at in [range.min, range.max] {
                self.line(at, Self::clear_length(at, &numbers), p.accent);
            }
        }
        if let Some(pos) = m.pointer {
            let at = match self.axis {
                Axis::X => pos.x,
                Axis::Y => pos.y,
            };
            self.line(at, THICKNESS, p.text);
        }
    }
}

/// Returns the screen extent of the label's printable part along `axis`,
/// between its margins.
fn printable(mapping: &Mapping, axis: Axis) -> Rangef {
    match axis {
        Axis::X => {
            let (lead, trail) = mapping.margin_xs();
            Rangef::new(lead, trail.max(lead))
        }
        Axis::Y => mapping.printable_rect().y_range(),
    }
}

/// Returns the screen position along `axis` of the template coordinate
/// `mm`.
fn to_screen(mapping: &Mapping, axis: Axis, mm: f64) -> f32 {
    match axis {
        Axis::X => mapping.to_screen(mm, 0.0).x,
        Axis::Y => mapping.to_screen(0.0, mm).y,
    }
}

/// Returns the template coordinate along `axis` of the screen position
/// `at`.
fn to_mm(mapping: &Mapping, axis: Axis, at: f32) -> f64 {
    match axis {
        Axis::X => mapping.to_mm(pos2(at, 0.0)).0,
        Axis::Y => mapping.to_mm(pos2(0.0, at)).1,
    }
}

/// Distance of numbered ticks, `mantissa * 10^exponent` mm, and its
/// subdivision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Step {
    /// 1, 2 or 5.
    mantissa: i64,
    exponent: i32,
    /// Ticks per numbered tick.
    parts: i64,
    /// Every `medium`-th tick is longer.
    medium: i64,
}

impl Step {
    /// Returns the smallest step whose numbers fit at `points_per_mm`,
    /// divided as finely as the ticks stay apart.
    fn for_scale(points_per_mm: f64) -> Self {
        let min_mm = MIN_MAJOR / points_per_mm;
        let decade = min_mm.log10().floor() as i32;
        let (mantissa, exponent) = [(1, decade), (2, decade), (5, decade)]
            .into_iter()
            .find(|(m, e)| *m as f64 * 10f64.powi(*e) >= min_mm)
            .unwrap_or((1, decade + 1));
        let major = mantissa as f64 * 10f64.powi(exponent) * points_per_mm;
        let (parts, medium) = match (mantissa, major / 10.0 >= MIN_MINOR) {
            (5, true) => (10, 2),
            (_, true) => (10, 5),
            (2, false) => (4, 2),
            (_, false) => (5, 5),
        };
        Self {
            mantissa,
            exponent,
            parts,
            medium,
        }
    }

    /// Returns the position of numbered tick `n`, mm.
    fn major_mm(self, n: i64) -> f64 {
        (n * self.mantissa) as f64 * 10f64.powi(self.exponent)
    }

    /// Returns the position of tick `n`, mm.
    fn mm(self, n: i64) -> f64 {
        self.major_mm(n) / self.parts as f64
    }

    /// Returns the number at numbered tick `n`, with the decimals the
    /// step needs.
    fn number(self, n: i64) -> String {
        let decimals = usize::try_from(-self.exponent).unwrap_or(0);
        format!("{:.decimals$}", self.major_mm(n))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Mark {
    /// Numbered tick with its number.
    Major(String),
    Medium,
    Minor,
}

#[derive(Debug, Clone, PartialEq)]
struct Tick {
    /// Screen position along the ruler.
    at: f32,
    mark: Mark,
}

/// Returns the ticks inside `range`, a screen range along `axis`.
fn ticks(mapping: Mapping, axis: Axis, range: Rangef) -> impl Iterator<Item = Tick> {
    let step = Step::for_scale(mapping.points_per_mm());
    let first = (to_mm(&mapping, axis, range.min) / step.mm(1)).ceil() as i64;
    let last = (to_mm(&mapping, axis, range.max) / step.mm(1)).floor() as i64;
    (first..=last).map(move |n| Tick {
        at: to_screen(&mapping, axis, step.mm(n)),
        mark: if n % step.parts == 0 {
            Mark::Major(step.number(n / step.parts))
        } else if n % step.medium == 0 {
            Mark::Medium
        } else {
            Mark::Minor
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::LabelLayout;
    use crate::state::{MAX_ZOOM, MIN_ZOOM};
    use eframe::egui::Vec2;
    use stripsmith_model::{LabelLength, Media, PageSize, Template, pt_p750w};

    const PX_PER_MM: f64 = 96.0 / 25.4;

    fn tape(length_mm: f64) -> LabelLayout {
        let mut t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        t.media.as_tape_mut().unwrap().length = LabelLength::Fixed(length_mm);
        LabelLayout::new(&t, &pt_p750w()).unwrap()
    }

    fn a4() -> LabelLayout {
        let size = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
        LabelLayout::of(&Template::new("t", Media::page(size)), None, 0.0).unwrap()
    }

    /// Returns the numbered ticks as value and position.
    fn numbers(mapping: Mapping, axis: Axis, range: Rangef) -> Vec<(f64, f32)> {
        ticks(mapping, axis, range)
            .filter_map(|t| match t.mark {
                Mark::Major(s) => Some((s.parse().unwrap(), t.at)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn steps_follow_the_zoom() {
        let step = |points_per_mm: f64| {
            let s = Step::for_scale(points_per_mm);
            (s.major_mm(1), s.parts)
        };
        assert_eq!(step(1.0), (50.0, 5));
        assert_eq!(step(PX_PER_MM), (20.0, 10));
        assert_eq!(step(2.5), (20.0, 4));
        assert_eq!(step(48.0), (1.0, 5));
        assert_eq!(step(60.0), (1.0, 10));
        assert_eq!(step(47.9), (2.0, 10));
        assert_eq!(step(MAX_ZOOM as f64 * PX_PER_MM).0, 0.5);
    }

    /// Numbers keep room for seven characters and ticks stay apart over
    /// the whole zoom range.
    #[test]
    fn ticks_keep_their_distance_at_every_zoom() {
        let mut zoom = f64::from(MIN_ZOOM);
        while zoom <= f64::from(MAX_ZOOM) {
            let scale = zoom * PX_PER_MM;
            let s = Step::for_scale(scale);
            let major = s.major_mm(1) * scale;
            assert!(
                (MIN_MAJOR - 1e-6..MIN_MAJOR * 2.6).contains(&major),
                "{zoom}"
            );
            assert!(s.mm(1) * scale >= MIN_MINOR - 1e-6, "{zoom}");
            assert!([1, 2, 5].contains(&s.mantissa));
            zoom *= 1.01;
        }
    }

    #[test]
    fn numbers_have_the_decimals_of_their_step() {
        let s = Step::for_scale(100.0);
        assert_eq!((s.number(0), s.number(-1)), ("0.0".into(), "-0.5".into()));
        assert_eq!(s.number(3), "1.5");
        let s = Step::for_scale(1.0);
        assert_eq!((s.number(0), s.number(-1)), ("0".into(), "-50".into()));
    }

    /// 0 is the corner of the printable area, as for element positions;
    /// the label starts at minus its leading or top margin.
    #[test]
    fn values_are_template_coordinates() {
        let tape = tape(60.0);
        assert!(tape.leading_mm > 0.0 && tape.top_px > 0.0);
        let band = f64::from(tape.top_px) / tape.px_per_mm;
        for (layout, starts, size) in [
            (tape, [-tape.leading_mm, -band], [60.0, 12.0]),
            (a4(), [-5.0, -5.0], [210.0, 297.0]),
        ] {
            for (pan, zoom) in [(Vec2::ZERO, 1.0), (vec2(-37.3, 12.9), 3.7)] {
                let m = Mapping::centered(layout, pos2(400.0, 300.0), pan, zoom);
                // The preview rounds the label to whole dots.
                let dot = 1.0 / layout.px_per_mm;
                for (axis, start, size) in
                    [(Axis::X, starts[0], size[0]), (Axis::Y, starts[1], size[1])]
                {
                    let label = along(m.image_rect(), axis);
                    assert!((to_mm(&m, axis, label.min) - start).abs() < 1e-3);
                    assert!((to_mm(&m, axis, label.max) - (start + size)).abs() <= dot);
                    let printable = printable(&m, axis);
                    assert!(to_mm(&m, axis, printable.min).abs() < 1e-3);
                    assert!(printable.max < label.max);

                    let all = numbers(m, axis, label.expand(200.0));
                    let corner = along(Rect::from_pos(m.to_screen(0.0, 0.0)), axis).min;
                    assert!(all.contains(&(0.0, corner)), "{all:?}");
                    assert!(all[0].0 < 0.0 && all[0].1 < label.min);
                    for (value, at) in &all {
                        assert!((to_mm(&m, axis, *at) - value).abs() < 1e-3);
                    }
                    assert!(
                        all.windows(2)
                            .all(|w| w[1].1 - w[0].1 >= MIN_MAJOR as f32 - 0.01)
                    );
                }
            }
        }
    }

    /// The number of ticks depends on the shown range, not on the label.
    #[test]
    fn only_visible_ticks_are_computed() {
        let m = Mapping::centered(tape(3000.0), pos2(400.0, 300.0), Vec2::ZERO, MAX_ZOOM);
        let range = Rangef::new(0.0, 1000.0);
        let shown: Vec<_> = ticks(m, Axis::X, range).collect();
        assert!((20..=167).contains(&shown.len()), "{}", shown.len());
        assert!(shown.iter().all(|t| range.contains(t.at)));
    }

    #[test]
    fn canvas_lies_inside_the_rulers() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(300.0, 200.0));
        let canvas = canvas_rect(area);
        assert_eq!(canvas.min, pos2(10.0 + THICKNESS, 20.0 + THICKNESS));
        assert_eq!(canvas.max, area.max);
        // An area smaller than the rulers leaves an empty canvas.
        let tiny = Rect::from_min_size(pos2(10.0, 20.0), vec2(5.0, 5.0));
        assert_eq!(canvas_rect(tiny), Rect::from_min_max(tiny.max, tiny.max));
    }
}
