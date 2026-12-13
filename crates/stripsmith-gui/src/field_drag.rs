//! Data panel column headers dragged onto the label: the drag payload, the
//! field chip that follows the pointer, and the text element a drop adds.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, DragAndDrop, FontId, Id, LayerId, Order,
    Stroke, StrokeKind, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    Bounds, Command, Element, ElementKind, FontSize, Sizing, Template, TextProps,
};

use crate::resolved::Resolved;
use crate::state::{Editor, round_mm};
use crate::theme;

/// Point size of a dropped field when the template has no text in points.
pub const DEFAULT_POINTS: f64 = 14.0;
/// Bounds of a dropped text when the measurement fails, mm; the layout
/// sizes hug texts at render time anyway.
const FALLBACK_SIZE_MM: (f64, f64) = (20.0, 6.0);

/// Offset of the dragged field chip from the pointer, points.
const GHOST_OFFSET: egui::Vec2 = vec2(14.0, 8.0);

/// Drag-and-drop payload of a data panel column header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDrag {
    /// Name of the dragged field.
    pub field: String,
}

/// Returns the point size of the last text in draw order with a size in
/// points: elements are added on top, so it is the most recent one, as
/// long as no reorder moved it.
pub fn last_text_points(t: &Template) -> Option<f64> {
    t.walk()
        .filter_map(|n| match &n.element.kind {
            ElementKind::Text(TextProps {
                size: FontSize::Points { pt },
                ..
            }) => Some(*pt),
            _ => None,
        })
        .last()
}

/// Returns a hug text bound to `field` in `bounds`, with the size of the
/// template's most recent text in points, else [`DEFAULT_POINTS`].
pub fn field_text(t: &Template, field: &str, bounds: Bounds) -> Element {
    let kind = ElementKind::Text(TextProps {
        content: format!("{{{{ {field} }}}}"),
        size: FontSize::Points {
            pt: last_text_points(t).unwrap_or(DEFAULT_POINTS),
        },
        ..TextProps::default()
    });
    let mut e = Element::new(t.next_element_id(&kind), bounds, kind);
    e.sizing = Sizing::hug();
    e
}

/// Adds a text bound to `field` at the top level with its top-left corner
/// at `(x, y)` mm, as one undo step, and selects it. The bounds take the
/// size the layout gives the text with the shown data row, so the stored
/// bounds match what the canvas shows; `ph` is the printable height the
/// bounds stay inside.
pub fn add_text(editor: &mut Editor, field: &str, x: f64, y: f64, ph: f64) {
    editor.commit_pending();
    let (w, h) = FALLBACK_SIZE_MM;
    let mut element = field_text(editor.template(), field, Bounds::new(x, y, w, h));
    if let Some(m) = measure(editor, &element) {
        element.bounds.w = round_mm(m.w);
        element.bounds.h = round_mm(m.h);
    }
    let f = &mut element.bounds;
    f.x = round_mm(f.x.max(0.0));
    f.y = round_mm(f.y.clamp(0.0, (ph - f.h).max(0.0)));
    let command = Command::InsertElement {
        parent: None,
        index: None,
        element,
    };
    if let Some(ids) = editor.apply_ids(vec![command]) {
        editor.selection = ids;
    }
}

/// Returns the bounds the layout gives `element` added at the top level
/// with the shown data row; `None` when the draft does not render.
fn measure(editor: &Editor, element: &Element) -> Option<Bounds> {
    let mut draft = editor.template().clone();
    draft.elements.push(element.clone());
    let profile = editor.profile()?;
    let data = editor.data.selected_data();
    let label = editor
        .ws()
        .render_template(&editor.doc, &draft, &data)
        .ok()?;
    Resolved::from_render(&draft, &label, &profile).bounds(&element.id)
}

/// Paints the chip of the dragged field at the pointer, above all panels.
pub fn paint_ghost(ctx: &egui::Context) {
    let Some(drag) = DragAndDrop::payload::<FieldDrag>(ctx) else {
        return;
    };
    let Some(pos) = ctx.pointer_latest_pos() else {
        return;
    };
    ctx.set_cursor_icon(CursorIcon::Grabbing);
    let p = theme::palette(ctx.theme());
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("field-drag")));
    let text = format!("{}  {}", icon::TEXT_T, drag.field);
    let galley = painter.layout_no_wrap(text, FontId::proportional(12.5), p.on_accent);
    // Beside the arrow cursor, whose tip marks the drop point.
    let rect = Align2::LEFT_TOP.anchor_size(pos + GHOST_OFFSET, galley.size() + vec2(12.0, 6.0));
    painter.rect_filled(
        rect.translate(vec2(0.0, 1.0)),
        CornerRadius::same(theme::RADIUS),
        Color32::from_black_alpha(40),
    );
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), p.accent);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS),
        Stroke::new(1.0, p.accent),
        StrokeKind::Inside,
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, p.on_accent);
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::SizeMode;

    #[test]
    fn dropped_text_takes_the_last_point_size() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180);
        let f = Bounds::new(1.0, 1.0, 5.0, 3.0);
        let first = field_text(&t, "room", f);
        assert_eq!(first.id, "text-1");
        let ElementKind::Text(props) = &first.kind else {
            panic!("text expected");
        };
        assert_eq!(props.content, "{{ room }}");
        assert_eq!(props.size, FontSize::Points { pt: DEFAULT_POINTS });
        assert_eq!(first.sizing.width.mode, SizeMode::Hug);
        assert_eq!(first.sizing.height.mode, SizeMode::Hug);

        let mut bigger = first.clone();
        if let ElementKind::Text(p) = &mut bigger.kind {
            p.size = FontSize::Points { pt: 20.0 };
        }
        t.elements.push(bigger);
        let second = field_text(&t, "rack", f);
        assert_eq!(second.id, "text-2");
        assert_eq!(last_text_points(&t), Some(20.0));
    }
}
