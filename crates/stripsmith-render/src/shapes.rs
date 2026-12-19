//! Rectangles, lines and the placeholder cross as tiny-skia paths.

use stripsmith_model::{FrameProps, LineDirection, LineProps};
use tiny_skia::{LineCap, Path, PathBuilder};

#[cfg(test)]
use crate::raster::Coverage;
use crate::scene::{PathItem, PathPaint};

/// Cubic Bézier handle length for a quarter circle.
const KAPPA: f32 = 0.552_284_8;

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.clamp(0.0, w.min(h) / 2.0);
    if r <= 0.0 {
        return Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(
            x, y, w, h,
        )?));
    }
    let k = r * KAPPA;
    let (x1, y1) = (x + w, y + h);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Returns a frame's rectangle filling a `cw` × `ch` content box; the
/// outline lies inside. `None` when nothing shows.
pub(crate) fn rect(cw: usize, ch: usize, props: &FrameProps, dots_per_mm: f64) -> Option<PathItem> {
    let (w, h) = (cw as f32, ch as f32);
    let radius = (props.corner_radius * dots_per_mm) as f32;
    let width = props.stroke.map_or(0.0, |s| s.width.max(0.0));
    let stroke = (width * dots_per_mm) as f32;
    if props.fill || stroke * 2.0 >= w.min(h) {
        Some(PathItem {
            path: rounded_rect(0.0, 0.0, w, h, radius)?,
            paint: PathPaint::Fill,
        })
    } else if stroke > 0.0 {
        let half = stroke / 2.0;
        Some(PathItem {
            path: rounded_rect(half, half, w - stroke, h - stroke, radius - half)?,
            paint: PathPaint::Stroke {
                width: stroke,
                cap: LineCap::Butt,
            },
        })
    } else {
        None
    }
}

/// Returns a line across a `cw` × `ch` content box in the given direction.
pub(crate) fn line(cw: usize, ch: usize, props: &LineProps, dots_per_mm: f64) -> Option<PathItem> {
    let stroke = (props.stroke.width * dots_per_mm) as f32;
    if stroke <= 0.0 {
        return None;
    }
    let (w, h) = (cw as f32, ch as f32);
    let ((x0, y0), (x1, y1)) = match props.direction {
        LineDirection::Horizontal => ((0.0, h / 2.0), (w, h / 2.0)),
        LineDirection::Vertical => ((w / 2.0, 0.0), (w / 2.0, h)),
        LineDirection::DiagonalDown => ((0.0, 0.0), (w, h)),
        LineDirection::DiagonalUp => ((0.0, h), (w, 0.0)),
    };
    segments(&[((x0, y0), (x1, y1))], stroke, LineCap::Butt)
}

type Segment = ((f32, f32), (f32, f32));

fn segments(segs: &[Segment], width: f32, cap: LineCap) -> Option<PathItem> {
    let mut pb = PathBuilder::new();
    for ((x0, y0), (x1, y1)) in segs {
        pb.move_to(*x0, *y0);
        pb.line_to(*x1, *y1);
    }
    Some(PathItem {
        path: pb.finish()?,
        paint: PathPaint::Stroke { width, cap },
    })
}

/// Returns the mark of bounds whose content could not be drawn: outline
/// and both diagonals, one dot wide, so the printed label shows the gap.
pub(crate) fn cross(cw: usize, ch: usize) -> Option<PathItem> {
    let (w, h) = (cw as f32, ch as f32);
    let (l, t, r, b) = (0.5, 0.5, w - 0.5, h - 0.5);
    segments(
        &[
            ((l, t), (r, t)),
            ((r, t), (r, b)),
            ((r, b), (l, b)),
            ((l, b), (l, t)),
            ((l, t), (r, b)),
            ((l, b), (r, t)),
        ],
        1.0,
        LineCap::Square,
    )
}

/// Draws `item` into `cov` as its content box at the design grid.
#[cfg(test)]
fn draw(cov: &mut Coverage, item: Option<PathItem>) {
    let items: Vec<_> = item.into_iter().map(crate::scene::Item::Path).collect();
    crate::scene::Rasterizer::new().draw_content(&items, cov);
}

/// Draws a frame's rectangle filling the content box.
#[cfg(test)]
pub(crate) fn draw_rect(cov: &mut Coverage, props: &FrameProps, dots_per_mm: f64) {
    draw(cov, rect(cov.width(), cov.height(), props, dots_per_mm));
}

/// Draws a line across the content box.
#[cfg(test)]
pub(crate) fn draw_line(cov: &mut Coverage, props: &LineProps, dots_per_mm: f64) {
    draw(cov, line(cov.width(), cov.height(), props, dots_per_mm));
}

/// Draws the placeholder cross over the content box.
#[cfg(test)]
pub(crate) fn draw_cross(cov: &mut Coverage) {
    draw(cov, cross(cov.width(), cov.height()));
}

#[cfg(test)]
mod tests {
    use super::*;

    const DPM: f64 = 180.0 / 25.4;

    fn stroke_model(width: f64) -> stripsmith_model::Stroke {
        stripsmith_model::Stroke::new(width)
    }

    fn ink_count(c: &Coverage) -> usize {
        (0..c.height())
            .flat_map(|y| (0..c.width()).map(move |x| (x, y)))
            .filter(|&(x, y)| c.is_ink(x, y))
            .count()
    }

    #[test]
    fn filled_rect_covers_box() {
        let mut c = Coverage::new(30, 20);
        draw_rect(
            &mut c,
            &FrameProps {
                fill: true,
                ..FrameProps::default()
            },
            DPM,
        );
        assert_eq!(ink_count(&c), 600);
    }

    #[test]
    fn outline_stays_inside() {
        let mut c = Coverage::new(30, 20);
        // 2 dots wide.
        draw_rect(
            &mut c,
            &FrameProps {
                stroke: Some(stroke_model(2.0 / DPM)),
                ..FrameProps::default()
            },
            DPM,
        );
        assert!(c.is_ink(0, 0) && c.is_ink(1, 1) && !c.is_ink(2, 2));
        assert_eq!(ink_count(&c), 600 - 26 * 16);
    }

    #[test]
    fn horizontal_line_centred() {
        let mut c = Coverage::new(10, 10);
        draw_line(
            &mut c,
            &LineProps {
                stroke: stroke_model(2.0 / DPM),
                direction: LineDirection::Horizontal,
            },
            DPM,
        );
        assert!(c.is_ink(0, 4) && c.is_ink(9, 5) && !c.is_ink(5, 3) && !c.is_ink(5, 6));
    }

    #[test]
    fn cross_marks_corners() {
        let mut c = Coverage::new(10, 8);
        draw_cross(&mut c);
        assert!(c.is_ink(0, 0) && c.is_ink(9, 7) && c.is_ink(9, 0) && !c.is_ink(3, 1));
    }
}
