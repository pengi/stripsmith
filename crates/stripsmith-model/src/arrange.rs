//! Inference of auto-layout frames from the boxes of sibling elements, for
//! [`crate::Command::AutoLayout`].
//!
//! Rules:
//! - Elements whose vertical extents (y to bottom) overlap, directly or
//!   through a chain of overlapping elements, form one line. Lines are
//!   ordered top to bottom, items in a line left to right.
//! - A line of two or more items becomes a `Row` frame (`horizontal`): align
//!   `baseline` when all items are texts, else `center`.
//! - More than one line becomes a `Stack` frame (`vertical`, align and justify
//!   `start`) holding the rows and the single items of one-item lines.
//! - One line alone becomes just its row. A single element needs no frame:
//!   the selection stays unchanged.
//! - Each frame's gap is the median of its measured gaps (between
//!   consecutive items or lines), rounded to 0.1 mm, at least 0.
//! - Texts with a fixed font size and the new frames hug their content on
//!   both axes; other items keep their size rules. In a free parent the
//!   outer frame sits at the top-left corner of the boxes.

use crate::command::{ChildBounds, check_finite, sibling_indices};
use crate::element::{
    Arrangement, AutoLayout, ColumnAlign, ElementKind, FontSize, FrameProps, Justify, Node,
    RowAlign,
};
use crate::error::ModelError;
use crate::placement::{
    AutoChild, Axis, Bounds, Element, ElementRef, FreeChild, FreeRule, Size, SizeRule,
};
use crate::template::{IdAllocator, Template};

/// Overlap below this, in mm, counts as touching, not overlapping.
const EPS_MM: f64 = 1e-6;

/// One line of items side by side along the tape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    /// Indices into the input boxes, left to right.
    pub items: Vec<usize>,
    /// Gap between consecutive items in mm.
    pub gap: f64,
}

/// Lines stacked across the tape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Lines {
    /// Lines top to bottom.
    pub lines: Vec<Line>,
    /// Gap between consecutive lines in mm.
    pub gap: f64,
}

/// Returns the box enclosing all `bounds`; `None` for none.
pub(crate) fn enclosing(bounds: impl IntoIterator<Item = Bounds>) -> Option<Bounds> {
    bounds.into_iter().reduce(|b, f| {
        let (x, y) = (b.x.min(f.x), b.y.min(f.y));
        Bounds::new(
            x,
            y,
            b.right().max(f.right()) - x,
            b.bottom().max(f.bottom()) - y,
        )
    })
}

/// Returns the median of `gaps` rounded to 0.1 mm and at least 0; 0 for
/// none.
fn gap(mut gaps: Vec<f64>) -> f64 {
    if gaps.is_empty() {
        return 0.0;
    }
    gaps.sort_by(f64::total_cmp);
    let n = gaps.len();
    let median = if n % 2 == 1 {
        gaps[n / 2]
    } else {
        (gaps[n / 2 - 1] + gaps[n / 2]) / 2.0
    };
    let rounded = (median * 10.0).round() / 10.0;
    // Also maps -0.0 to 0.0.
    if rounded > 0.0 { rounded } else { 0.0 }
}

/// Groups `bounds` into lines. Fails with the indices of two items of one
/// line that overlap along the tape.
pub(crate) fn infer(bounds: &[Bounds]) -> Result<Lines, (usize, usize)> {
    let mut order: Vec<usize> = (0..bounds.len()).collect();
    order.sort_by(|&a, &b| {
        bounds[a]
            .y
            .total_cmp(&bounds[b].y)
            .then(bounds[a].x.total_cmp(&bounds[b].x))
    });
    // Sorted by top edge, an item overlaps the last line or none: every
    // earlier line ends at or above the last line's first top edge.
    let mut lines: Vec<(Vec<usize>, f64)> = Vec::new();
    for i in order {
        let f = bounds[i];
        match lines.last_mut() {
            Some((items, bottom)) if f.y < *bottom - EPS_MM => {
                items.push(i);
                *bottom = bottom.max(f.bottom());
            }
            _ => lines.push((vec![i], f.bottom())),
        }
    }
    let mut out = Vec::with_capacity(lines.len());
    for (mut items, _) in lines {
        items.sort_by(|&a, &b| bounds[a].x.total_cmp(&bounds[b].x));
        let mut gaps = Vec::new();
        for pair in items.windows(2) {
            let (a, b) = (bounds[pair[0]], bounds[pair[1]]);
            if b.x < a.right() - EPS_MM {
                return Err((pair[0], pair[1]));
            }
            gaps.push(b.x - a.right());
        }
        out.push(Line {
            gap: gap(gaps),
            items,
        });
    }
    let extents: Vec<Bounds> = out
        .iter()
        .filter_map(|l| enclosing(l.items.iter().map(|&i| bounds[i])))
        .collect();
    let gaps = extents.windows(2).map(|p| p[1].y - p[0].bottom()).collect();
    Ok(Lines {
        lines: out,
        gap: gap(gaps),
    })
}

/// Returns a frame named `name` that hugs `children` placed by `layout`.
fn frame(id: String, name: &str, layout: AutoLayout, children: Vec<AutoChild>) -> AutoChild {
    AutoChild {
        size: Size::both(SizeRule::hug()),
        node: Node {
            id,
            name: Some(name.to_owned()),
            kind: ElementKind::Frame(FrameProps::container(Arrangement::Auto {
                layout,
                children,
            })),
        },
    }
}

/// Builds the auto-layout tree for `items` (sibling elements) as arranged
/// by `lines`. `next_id` yields frame ids, outer frame first. Returns
/// `None` for a single item.
pub(crate) fn build(
    items: Vec<ElementRef<'_>>,
    lines: &Lines,
    mut next_id: impl FnMut() -> String,
) -> Option<AutoChild> {
    if items.len() < 2 {
        return None;
    }
    let mut items: Vec<Option<AutoChild>> = items
        .into_iter()
        .map(|e| {
            let fixed_text = matches!(
                e.kind(),
                ElementKind::Text(t) if matches!(t.size, FontSize::Fixed(_))
            );
            Some(AutoChild {
                size: if fixed_text {
                    Size::both(SizeRule::hug())
                } else {
                    e.size()
                },
                node: e.node().clone(),
            })
        })
        .collect();
    let stack_id = (lines.lines.len() > 1).then(&mut next_id);
    let mut rows = Vec::with_capacity(lines.lines.len());
    for line in &lines.lines {
        let mut members: Vec<AutoChild> =
            line.items.iter().filter_map(|&i| items[i].take()).collect();
        if members.len() == 1 {
            rows.extend(members.pop());
            continue;
        }
        let all_text = members
            .iter()
            .all(|e| matches!(e.node.kind, ElementKind::Text(_)));
        let align = if all_text {
            RowAlign::Baseline
        } else {
            RowAlign::Center
        };
        let layout = AutoLayout::row(line.gap, Justify::Start, align);
        rows.push(frame(next_id(), "Row", layout, members));
    }
    match stack_id {
        None => rows.pop(),
        Some(id) => {
            let layout = AutoLayout::column(lines.gap, Justify::Start, ColumnAlign::Start);
            Some(frame(id, "Stack", layout, rows))
        }
    }
}

/// Result of [`Command::AutoLayout`](crate::Command::AutoLayout) on a
/// template, computed without changing it.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoLayoutProposal {
    /// Common parent of the elements (`None`: the top level).
    pub parent: Option<String>,
    /// Indices of the elements among the parent's children, ascending.
    pub indices: Vec<usize>,
    /// The new outer frame with the elements in its subtree, placed for the
    /// parent and with its ids as the command would generate them; `None`
    /// for a single element, which stays unchanged.
    pub frame: Option<Element>,
}

/// Returns the box of `e` in its parent: from `given`, else from its
/// stored position and the sizes that hold without layout.
fn item_bounds(e: ElementRef<'_>, given: &[ChildBounds]) -> Result<Bounds, ModelError> {
    if let Some(b) = given.iter().find(|b| b.id == e.id()) {
        let b = b.bounds;
        check_finite("bounds", &[b.x, b.y, b.width, b.height])?;
        return Ok(b);
    }
    let missing = || ModelError::MissingBounds(e.id().to_owned());
    let p = e.position().ok_or_else(missing)?;
    let width = e.known_size(Axis::X).ok_or_else(missing)?;
    let height = e.known_size(Axis::Y).ok_or_else(missing)?;
    Ok(Bounds::new(p.x, p.y, width, height))
}

/// Returns the auto-layout frames [`Command::AutoLayout`](crate::Command::AutoLayout)
/// would build for the sibling elements `ids` of `t`, with `bounds` for the
/// boxes that depend on layout. Fails as the command does: on unknown or
/// duplicate ids, elements of different parents, no ids, missing boxes, and
/// two items of one row that overlap along the tape.
pub fn propose_auto_layout(
    t: &Template,
    ids: &[String],
    bounds: &[ChildBounds],
) -> Result<AutoLayoutProposal, ModelError> {
    let (parent, mut indices) = sibling_indices(t, ids)?;
    let siblings = t.children(parent.as_deref())?;
    let items: Vec<ElementRef<'_>> = indices.iter().filter_map(|&i| siblings.get(i)).collect();
    let boxes = items
        .iter()
        .map(|&e| item_bounds(e, bounds))
        .collect::<Result<Vec<_>, _>>()?;
    let lines = infer(&boxes).map_err(|(a, b)| ModelError::LayoutOverlap {
        a: items[a].id().to_owned(),
        b: items[b].id().to_owned(),
    })?;
    let mut alloc = IdAllocator::new(t);
    let kind = ElementKind::Frame(FrameProps::default());
    let outer = build(items, &lines, || alloc.next(&kind));
    let frame = outer.map(|outer| {
        if siblings.is_auto() {
            return Element::Auto(outer);
        }
        let corner = enclosing(boxes.iter().copied()).unwrap_or_default();
        Element::Free(FreeChild {
            position: corner.position(),
            size: Size::both(FreeRule::hug()),
            node: outer.node,
        })
    });
    indices.sort_unstable();
    Ok(AutoLayoutProposal {
        parent,
        indices,
        frame,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::TextProps;
    use crate::placement::Point;

    #[test]
    fn lines_and_gaps() {
        let bounds = [
            Bounds::new(10.0, 5.0, 8.0, 4.0),
            Bounds::new(0.0, 0.0, 20.0, 4.0),
            Bounds::new(0.0, 5.2, 8.0, 3.0),
            Bounds::new(20.04, 5.0, 3.0, 4.0),
        ];
        let a = infer(&bounds).unwrap();
        assert_eq!(a.lines.len(), 2);
        assert_eq!(a.lines[0].items, [1]);
        assert_eq!(a.lines[1].items, [2, 0, 3]);
        // Gaps 2.0 and 2.04: median 2.02, rounded 2.0.
        assert_eq!(a.lines[1].gap, 2.0);
        assert_eq!(a.gap, 1.0);
    }

    #[test]
    fn median_rounds_and_clamps() {
        assert_eq!(gap(vec![]), 0.0);
        assert_eq!(gap(vec![1.0, 3.0, 2.0]), 2.0);
        assert_eq!(gap(vec![1.0, 1.26]), 1.1);
        assert_eq!(gap(vec![-0.01]).to_bits(), 0.0f64.to_bits());
    }

    #[test]
    fn horizontal_overlap_in_a_line_fails() {
        let bounds = [
            Bounds::new(0.0, 0.0, 10.0, 4.0),
            Bounds::new(5.0, 1.0, 10.0, 4.0),
        ];
        assert_eq!(infer(&bounds), Err((0, 1)));
        // Touching edges are no overlap.
        let bounds = [
            Bounds::new(0.0, 0.0, 10.0, 4.0),
            Bounds::new(10.0, 1.0, 1.0, 4.0),
        ];
        assert!(infer(&bounds).is_ok());
    }

    #[test]
    fn stacked_singles_need_no_rows() {
        let bounds = [
            Bounds::new(0.0, 0.0, 10.0, 4.0),
            Bounds::new(2.0, 4.0, 10.0, 4.0),
        ];
        let a = infer(&bounds).unwrap();
        let items: Vec<FreeChild> = bounds
            .iter()
            .enumerate()
            .map(|(i, f)| FreeChild {
                position: f.position(),
                size: Size::<FreeRule>::fixed(f.width, f.height),
                node: Node::new(format!("text-{i}"), ElementKind::Text(TextProps::default())),
            })
            .collect();
        let mut n = 0;
        let g = build(items.iter().map(ElementRef::Free).collect(), &a, || {
            n += 1;
            format!("frame-{n}")
        })
        .unwrap();
        assert_eq!(g.node.id, "frame-1");
        assert_eq!(g.node.name.as_deref(), Some("Stack"));
        assert_eq!(g.size, Size::both(SizeRule::hug()));
        let children = g.node.children();
        assert_eq!(children.len(), 2);
        // Fit-box text keeps its fixed size.
        assert_eq!(
            children.get(1).unwrap().size(),
            Size::<SizeRule>::fixed(10.0, 4.0)
        );
        assert_eq!(g.node.auto_layout().unwrap().gap(), 0.0);
    }

    #[test]
    fn proposal_matches_the_command_without_applying() {
        let mut t = Template::new("t", crate::Media::default());
        for (i, x) in [0.0, 12.0].into_iter().enumerate() {
            t.elements.push(FreeChild {
                position: Point::new(x, 0.0),
                size: Size::<FreeRule>::fixed(10.0, 4.0),
                node: Node::new(
                    format!("frame-{}", i + 1),
                    ElementKind::Frame(FrameProps::default()),
                ),
            });
        }
        let ids = vec!["frame-1".to_owned(), "frame-2".to_owned()];
        let before = t.clone();
        let p = propose_auto_layout(&t, &ids, &[]).unwrap();
        assert_eq!(t, before);
        assert_eq!((p.parent, p.indices), (None, vec![0, 1]));
        let frame = p.frame.unwrap();
        assert_eq!(frame.id(), "frame-3");
        assert_eq!(frame.node().auto_layout().unwrap().gap(), 2.0);
        crate::Command::AutoLayout {
            ids: ids.clone(),
            bounds: Vec::new(),
        }
        .apply(&mut t)
        .unwrap();
        let Element::Free(frame) = frame else {
            panic!("expected free frame");
        };
        assert_eq!(t.elements, [frame]);

        let single = propose_auto_layout(&before, &ids[..1], &[]).unwrap();
        assert_eq!(single.frame, None);
        assert_eq!(
            propose_auto_layout(&before, &[], &[]),
            Err(ModelError::EmptySelection)
        );
    }
}
