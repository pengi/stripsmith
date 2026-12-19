//! Fields dragged onto the label, from the data panel's column headers or
//! the Fields panel's rows: the drag payload, the field chip that follows
//! the pointer, and the text element a drop adds.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, DragAndDrop, FontId, Id, LayerId, Order,
    Stroke, StrokeKind, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    Bounds, Command, Element, ElementKind, FontSize, FreeChild, FreeRule, Node, Point, Size,
    Template, TextProps,
};

use crate::state::{Editor, round_mm};
use crate::theme;

/// Point size of a dropped field when the template has no text in points.
pub const DEFAULT_POINTS: f64 = 14.0;

/// Offset of the dragged field chip from the pointer, points.
const GHOST_OFFSET: egui::Vec2 = vec2(14.0, 8.0);

/// Drag-and-drop payload of a data panel column header or a Fields panel
/// row.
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
        .filter_map(|n| match n.element.kind() {
            ElementKind::Text(TextProps {
                size: FontSize::Fixed(pt),
                ..
            }) => Some(*pt),
            _ => None,
        })
        .last()
}

/// Returns a hug text bound to `field` at `position`, with the size of the
/// template's most recent text in points, else [`DEFAULT_POINTS`].
pub fn field_text(t: &Template, field: &str, position: Point) -> FreeChild {
    let kind = ElementKind::Text(TextProps {
        content: format!("{{{{ {field} }}}}"),
        size: FontSize::Fixed(last_text_points(t).unwrap_or(DEFAULT_POINTS)),
        ..TextProps::default()
    });
    FreeChild {
        position,
        size: Size::both(FreeRule::hug()),
        node: Node::new(t.next_element_id(&kind), kind),
    }
}

/// Adds a text bound to `field` at the top level with its top-left corner
/// at `(x, y)` mm, as one undo step, and selects it. The text hugs its
/// content; the height the layout gives it with the shown data row keeps
/// it inside the printable height `ph`.
pub fn add_text(editor: &mut Editor, field: &str, x: f64, y: f64, ph: f64) {
    editor.commit_pending();
    let mut element = field_text(editor.template(), field, Point::new(x, y));
    let height = measure(editor, &element).map_or(0.0, |m| m.height);
    let p = &mut element.position;
    p.x = round_mm(p.x.max(0.0));
    p.y = round_mm(p.y.clamp(0.0, (ph - height).max(0.0)));
    let command = Command::InsertElement {
        parent: None,
        index: None,
        element: Element::Free(element),
    };
    if let Some(ids) = editor.apply_ids(vec![command]) {
        editor.selection = ids;
    }
}

/// Returns the box the layout gives `element` added at the top level with
/// the shown data row; `None` when the draft does not render.
fn measure(editor: &Editor, element: &FreeChild) -> Option<Bounds> {
    let mut draft = editor.template().clone();
    draft.elements.push(element.clone());
    let data = editor.data.selected_data();
    // The scene holds the resolved boxes; nothing needs rasterizing.
    let label = editor
        .ws()
        .template_scene(&editor.doc, &draft, &data)
        .ok()?;
    label
        .bounds
        .iter()
        .find(|b| b.element_id == element.node.id)
        .map(|b| b.bounds)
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
    use stripsmith_model::{Axis, SizeRule};

    #[test]
    fn dropped_text_takes_the_last_point_size() {
        let mut t = crate::test_tree::template(12.0);
        let at = Point::new(1.0, 1.0);
        let first = field_text(&t, "room", at);
        assert_eq!(first.node.id, "text-1");
        let ElementKind::Text(props) = &first.node.kind else {
            panic!("text expected");
        };
        assert_eq!(props.content, "{{ room }}");
        assert_eq!(props.size, FontSize::Fixed(DEFAULT_POINTS));
        let e = stripsmith_model::ElementRef::Free(&first);
        assert_eq!(e.size_rule(Axis::X), SizeRule::hug());
        assert_eq!(e.size_rule(Axis::Y), SizeRule::hug());

        let mut bigger = first.clone();
        if let ElementKind::Text(p) = &mut bigger.node.kind {
            p.size = FontSize::Fixed(20.0);
        }
        t.elements.push(bigger);
        let second = field_text(&t, "rack", at);
        assert_eq!(second.node.id, "text-2");
        assert_eq!(last_text_points(&t), Some(20.0));
    }
}
