//! Inference of auto-layout frames from the geometry of sibling elements,
//! for [`crate::Command::AutoLayout`].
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
//! - Texts with a size in points and the new frames get hug sizing on both
//!   axes. Frame bounds enclose their children, so the outer
//!   frame keeps the position of the selection's bounds.

use crate::element::{
    AutoLayout, Bounds, CrossAlign, Element, ElementKind, FontSize, FrameProps, Justify,
    LayoutDirection, SizeMode,
};
use crate::error::ModelError;
use crate::template::{IdAllocator, Template};

/// Overlap below this, in mm, counts as touching, not overlapping.
const EPS_MM: f64 = 1e-6;

/// One line of items side by side along the tape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    /// Indices into the input bounds, left to right.
    pub items: Vec<usize>,
    /// Gap between consecutive items in mm.
    pub gap_mm: f64,
}

/// Lines stacked across the tape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Arrangement {
    /// Lines top to bottom.
    pub lines: Vec<Line>,
    /// Gap between consecutive lines in mm.
    pub gap_mm: f64,
}

/// Returns the box enclosing all `bounds`, unrotated; `None` for none.
pub(crate) fn enclosing(bounds: impl IntoIterator<Item = Bounds>) -> Option<Bounds> {
    bounds.into_iter().fold(None, |acc, f| {
        Some(match acc {
            None => Bounds::new(f.x, f.y, f.w, f.h),
            Some(b) => {
                let (x, y) = (b.x.min(f.x), b.y.min(f.y));
                Bounds::new(
                    x,
                    y,
                    b.right().max(f.right()) - x,
                    b.bottom().max(f.bottom()) - y,
                )
            }
        })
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
pub(crate) fn infer(bounds: &[Bounds]) -> Result<Arrangement, (usize, usize)> {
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
            gap_mm: gap(gaps),
            items,
        });
    }
    let extents: Vec<Bounds> = out
        .iter()
        .filter_map(|l| enclosing(l.items.iter().map(|&i| bounds[i])))
        .collect();
    let gaps = extents.windows(2).map(|p| p[1].y - p[0].bottom()).collect();
    Ok(Arrangement {
        lines: out,
        gap_mm: gap(gaps),
    })
}

/// Returns a hug frame named `name` around `children`, whose bounds are in
/// the parent's coordinates: the frame's bounds enclose theirs, and their
/// bounds become relative to it.
fn frame(id: String, name: &str, layout: AutoLayout, mut children: Vec<Element>) -> Element {
    let bounds =
        enclosing(children.iter().map(|c| c.bounds)).unwrap_or(Bounds::new(0.0, 0.0, 0.0, 0.0));
    for c in &mut children {
        c.bounds.x -= bounds.x;
        c.bounds.y -= bounds.y;
    }
    let mut g = Element::new(
        id,
        bounds,
        ElementKind::Frame(FrameProps {
            layout: Some(layout),
            ..FrameProps::default()
        }),
    );
    g.name = Some(name.to_owned());
    g.sizing = crate::element::Sizing::hug();
    g.children = children;
    g
}

/// Builds the auto-layout tree for `items` (sibling elements, bounds in
/// their parent's coordinates) as arranged by `arrangement`. `next_id`
/// yields frame ids, outer frame first. Returns `None` for a single item.
pub(crate) fn build(
    items: Vec<Element>,
    arrangement: &Arrangement,
    mut next_id: impl FnMut() -> String,
) -> Option<Element> {
    if items.len() < 2 {
        return None;
    }
    let mut items: Vec<Option<Element>> = items
        .into_iter()
        .map(|mut e| {
            if matches!(&e.kind, ElementKind::Text(t) if matches!(t.size, FontSize::Points { .. }))
            {
                e.sizing.width.mode = SizeMode::Hug;
                e.sizing.height.mode = SizeMode::Hug;
            }
            Some(e)
        })
        .collect();
    let stack_id = (arrangement.lines.len() > 1).then(&mut next_id);
    let mut lines = Vec::with_capacity(arrangement.lines.len());
    for line in &arrangement.lines {
        let mut members: Vec<Element> =
            line.items.iter().filter_map(|&i| items[i].take()).collect();
        if members.len() == 1 {
            lines.extend(members.pop());
            continue;
        }
        let all_text = members
            .iter()
            .all(|e| matches!(e.kind, ElementKind::Text(_)));
        let layout = AutoLayout {
            direction: LayoutDirection::Horizontal,
            gap_mm: line.gap_mm,
            align: if all_text {
                CrossAlign::Baseline
            } else {
                CrossAlign::Center
            },
            ..AutoLayout::default()
        };
        lines.push(frame(next_id(), "Row", layout, members));
    }
    match stack_id {
        None => lines.pop(),
        Some(id) => {
            let layout = AutoLayout {
                direction: LayoutDirection::Vertical,
                gap_mm: arrangement.gap_mm,
                justify: Justify::Start,
                align: CrossAlign::Start,
                ..AutoLayout::default()
            };
            Some(frame(id, "Stack", layout, lines))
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
    /// The new outer frame with the elements in its subtree, its bounds in
    /// the parent's coordinates and its ids as the command would generate
    /// them; `None` for a single element, which stays unchanged.
    pub frame: Option<Element>,
}

/// Returns the auto-layout frames [`Command::AutoLayout`](crate::Command::AutoLayout)
/// would build for the sibling elements `ids` of `t`. Fails as the command
/// does: on unknown or duplicate ids, elements of different parents, no
/// ids, and two items of one row that overlap along the tape.
pub fn propose_auto_layout(t: &Template, ids: &[String]) -> Result<AutoLayoutProposal, ModelError> {
    let (parent, mut indices) = crate::command::sibling_indices(t, ids)?;
    let siblings = t.siblings(parent.as_deref())?;
    let items: Vec<Element> = indices.iter().map(|&i| siblings[i].clone()).collect();
    let bounds: Vec<Bounds> = items.iter().map(|e| e.bounds).collect();
    let arrangement = infer(&bounds).map_err(|(a, b)| ModelError::LayoutOverlap {
        a: items[a].id.clone(),
        b: items[b].id.clone(),
    })?;
    let mut alloc = IdAllocator::new(t);
    let kind = ElementKind::Frame(FrameProps::default());
    let frame = build(items, &arrangement, || alloc.next(&kind));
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
        assert_eq!(a.lines[1].gap_mm, 2.0);
        assert_eq!(a.gap_mm, 1.0);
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
        let items = bounds
            .iter()
            .enumerate()
            .map(|(i, f)| {
                Element::new(
                    format!("text-{i}"),
                    *f,
                    ElementKind::Text(Default::default()),
                )
            })
            .collect();
        let mut n = 0;
        let g = build(items, &a, || {
            n += 1;
            format!("frame-{n}")
        })
        .unwrap();
        assert_eq!(g.id, "frame-1");
        assert_eq!(g.name.as_deref(), Some("Stack"));
        assert_eq!(g.bounds, Bounds::new(0.0, 0.0, 12.0, 8.0));
        assert_eq!(g.children.len(), 2);
        assert_eq!(g.children[1].bounds, Bounds::new(2.0, 4.0, 10.0, 4.0));
        assert_eq!(g.auto_layout().unwrap().gap_mm, 0.0);
    }

    #[test]
    fn proposal_matches_the_command_without_applying() {
        let mut t = Template::new("t", crate::TapeSpec::default());
        for (i, x) in [0.0, 12.0].into_iter().enumerate() {
            t.elements.push(Element::new(
                format!("frame-{}", i + 1),
                Bounds::new(x, 0.0, 10.0, 4.0),
                ElementKind::Frame(Default::default()),
            ));
        }
        let ids = vec!["frame-1".to_owned(), "frame-2".to_owned()];
        let before = t.clone();
        let p = propose_auto_layout(&t, &ids).unwrap();
        assert_eq!(t, before);
        assert_eq!((p.parent, p.indices), (None, vec![0, 1]));
        let frame = p.frame.unwrap();
        assert_eq!(frame.id, "frame-3");
        assert_eq!(frame.auto_layout().unwrap().gap_mm, 2.0);
        crate::Command::AutoLayout { ids: ids.clone() }
            .apply(&mut t)
            .unwrap();
        assert_eq!(t.elements, [frame]);

        let single = propose_auto_layout(&before, &ids[..1]).unwrap();
        assert_eq!(single.frame, None);
        assert_eq!(
            propose_auto_layout(&before, &[]),
            Err(ModelError::EmptySelection)
        );
    }
}
