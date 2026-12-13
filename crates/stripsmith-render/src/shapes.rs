//! Rectangles, lines and the placeholder cross, drawn with tiny-skia.

use stripsmith_model::{FrameProps, LineDirection, LineProps};
use tiny_skia::{FillRule, LineCap, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use crate::raster::Coverage;

/// Cubic Bézier handle length for a quarter circle.
const KAPPA: f32 = 0.552_284_8;

fn ink() -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(0, 0, 0, 255);
    p.anti_alias = true;
    p
}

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

fn pixmap_for(cov: &Coverage) -> Option<Pixmap> {
    Pixmap::new(cov.width() as u32, cov.height() as u32)
}

/// Draws a frame's rectangle filling the content box; the outline lies
/// inside.
pub(crate) fn draw_rect(cov: &mut Coverage, props: &FrameProps, dots_per_mm: f64) {
    let Some(mut pm) = pixmap_for(cov) else {
        return;
    };
    let (w, h) = (cov.width() as f32, cov.height() as f32);
    let radius = (props.corner_radius * dots_per_mm) as f32;
    let width = props.stroke.map_or(0.0, |s| s.width.max(0.0));
    let stroke = (width * dots_per_mm) as f32;
    if props.fill || stroke * 2.0 >= w.min(h) {
        if let Some(path) = rounded_rect(0.0, 0.0, w, h, radius) {
            pm.fill_path(
                &path,
                &ink(),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    } else if stroke > 0.0 {
        let half = stroke / 2.0;
        if let Some(path) = rounded_rect(half, half, w - stroke, h - stroke, radius - half) {
            let s = Stroke {
                width: stroke,
                ..Stroke::default()
            };
            pm.stroke_path(&path, &ink(), &s, Transform::identity(), None);
        }
    }
    cov.blend_pixmap(&pm);
}

/// Draws a line across the content box in the given direction.
pub(crate) fn draw_line(cov: &mut Coverage, props: &LineProps, dots_per_mm: f64) {
    let stroke = (props.stroke.width * dots_per_mm) as f32;
    if stroke <= 0.0 {
        return;
    }
    let Some(mut pm) = pixmap_for(cov) else {
        return;
    };
    let (w, h) = (cov.width() as f32, cov.height() as f32);
    let ((x0, y0), (x1, y1)) = match props.direction {
        LineDirection::Horizontal => ((0.0, h / 2.0), (w, h / 2.0)),
        LineDirection::Vertical => ((w / 2.0, 0.0), (w / 2.0, h)),
        LineDirection::DiagonalDown => ((0.0, 0.0), (w, h)),
        LineDirection::DiagonalUp => ((0.0, h), (w, 0.0)),
    };
    stroke_segments(&mut pm, &[((x0, y0), (x1, y1))], stroke, LineCap::Butt);
    cov.blend_pixmap(&pm);
}

type Segment = ((f32, f32), (f32, f32));

fn stroke_segments(pm: &mut Pixmap, segs: &[Segment], width: f32, cap: LineCap) {
    let mut pb = PathBuilder::new();
    for ((x0, y0), (x1, y1)) in segs {
        pb.move_to(*x0, *y0);
        pb.line_to(*x1, *y1);
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let s = Stroke {
        width,
        line_cap: cap,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &ink(), &s, Transform::identity(), None);
}

/// Marks bounds whose content could not be drawn: outline and both
/// diagonals, one dot wide, so the printed label shows the gap.
pub(crate) fn draw_cross(cov: &mut Coverage) {
    let Some(mut pm) = pixmap_for(cov) else {
        return;
    };
    let (w, h) = (cov.width() as f32, cov.height() as f32);
    let (l, t, r, b) = (0.5, 0.5, w - 0.5, h - 0.5);
    stroke_segments(
        &mut pm,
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
    );
    cov.blend_pixmap(&pm);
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
