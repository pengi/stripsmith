//! Canvas overlays of layout rules on the selection: the padding and gaps
//! of a selected auto-layout frame, and hug and fill chips on the edges of
//! a selected element.

use eframe::egui::{
    Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, pos2, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_model::{Bounds, LayoutDirection};

use crate::mapping::Mapping;
use crate::resolved::{self, SizeMode};
use crate::state::Editor;
use crate::theme::Palette;

/// Distance of chips from the bounds edge, points; clears the resize
/// handles centred on the edges.
const CHIP_GAP: f32 = 7.0;
/// Spacing of the hatch lines of gap bars, points.
const HATCH: f32 = 5.0;
/// Gap bars narrower than this on screen, points, get no value label.
const MIN_LABELLED_GAP: f32 = 2.0;
/// Font size of chips and gap labels, points.
const CHIP_FONT: f32 = 10.5;

/// Paints the layout overlays of a single selected element.
pub fn paint(painter: &Painter, mapping: &Mapping, editor: &Editor, p: &Palette) {
    let [id] = editor.selection.as_slice() else {
        return;
    };
    let t = editor.template();
    let (Some(e), Some(bounds)) = (t.element(id), editor.bounds(id)) else {
        return;
    };
    let outer = mapping.bounds_rect(&bounds);
    if let Some(layout) = e.node().auto_layout() {
        let pad = layout.padding();
        let inner = Bounds::new(
            bounds.x + pad.left,
            bounds.y + pad.top,
            (bounds.width - pad.left - pad.right).max(0.0),
            (bounds.height - pad.top - pad.bottom).max(0.0),
        );
        paint_padding(painter, outer, mapping.bounds_rect(&inner), p);
        let children: Vec<Bounds> = e
            .children()
            .iter()
            .filter_map(|c| editor.bounds(c.id()))
            .collect();
        let direction = layout.direction();
        for pair in children.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (bar, gap) = match direction {
                LayoutDirection::Horizontal => (
                    Bounds::new(a.right(), inner.y, b.x - a.right(), inner.height),
                    b.x - a.right(),
                ),
                LayoutDirection::Vertical => (
                    Bounds::new(inner.x, a.bottom(), inner.width, b.y - a.bottom()),
                    b.y - a.bottom(),
                ),
            };
            if gap > 1e-6 {
                paint_gap(painter, mapping.bounds_rect(&bar), gap, direction, p);
            }
        }
    }
    let placement = resolved::placement(t, id);
    if let Some(mode) = placement.sized[0] {
        let text = chip_text(icon::ARROWS_HORIZONTAL, mode);
        let y = outer.center().y;
        chip(
            painter,
            &text,
            pos2(outer.left() - CHIP_GAP, y),
            Align2::RIGHT_CENTER,
            p,
        );
        chip(
            painter,
            &text,
            pos2(outer.right() + CHIP_GAP, y),
            Align2::LEFT_CENTER,
            p,
        );
    }
    if let Some(mode) = placement.sized[1] {
        let text = chip_text(icon::ARROWS_VERTICAL, mode);
        let x = outer.center().x;
        chip(
            painter,
            &text,
            pos2(x, outer.top() - CHIP_GAP),
            Align2::CENTER_BOTTOM,
            p,
        );
        chip(
            painter,
            &text,
            pos2(x, outer.bottom() + CHIP_GAP),
            Align2::CENTER_TOP,
            p,
        );
    }
}

fn chip_text(glyph: &str, mode: SizeMode) -> String {
    let word = match mode {
        SizeMode::Hug => "Hug",
        SizeMode::Fill => "Fill",
        SizeMode::Fixed => "Fixed",
    };
    format!("{glyph} {word}")
}

/// Returns `mm` with up to two decimals and no trailing zeros, e.g. `1.4`.
pub(crate) fn format_mm(mm: f64) -> String {
    let s = format!("{mm:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Tints the band between the frame's bounds and its content box.
fn paint_padding(painter: &Painter, outer: Rect, inner: Rect, p: &Palette) {
    let inner = inner.intersect(outer);
    let bands = [
        Rect::from_min_max(outer.min, pos2(outer.max.x, inner.min.y)),
        Rect::from_min_max(pos2(outer.min.x, inner.max.y), outer.max),
        Rect::from_min_max(
            pos2(outer.min.x, inner.min.y),
            pos2(inner.min.x, inner.max.y),
        ),
        Rect::from_min_max(
            pos2(inner.max.x, inner.min.y),
            pos2(outer.max.x, inner.max.y),
        ),
    ];
    for band in bands {
        if band.width() > 0.0 && band.height() > 0.0 {
            painter.rect_filled(band, CornerRadius::ZERO, p.accent_weak);
        }
    }
}

/// Paints a hatched gap bar with its size in mm.
fn paint_gap(painter: &Painter, bar: Rect, gap_mm: f64, dir: LayoutDirection, p: &Palette) {
    painter.rect_filled(bar, CornerRadius::ZERO, p.snap.gamma_multiply(0.18));
    let clipped = painter.with_clip_rect(bar.intersect(painter.clip_rect()));
    let stroke = Stroke::new(1.0, p.snap.gamma_multiply(0.75));
    let h = bar.height();
    let mut x = bar.left() - h;
    while x < bar.right() {
        clipped.line_segment([pos2(x, bar.bottom()), pos2(x + h, bar.top())], stroke);
        x += HATCH;
    }
    let extent = match dir {
        LayoutDirection::Horizontal => bar.width(),
        LayoutDirection::Vertical => bar.height(),
    };
    if extent >= MIN_LABELLED_GAP {
        pill(
            painter,
            &format_mm(gap_mm),
            bar.center(),
            Align2::CENTER_CENTER,
            p.snap,
            Color32::WHITE,
        );
    }
}

/// Paints a hug or fill chip anchored at `at`.
fn chip(painter: &Painter, text: &str, at: Pos2, anchor: Align2, p: &Palette) {
    pill(painter, text, at, anchor, p.accent, p.on_accent);
}

pub(crate) fn pill(
    painter: &Painter,
    text: &str,
    at: Pos2,
    anchor: Align2,
    fill: Color32,
    ink: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(CHIP_FONT), ink);
    let size = galley.size() + vec2(8.0, 3.0);
    let rect = anchor.anchor_size(at, size);
    painter.rect_filled(rect, CornerRadius::same(4), fill);
    painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mm_labels_drop_trailing_zeros() {
        assert_eq!(format_mm(1.4), "1.4");
        assert_eq!(format_mm(0.4000001), "0.4");
        assert_eq!(format_mm(2.0), "2");
        assert_eq!(format_mm(0.45), "0.45");
    }
}
