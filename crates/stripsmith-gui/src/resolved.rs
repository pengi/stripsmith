//! Resolved layout of the shown data row: element bounds after hug, fill
//! and auto layout, and the label length, as the preview render drew them.
//! Also the rules that say which parts of the bounds the layout decides.

use std::collections::HashMap;

use stripsmith_model::{Bounds, DeviceProfile, Element, SizeMode, Template};
use stripsmith_render::RenderedLabel;

/// Resolved bounds closer than this to the stored tree, mm, count as the
/// stored bounds: the round trip through dots leaves floating-point tails.
const SAME_MM: f64 = 1e-4;

/// Rounds to 1e-6 mm, removing the tails of the dot conversion.
fn micro(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Label length and element bounds of one rendered data row, in the
/// coordinates of [`stripsmith_model::Node::absolute`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolved {
    /// Total length, margins included.
    pub length_mm: f64,
    /// Bounds by element id; those within [`SAME_MM`] of the stored tree
    /// are the stored bounds exactly.
    bounds: HashMap<String, Bounds>,
}

impl Resolved {
    /// Returns the layout `label` was drawn with; `template` is the
    /// template before binding, whose tree the render keeps.
    pub fn from_render(
        template: &Template,
        label: &RenderedLabel,
        profile: &DeviceProfile,
    ) -> Self {
        let leading = label.geometry.leading_mm;
        let dots: HashMap<&str, _> = label
            .bounds
            .iter()
            .map(|f| (f.element_id.as_str(), f))
            .collect();
        let mut bounds = HashMap::new();
        for n in template.walk() {
            let Some(d) = dots.get(n.element.id.as_str()) else {
                continue;
            };
            let (x0, x1) = (profile.x_dots_to_mm(d.x0), profile.x_dots_to_mm(d.x1));
            let (y0, y1) = (profile.y_dots_to_mm(d.y0), profile.y_dots_to_mm(d.y1));
            let f = Bounds {
                x: micro(x0 - leading),
                y: micro(y0),
                w: micro(x1 - x0),
                h: micro(y1 - y0),
                rotation: n.absolute.rotation,
            };
            let a = n.absolute;
            let same = [(f.x, a.x), (f.y, a.y), (f.w, a.w), (f.h, a.h)]
                .iter()
                .all(|(r, s)| (r - s).abs() < SAME_MM);
            bounds.insert(n.element.id.clone(), if same { a } else { f });
        }
        Self {
            length_mm: label.length_mm,
            bounds,
        }
    }

    /// Returns the resolved bounds of element `id`; `None` for elements the
    /// render did not place (non-finite bounds) or that it did not know.
    pub fn bounds(&self, id: &str) -> Option<Bounds> {
        self.bounds.get(id).copied()
    }
}

/// Parts of an element's bounds the layout decides.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Placement {
    /// Id and display name of the auto-layout parent that places the
    /// element; its stored x and y are hints.
    pub placed_by: Option<(String, String)>,
    /// Mode that sets the width and the height, `None`
    /// for an axis that keeps the stored size.
    pub sized: [Option<SizeMode>; 2],
}

impl Placement {
    /// Returns whether the layout decides anything of the bounds.
    pub fn is_free(&self) -> bool {
        self.placed_by.is_none() && self.sized == [None, None]
    }
}

/// Returns the element's name, else its id.
pub fn display_name(e: &Element) -> &str {
    e.name.as_deref().unwrap_or(&e.id)
}

/// Returns which parts of element `id`'s bounds the layout decides, as
/// the renderer resolves them: hug takes effect on kinds with a natural
/// size, fill only inside an auto-layout parent.
pub fn placement(t: &Template, id: &str) -> Placement {
    let Some(e) = t.element(id) else {
        return Placement::default();
    };
    let parent = t.parent_of(id).ok().flatten();
    let auto_parent = parent.filter(|p| p.auto_layout().is_some());
    let axis = |mode: SizeMode| match mode {
        SizeMode::Hug if e.has_natural_size() => Some(SizeMode::Hug),
        SizeMode::Fill if auto_parent.is_some() => Some(SizeMode::Fill),
        _ => None,
    };
    Placement {
        placed_by: auto_parent.map(|p| (p.id.clone(), display_name(p).to_owned())),
        sized: [axis(e.sizing.width.mode), axis(e.sizing.height.mode)],
    }
}

/// Returns whether an auto-layout parent places element `id`.
pub fn is_placed_by_layout(t: &Template, id: &str) -> bool {
    t.parent_of(id)
        .ok()
        .flatten()
        .is_some_and(|p| p.auto_layout().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{AutoLayout, ElementKind, FontSize, FrameProps, Sizing, TextProps};

    #[test]
    fn placement_follows_kind_and_parent() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180);
        let mut text = Element::new(
            "text-1",
            Bounds::new(0.0, 0.0, 5.0, 3.0),
            ElementKind::Text(TextProps {
                size: FontSize::Points { pt: 10.0 },
                ..TextProps::default()
            }),
        );
        text.sizing = Sizing::hug();
        let mut rect = Element::new(
            "rect-1",
            Bounds::new(0.0, 0.0, 5.0, 3.0),
            ElementKind::Frame(FrameProps::rectangle()),
        );
        rect.sizing = Sizing::hug();
        rect.sizing.height.mode = SizeMode::Fill;
        let mut group = Element::new(
            "group-1",
            Bounds::new(0.0, 0.0, 10.0, 3.0),
            ElementKind::Frame(FrameProps {
                layout: Some(AutoLayout::default()),
                ..FrameProps::default()
            }),
        );
        group.name = Some("Row".into());
        group.children = vec![text, rect];
        t.elements.push(group);

        let p = placement(&t, "text-1");
        assert_eq!(p.placed_by, Some(("group-1".into(), "Row".into())));
        assert_eq!(p.sized, [Some(SizeMode::Hug), Some(SizeMode::Hug)]);
        // A rect has no natural size; fill works inside the row.
        assert_eq!(placement(&t, "rect-1").sized, [None, Some(SizeMode::Fill)]);
        assert!(placement(&t, "group-1").is_free());
        assert!(is_placed_by_layout(&t, "rect-1"));
        assert!(!is_placed_by_layout(&t, "group-1"));
    }
}
