//! Auto layout of the selection ([`crate::actions::EditAction::AutoLayout`]):
//! the frames the model would infer for the selection's outermost
//! elements, the action itself, and the canvas preview of the proposed
//! frames while its button or menu entry is hovered.

use eframe::egui::{self, Align2, Id, Painter, Shape, Stroke, pos2};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    AutoLayoutProposal, Axis, Bounds, ChildBounds, Command, Element, ElementRef, LayoutDirection,
    Point, propose_auto_layout,
};

use crate::layout_overlay::{format_mm, pill};
use crate::mapping::Mapping;
use crate::state::{Editor, outermost};
use crate::theme::Palette;

/// Reason the action refuses fewer than two elements.
pub const NEEDS_TWO: &str = "Select two or more elements";
/// Reason the action refuses elements of different parents.
pub const SIBLINGS_ONLY: &str = "Cannot lay out elements of different parents";
/// Space between nested preview outlines, points.
const NEST_GAP: f32 = 3.0;
/// Distance of a frame tag from the frame's corner, points.
const TAG_GAP: f32 = 3.0;

/// Frames the action would create, for the canvas preview.
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    /// Parent of the selected elements (`None`: the top level).
    pub parent: Option<String>,
    /// The proposed outer frame, placed for the parent.
    pub group: Element,
}

/// One proposed frame as the preview draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewBox {
    /// Bounds of the frame's elements in label coordinates, as the canvas
    /// shows them.
    pub bounds: Bounds,
    pub direction: LayoutDirection,
    pub gap_mm: f64,
    /// 0 for the outer frame, 1 for the frames inside it.
    pub depth: usize,
}

/// Auto layout of the selection as the action would apply it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The selection's outermost elements, in draw order.
    pub ids: Vec<String>,
    /// Boxes in the parent of the elements whose box depends on layout,
    /// as the canvas shows them: the inference works on what the user
    /// sees, and the action applies what the preview showed.
    pub bounds: Vec<ChildBounds>,
    pub proposal: AutoLayoutProposal,
    /// The proposed outer frame, taken from `proposal`.
    pub group: Element,
}

/// Returns the plan for the selection's outermost elements, or the
/// reason the action cannot run, worded for a hover text.
pub fn plan(editor: &Editor) -> Result<Plan, String> {
    let t = editor.template();
    let ids = outermost(t, &editor.selection);
    if ids.len() < 2 {
        return Err(NEEDS_TWO.to_owned());
    }
    let parent = |id: &String| t.location(id).ok().map(|l| l.parent);
    if ids.iter().any(|id| parent(id) != parent(&ids[0])) {
        return Err(SIBLINGS_ONLY.to_owned());
    }
    let bounds = shown_bounds(editor, &ids);
    let mut proposal =
        propose_auto_layout(t, &ids, &bounds).map_err(|e| headline(&e.to_string()))?;
    let group = proposal.frame.take().ok_or_else(|| NEEDS_TWO.to_owned())?;
    Ok(Plan {
        ids,
        bounds,
        proposal,
        group,
    })
}

/// Rounds to 1e-6 mm: differences of resolved boxes carry float tails.
fn micro(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Returns the boxes in their parent, as the canvas shows them, of those
/// of `ids` whose box depends on layout: placed by an auto layout, or with
/// a size only the layout gives. The others have their box stored.
fn shown_bounds(editor: &Editor, ids: &[String]) -> Vec<ChildBounds> {
    let t = editor.template();
    ids.iter()
        .filter_map(|id| {
            let e = t.element(id)?;
            let stored = e.position().is_some()
                && e.known_size(Axis::X).is_some()
                && e.known_size(Axis::Y).is_some();
            if stored {
                return None;
            }
            let shown = editor.bounds(id)?;
            let position = match e.position() {
                Some(p) => p,
                None => {
                    let parent = t.location(id).ok()?.parent;
                    let origin = match parent {
                        Some(p) => editor.bounds(&p)?.position(),
                        None => Point::default(),
                    };
                    Point::new(micro(shown.x - origin.x), micro(shown.y - origin.y))
                }
            };
            Some(ChildBounds {
                id: id.clone(),
                bounds: Bounds::new(position.x, position.y, shown.width, shown.height),
            })
        })
        .collect()
}

/// Returns `message` without its `[error code]: ` prefix; hover texts of
/// disabled controls state the reason only.
fn headline(message: &str) -> String {
    match message.split_once("]: ") {
        Some((code, rest)) if code.starts_with('[') => rest.to_owned(),
        _ => message.to_owned(),
    }
}

/// Wraps the selection's outermost elements in the inferred auto-layout
/// frames as one undo step and selects the outer frame. A refusal shows
/// as an error toast.
pub fn perform(editor: &mut Editor) {
    editor.commit_pending();
    let plan = match plan(editor) {
        Ok(plan) => plan,
        Err(reason) => {
            editor.report(format!("[layout error]: {reason}"));
            return;
        }
    };
    let command = Command::AutoLayout {
        ids: plan.ids,
        bounds: plan.bounds,
    };
    if let Some(new_ids) = editor.apply_ids(vec![command])
        && !new_ids.is_empty()
    {
        editor.selection = new_ids;
    }
}

fn hover_id() -> Id {
    Id::unique("auto-layout-hover")
}

/// Records that the action's button or menu entry is hovered in this
/// pass; the canvas then previews the proposed frames.
pub fn mark_hovered(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(hover_id(), pass));
}

/// Sets the canvas preview from the hover state of this pass. Runs after
/// every panel, wherever the dock puts the canvas, so the canvas shows
/// the preview from the next pass on; see [`crate::app`].
pub fn update_preview(ctx: &egui::Context, editor: &mut Editor) {
    let pass = ctx.cumulative_pass_nr();
    let hovered = ctx.data(|d| d.get_temp::<u64>(hover_id())) == Some(pass);
    editor.canvas.layout_preview =
        hovered
            .then(|| plan(editor).ok())
            .flatten()
            .map(|plan| Preview {
                parent: plan.proposal.parent,
                group: plan.group,
            });
}

/// Returns the boxes of `group` and the frames inside it, outer first.
/// `bounds_of` gives the bounds of an existing element in label
/// coordinates; each frame's box is the box enclosing its elements' bounds,
/// so the preview follows the canvas rather than the stored bounds.
pub fn boxes(group: &Element, bounds_of: &dyn Fn(&str) -> Option<Bounds>) -> Vec<PreviewBox> {
    let mut out = Vec::new();
    collect(group.as_ref(), 0, bounds_of, &mut out);
    out
}

/// Appends the boxes of `e` and its nested frames; returns the bounds of
/// `e`'s elements, `None` when none has bounds.
fn collect(
    e: ElementRef<'_>,
    depth: usize,
    bounds_of: &dyn Fn(&str) -> Option<Bounds>,
    out: &mut Vec<PreviewBox>,
) -> Option<Bounds> {
    let Some(layout) = e.node().auto_layout() else {
        return bounds_of(e.id());
    };
    let at = out.len();
    out.push(PreviewBox {
        bounds: Bounds::new(0.0, 0.0, 0.0, 0.0),
        direction: layout.direction(),
        gap_mm: layout.gap(),
        depth,
    });
    let bounds: Vec<Bounds> = e
        .children()
        .iter()
        .filter_map(|c| collect(c, depth + 1, bounds_of, out))
        .collect();
    match enclosing(&bounds) {
        Some(b) => {
            out[at].bounds = b;
            Some(b)
        }
        None => {
            out.remove(at);
            None
        }
    }
}

fn enclosing(bounds: &[Bounds]) -> Option<Bounds> {
    let (x0, y0, x1, y1) = bounds.iter().fold(None, |acc, f| {
        Some(match acc {
            None => (f.x, f.y, f.right(), f.bottom()),
            Some((x0, y0, x1, y1)) => (
                f64::min(x0, f.x),
                f64::min(y0, f.y),
                f64::max(x1, f.right()),
                f64::max(y1, f.bottom()),
            ),
        })
    })?;
    Some(Bounds::new(x0, y0, x1 - x0, y1 - y0))
}

/// Paints the preview of the proposed frames: a dashed outline per frame,
/// with a tag of its direction and gap at its top-left corner.
pub fn paint(painter: &Painter, mapping: &Mapping, editor: &Editor, p: &Palette) {
    let Some(preview) = &editor.canvas.layout_preview else {
        return;
    };
    let bounds_of = |id: &str| editor.bounds(id);
    let stroke = Stroke::new(1.5, p.accent);
    for b in boxes(&preview.group, &bounds_of) {
        let grow = NEST_GAP * if b.depth == 0 { 2.0 } else { 1.0 };
        let r = mapping.bounds_rect(&b.bounds).expand(grow);
        let corners = [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
            r.left_top(),
        ];
        painter.extend(Shape::dashed_line(&corners, stroke, 5.0, 3.0));
        let glyph = match b.direction {
            LayoutDirection::Horizontal => icon::ARROW_RIGHT,
            LayoutDirection::Vertical => icon::ARROW_DOWN,
        };
        let text = format!("{glyph} {}", format_mm(b.gap_mm));
        // The outer tag sits above the outline, inner ones left of theirs,
        // so no tag covers the content.
        let (at, anchor) = if b.depth == 0 {
            (pos2(r.left(), r.top() - TAG_GAP), Align2::LEFT_BOTTOM)
        } else {
            (pos2(r.left() - TAG_GAP, r.top()), Align2::RIGHT_TOP)
        };
        pill(painter, &text, at, anchor, p.accent, p.on_accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolved::stored_bounds;
    use crate::test_tree::free;
    use stripsmith_model::{ElementKind, FontSize, TextProps};

    fn text(id: &str, b: [f64; 4]) -> stripsmith_model::FreeChild {
        free(
            id,
            b,
            ElementKind::Text(TextProps {
                size: FontSize::Fixed(14.0),
                ..TextProps::default()
            }),
        )
    }

    #[test]
    fn preview_boxes_follow_the_proposal() {
        let mut t = crate::test_tree::template(24.0);
        t.elements = vec![
            text("text-1", [2.0, 1.0, 20.0, 7.0]),
            text("text-2", [2.0, 9.0, 15.0, 5.0]),
            text("text-3", [18.5, 9.2, 12.0, 5.0]),
        ];
        let before = t.clone();
        let ids: Vec<String> = ["text-1", "text-2", "text-3"].map(String::from).into();
        let proposal = propose_auto_layout(&t, &ids, &[]).unwrap();
        assert_eq!(t, before, "a proposal leaves the template unchanged");
        let group = proposal.frame.unwrap();
        let bounds_of = |id: &str| stored_bounds(&t, id);
        let b = boxes(&group, &bounds_of);
        assert_eq!(b.len(), 2);
        assert_eq!(
            (b[0].direction, b[0].gap_mm, b[0].depth),
            (LayoutDirection::Vertical, 1.0, 0)
        );
        let near = |a: Bounds, b: Bounds| {
            [
                (a.x, b.x),
                (a.y, b.y),
                (a.width, b.width),
                (a.height, b.height),
            ]
            .iter()
            .all(|(u, v)| (u - v).abs() < 1e-9)
        };
        assert!(
            near(b[0].bounds, Bounds::new(2.0, 1.0, 28.5, 13.2)),
            "{b:?}"
        );
        assert_eq!(
            (b[1].direction, b[1].gap_mm, b[1].depth),
            (LayoutDirection::Horizontal, 1.5, 1)
        );
        assert!(near(b[1].bounds, Bounds::new(2.0, 9.0, 28.5, 5.2)), "{b:?}");

        let applied = {
            let mut t = t.clone();
            Command::AutoLayout {
                ids,
                bounds: Vec::new(),
            }
            .apply(&mut t)
            .unwrap();
            t
        };
        assert_eq!(applied.elements.len(), 1);
        assert_eq!(
            Element::Free(applied.elements[0].clone()),
            group,
            "the command builds the proposal"
        );
    }

    #[test]
    fn overlap_refusal_drops_the_code() {
        assert_eq!(
            headline("[model error]: Cannot infer layout of `a` and `b`: overlapping in one row"),
            "Cannot infer layout of `a` and `b`: overlapping in one row"
        );
        assert_eq!(headline("plain"), "plain");
    }
}
