//! Resolved layout of the shown data row: element boxes after hug, fill
//! and auto layout, and the label length, as the preview render drew them.
//! Also the rules that say which parts of a box the layout decides.

use std::collections::HashMap;

use stripsmith_app::ElementBounds;
use stripsmith_model::{Axis, Bounds, ElementRef, Node, SizeRule, Template};

/// Label length and element boxes of one rendered data row, in label
/// coordinates.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolved {
    /// Total length, margins included.
    pub length_mm: f64,
    /// Boxes by element id.
    bounds: HashMap<String, Bounds>,
}

impl Resolved {
    /// Returns the layout of a render `length_mm` long with the element
    /// boxes `bounds`.
    pub fn new(length_mm: f64, bounds: &[ElementBounds]) -> Self {
        Self {
            length_mm,
            bounds: bounds
                .iter()
                .map(|b| (b.element_id.clone(), b.bounds))
                .collect(),
        }
    }

    /// Returns the resolved box of element `id`; `None` for elements the
    /// render did not place (non-finite boxes) or that it did not know.
    pub fn bounds(&self, id: &str) -> Option<Bounds> {
        self.bounds.get(id).copied()
    }
}

/// Returns the box of element `id` in label coordinates as the stored tree
/// gives it without layout: a free chain of positions and sizes that hold
/// without layout. `None` where only the layout knows it.
pub fn stored_bounds(t: &Template, id: &str) -> Option<Bounds> {
    let n = t.walk().find(|n| n.element.id() == id)?;
    let p = n.absolute?;
    let e = n.element;
    Some(Bounds::new(
        p.x,
        p.y,
        e.known_size(Axis::X)?,
        e.known_size(Axis::Y)?,
    ))
}

/// Mode of a size rule, as menus and chips name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    Fixed,
    Hug,
    Fill,
}

impl SizeMode {
    /// Returns the mode of `rule`.
    pub fn of(rule: SizeRule) -> Self {
        match rule {
            SizeRule::Fixed(_) => SizeMode::Fixed,
            SizeRule::Hug(_) => SizeMode::Hug,
            SizeRule::Fill(_) => SizeMode::Fill,
        }
    }
}

/// Returns the axis of an index: 0 width (x), 1 height (y).
pub fn axis(index: usize) -> Axis {
    if index == 0 { Axis::X } else { Axis::Y }
}

/// Parts of an element's box the layout decides.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Placement {
    /// Id and display name of the auto-layout parent that places the
    /// element.
    pub placed_by: Option<(String, String)>,
    /// Mode that sets the width and the height, `None` for an axis that
    /// keeps a size of its own.
    pub sized: [Option<SizeMode>; 2],
}

impl Placement {
    /// Returns whether the layout decides anything of the box.
    pub fn is_free(&self) -> bool {
        self.placed_by.is_none() && self.sized == [None, None]
    }
}

/// Returns the node's name, else its id.
pub fn display_name(n: &Node) -> &str {
    n.name.as_deref().unwrap_or(&n.id)
}

/// Returns which parts of element `id`'s box the layout decides, as the
/// renderer resolves them: hug takes effect on kinds with a natural size;
/// fill exists only inside an auto-layout parent.
pub fn placement(t: &Template, id: &str) -> Placement {
    let Some(e) = t.element(id) else {
        return Placement::default();
    };
    let placed_by = match e {
        ElementRef::Auto(_) => t
            .parent_of(id)
            .ok()
            .flatten()
            .map(|p| (p.id.clone(), display_name(p).to_owned())),
        ElementRef::Free(_) => None,
    };
    let natural = e.node().has_natural_size();
    let sized = [0, 1].map(|i| match SizeMode::of(e.size_rule(axis(i))) {
        SizeMode::Hug if natural => Some(SizeMode::Hug),
        SizeMode::Fill => Some(SizeMode::Fill),
        _ => None,
    });
    Placement { placed_by, sized }
}

/// Returns whether an auto-layout parent places element `id`.
pub fn is_placed_by_layout(t: &Template, id: &str) -> bool {
    matches!(t.element(id), Some(ElementRef::Auto(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{
        Arrangement, AutoChild, AutoLayout, ElementKind, FontSize, FrameProps, FreeChild, FreeRule,
        Point, Size, TextProps,
    };

    #[test]
    fn placement_follows_kind_and_parent() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        let text = AutoChild {
            size: Size::both(SizeRule::hug()),
            node: Node::new(
                "text-1",
                ElementKind::Text(TextProps {
                    size: FontSize::Fixed(10.0),
                    ..TextProps::default()
                }),
            ),
        };
        let rect = AutoChild {
            size: Size {
                width: SizeRule::hug(),
                height: SizeRule::fill(),
            },
            node: Node::new("rect-1", ElementKind::Frame(FrameProps::rectangle())),
        };
        let mut group = Node::new(
            "group-1",
            ElementKind::Frame(FrameProps::container(Arrangement::Auto {
                layout: AutoLayout::default(),
                children: vec![text, rect],
            })),
        );
        group.name = Some("Row".into());
        t.elements.push(FreeChild {
            position: Point::default(),
            size: Size::<FreeRule>::fixed(10.0, 3.0),
            node: group,
        });

        let p = placement(&t, "text-1");
        assert_eq!(p.placed_by, Some(("group-1".into(), "Row".into())));
        assert_eq!(p.sized, [Some(SizeMode::Hug), Some(SizeMode::Hug)]);
        // A rect has no natural size; fill works inside the row.
        assert_eq!(placement(&t, "rect-1").sized, [None, Some(SizeMode::Fill)]);
        assert!(placement(&t, "group-1").is_free());
        assert!(is_placed_by_layout(&t, "rect-1"));
        assert!(!is_placed_by_layout(&t, "group-1"));
        assert_eq!(
            stored_bounds(&t, "group-1"),
            Some(Bounds::new(0.0, 0.0, 10.0, 3.0))
        );
        assert_eq!(stored_bounds(&t, "text-1"), None);
    }
}
