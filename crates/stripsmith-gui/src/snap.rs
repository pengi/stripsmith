//! Snapping of moved, resized and created bounds to the printable area and
//! to other elements. Works in mm; the caller converts the screen-pixel
//! threshold.

use stripsmith_model::{Axis, Bounds, Template};

/// Pointer distance within which an edge or centre snaps, screen points.
pub const SNAP_POINTS: f32 = 6.0;

/// Positions bounds snap to, mm.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Targets {
    /// Vertical lines (x positions).
    pub xs: Vec<f64>,
    /// Horizontal lines (y positions).
    pub ys: Vec<f64>,
}

/// Returns the snap targets: the printable area's top, centre and bottom,
/// the left margin edge (x = 0), the right margin edge and the horizontal
/// centre unless the width follows the content (tape of automatic
/// length), and the edges and centres of all elements
/// at their `bounds` in label coordinates, except those in `exclude` and
/// their descendants and those without a box.
pub fn targets(
    template: &Template,
    printable_h: f64,
    exclude: &[String],
    bounds: impl Fn(&str) -> Option<Bounds>,
) -> Targets {
    let mut t = Targets {
        xs: vec![0.0],
        ys: vec![0.0, printable_h / 2.0, printable_h],
    };
    if let Some(width) = template.media.canvas(Axis::X) {
        t.xs.extend([width / 2.0, width]);
    }
    let mut excluded: Vec<&str> = Vec::new();
    for n in template.walk() {
        let id = n.element.id();
        if exclude.iter().any(|x| x == id) || n.parent.is_some_and(|p| excluded.contains(&p)) {
            excluded.push(id);
            continue;
        }
        let Some(f) = bounds(id) else {
            continue;
        };
        t.xs.extend([f.x, f.x + f.width / 2.0, f.right()]);
        t.ys.extend([f.y, f.y + f.height / 2.0, f.bottom()]);
    }
    t
}

/// Result of snapping one axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisSnap {
    /// Shift to add to the candidates.
    pub delta: f64,
    /// Target the nearest candidate landed on; a guide is drawn there.
    pub target: f64,
}

/// Returns the smallest shift that puts one of `candidates` on one of
/// `targets`, if any lies within `threshold`.
pub fn snap_axis(candidates: &[f64], targets: &[f64], threshold: f64) -> Option<AxisSnap> {
    let mut best: Option<AxisSnap> = None;
    for &c in candidates {
        for &t in targets {
            let d = t - c;
            if d.abs() <= threshold && best.is_none_or(|b| d.abs() < b.delta.abs()) {
                best = Some(AxisSnap {
                    delta: d,
                    target: t,
                });
            }
        }
    }
    best
}

/// Returns the edges and centre of a span along one axis.
pub fn span_points(start: f64, len: f64) -> [f64; 3] {
    [start, start + len / 2.0, start + len]
}

/// Returns the box enclosing `bounds` as `(x, y, w, h)`.
pub fn enclosing<'a>(bounds: impl IntoIterator<Item = &'a Bounds>) -> Option<(f64, f64, f64, f64)> {
    let mut it = bounds.into_iter();
    let first = it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.right(), first.bottom());
    for f in it {
        x0 = x0.min(f.x);
        y0 = y0.min(f.y);
        x1 = x1.max(f.right());
        y1 = y1.max(f.bottom());
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// Guide lines to draw while a snap holds, mm.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Guides {
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
}

impl Guides {
    pub fn is_empty(&self) -> bool {
        self.xs.is_empty() && self.ys.is_empty()
    }
}

/// Snaps a moving group: its bounding box edges and centres. Returns the
/// adjusted delta and the guides.
pub fn snap_move(
    bounds: (f64, f64, f64, f64),
    delta: (f64, f64),
    targets: &Targets,
    threshold: f64,
) -> ((f64, f64), Guides) {
    let (x, y, w, h) = bounds;
    let mut out = delta;
    let mut guides = Guides::default();
    if let Some(s) = snap_axis(&span_points(x + delta.0, w), &targets.xs, threshold) {
        out.0 += s.delta;
        guides.xs.push(s.target);
    }
    if let Some(s) = snap_axis(&span_points(y + delta.1, h), &targets.ys, threshold) {
        out.1 += s.delta;
        guides.ys.push(s.target);
    }
    (out, guides)
}

/// Snaps one point (a resized edge, a creation corner). Each axis is
/// optional: `None` leaves it free.
pub fn snap_point(
    x: Option<f64>,
    y: Option<f64>,
    targets: &Targets,
    threshold: f64,
) -> ((Option<f64>, Option<f64>), Guides) {
    let mut guides = Guides::default();
    let x = x.map(|v| match snap_axis(&[v], &targets.xs, threshold) {
        Some(s) => {
            guides.xs.push(s.target);
            s.target
        }
        None => v,
    });
    let y = y.map(|v| match snap_axis(&[v], &targets.ys, threshold) {
        Some(s) => {
            guides.ys.push(s.target);
            s.target
        }
        None => v,
    });
    ((x, y), guides)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_within_threshold() {
        let s = snap_axis(&[10.0, 15.0, 20.0], &[0.0, 10.4, 19.8], 0.5).unwrap();
        assert!((s.delta - -0.2).abs() < 1e-9);
        assert_eq!(s.target, 19.8);
        assert!(snap_axis(&[10.0], &[11.0], 0.5).is_none());
    }

    #[test]
    fn move_snaps_left_edge() {
        let t = Targets {
            xs: vec![5.0],
            ys: vec![],
        };
        let ((dx, dy), g) = snap_move((1.0, 1.0, 2.0, 2.0), (3.8, 0.3), &t, 0.5);
        assert!((dx - 4.0).abs() < 1e-9);
        assert_eq!(dy, 0.3);
        assert_eq!(g.xs, [5.0]);
    }
}
