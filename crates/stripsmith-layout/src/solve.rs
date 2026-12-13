//! Layout computation: intrinsic sizes bottom-up, then final sizes and
//! positions top-down, one axis at a time.
//!
//! Without wrapping, the two axes are independent: a node's height never
//! depends on its width. Each axis is therefore solved on its own, and
//! baselines travel with the vertical pass.

use crate::style::{
    Align, Arrangement, AutoLayout, Axis, Justify, SizeMode, SizeRule, finite, non_negative,
};
use crate::tree::{LayoutTree, NodeId, NodeKind};

/// Space offered to a node; `None` means unbounded.
///
/// ```
/// use stripsmith_layout::Available;
///
/// let available = Available::new(Some(62.0), None);
/// assert_eq!(available.width, Some(62.0));
/// assert_eq!(Available::UNBOUNDED.height, None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Available {
    pub width: Option<f64>,
    pub height: Option<f64>,
}

impl Available {
    /// Space unbounded on both axes.
    pub const UNBOUNDED: Self = Self::new(None, None);

    /// Returns the given available space.
    pub const fn new(width: Option<f64>, height: Option<f64>) -> Self {
        Self { width, height }
    }

    fn along(&self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::X => self.width,
            Axis::Y => self.height,
        }
        .filter(|v| v.is_finite())
    }
}

/// Content size of a leaf, as returned by [`Measure`].
///
/// ```
/// use stripsmith_layout::Measured;
///
/// let text = Measured::new(20.0, 4.0).with_baseline(3.2);
/// assert_eq!(text.baseline, Some(3.2));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Measured {
    pub width: f64,
    pub height: f64,
    /// Distance of the first baseline from the top edge.
    pub baseline: Option<f64>,
}

impl Measured {
    /// Returns a size without a baseline.
    pub const fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            baseline: None,
        }
    }

    /// Returns the size with a first baseline at `baseline` from the top.
    #[must_use]
    pub const fn with_baseline(mut self, baseline: f64) -> Self {
        self.baseline = Some(baseline);
        self
    }
}

/// Measures the content of leaves.
///
/// `available` holds the leaf's own fixed length on each axis where its
/// sizing is [`SizeMode::Fixed`], else `None`. Implemented for every
/// `FnMut(&K, Available) -> Measured`.
///
/// ```
/// use stripsmith_layout::{Available, Measure, Measured};
///
/// struct Glyphs;
///
/// impl Measure<&str> for Glyphs {
///     fn measure(&mut self, key: &&str, _available: Available) -> Measured {
///         Measured::new(key.len() as f64 * 2.0, 4.0).with_baseline(3.0)
///     }
/// }
///
/// assert_eq!(Glyphs.measure(&"abc", Available::UNBOUNDED).width, 6.0);
/// ```
pub trait Measure<K> {
    /// Returns the content size of the leaf with the given key.
    fn measure(&mut self, key: &K, available: Available) -> Measured;
}

impl<K, F> Measure<K> for F
where
    F: FnMut(&K, Available) -> Measured,
{
    fn measure(&mut self, key: &K, available: Available) -> Measured {
        self(key, available)
    }
}

/// Axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    /// Returns the x coordinate of the right edge.
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    /// Returns the y coordinate of the bottom edge.
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }
}

/// Result of [`compute`]: a rectangle and first baseline per node, in
/// coordinates relative to the root's top-left corner.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    rects: Vec<Option<Rect>>,
    baselines: Vec<Option<f64>>,
}

impl Layout {
    /// Returns the rectangle of a node, or `None` when the node is outside
    /// the computed subtree.
    pub fn rect(&self, node: NodeId) -> Option<Rect> {
        self.rects.get(node.index()).copied().flatten()
    }

    /// Returns the y coordinate of a node's first baseline, or `None` when
    /// the node has none or is outside the computed subtree.
    pub fn baseline(&self, node: NodeId) -> Option<f64> {
        self.baselines.get(node.index()).copied().flatten()
    }
}

/// Computes the layout of the subtree under `root`.
///
/// The root sits at (0, 0) whatever its position. A root that fills on an
/// axis takes `available` on that axis when given, and hugs otherwise.
/// Every leaf in the subtree is measured once. Sizes are not rounded.
///
/// ```
/// use stripsmith_layout::{
///     Available, AutoLayout, LayoutTree, Measured, Sides, SizeRule, Sizing, compute,
/// };
///
/// // A 62 x 12 label: fixed QR code left, text filling the middle, icon right.
/// let mut tree = LayoutTree::new();
/// let qr = tree.leaf("qr", Sizing::fixed(10.0, 10.0));
/// let text = tree.leaf("text", Sizing::new(SizeRule::fill(), SizeRule::hug()));
/// let icon = tree.leaf("icon", Sizing::hug());
/// let row = tree.container(
///     AutoLayout::horizontal()
///         .with_gap(2.0)
///         .with_padding(Sides::all(1.0)),
///     Sizing::fixed(62.0, 12.0),
///     [qr, text, icon],
/// );
///
/// let mut measure = |key: &&str, _: Available| match *key {
///     "text" => Measured::new(30.0, 4.0).with_baseline(3.0),
///     _ => Measured::new(5.0, 5.0),
/// };
/// let layout = compute(&tree, row, Available::UNBOUNDED, &mut measure);
///
/// let text_rect = layout.rect(text).unwrap();
/// assert_eq!((text_rect.x, text_rect.width), (13.0, 41.0));
/// assert_eq!(layout.rect(icon).unwrap().x, 56.0);
/// ```
pub fn compute<K, M>(
    tree: &LayoutTree<K>,
    root: NodeId,
    available: Available,
    measure: &mut M,
) -> Layout
where
    M: Measure<K> + ?Sized,
{
    let n = tree.len();
    let mut solver = Solver {
        tree,
        measured: vec![None; n],
        intrinsic: vec![[0.0; 2]; n],
        size: vec![[0.0; 2]; n],
        offset: vec![[0.0; 2]; n],
        baseline: vec![None; n],
        reached: vec![false; n],
    };
    solver.prepare(root, measure);

    let sizing = tree.nodes[root.index()].sizing;
    for axis in Axis::BOTH {
        let rule = sizing.rule(axis);
        let intrinsic = solver.intrinsic[root.index()][axis.index()];
        let (size, hugs) = match (rule.mode, available.along(axis)) {
            (SizeMode::Fixed(_), _) => (intrinsic, false),
            (SizeMode::Fill, Some(space)) => (rule.clamp(space), false),
            (SizeMode::Hug | SizeMode::Fill, _) => (intrinsic, true),
        };
        solver.arrange(root, axis, size, hugs, true);
    }

    let mut layout = Layout {
        rects: vec![None; n],
        baselines: vec![None; n],
    };
    solver.place(root, 0.0, 0.0, &mut layout);
    layout
}

struct Solver<'t, K> {
    tree: &'t LayoutTree<K>,
    measured: Vec<Option<Measured>>,
    /// Size of each node when it hugs (or has its fixed size), per axis.
    intrinsic: Vec<[f64; 2]>,
    size: Vec<[f64; 2]>,
    /// Offset from the parent's top-left corner, per axis.
    offset: Vec<[f64; 2]>,
    /// First baseline from the node's own top edge.
    baseline: Vec<Option<f64>>,
    reached: Vec<bool>,
}

impl<K> Solver<'_, K> {
    /// Measures leaves and computes intrinsic sizes, children first.
    fn prepare<M: Measure<K> + ?Sized>(&mut self, node: NodeId, measure: &mut M) {
        let i = node.index();
        if self.reached[i] {
            return;
        }
        self.reached[i] = true;
        let tree = self.tree;
        let entry = &tree.nodes[i];
        let content = match &entry.kind {
            NodeKind::Leaf(key) => {
                let fixed = |rule: &SizeRule| match rule.mode {
                    SizeMode::Fixed(v) => Some(rule.clamp(v)),
                    SizeMode::Hug | SizeMode::Fill => None,
                };
                let available = Available::new(
                    fixed(&entry.sizing.horizontal),
                    fixed(&entry.sizing.vertical),
                );
                let m = measure.measure(key, available);
                let m = Measured {
                    width: non_negative(m.width),
                    height: non_negative(m.height),
                    baseline: m.baseline.filter(|b| b.is_finite()),
                };
                self.measured[i] = Some(m);
                [m.width, m.height]
            }
            NodeKind::Container { children, .. } => {
                for &child in children {
                    self.prepare(child, measure);
                }
                [self.content(node, Axis::X), self.content(node, Axis::Y)]
            }
        };
        for axis in Axis::BOTH {
            let rule = entry.sizing.rule(axis);
            self.intrinsic[i][axis.index()] = match rule.mode {
                SizeMode::Fixed(v) => rule.clamp(v),
                SizeMode::Hug | SizeMode::Fill => rule.clamp(content[axis.index()]),
            };
        }
    }

    /// Returns the hug size of a container's content along `axis`.
    fn content(&mut self, node: NodeId, axis: Axis) -> f64 {
        let tree = self.tree;
        let NodeKind::Container { style, children } = &tree.nodes[node.index()].kind else {
            return 0.0;
        };
        let a = match style.layout {
            Arrangement::Free => {
                // Negative positions do not grow the hug extent: it starts at
                // the container's origin.
                return children
                    .iter()
                    .map(|&c| {
                        finite(tree.nodes[c.index()].position(axis)).max(0.0)
                            + self.intrinsic[c.index()][axis.index()]
                    })
                    .fold(0.0, f64::max);
            }
            Arrangement::Auto(a) => a,
        };
        let padding = a.padding.start(axis) + a.padding.end(axis);
        let sizes = children
            .iter()
            .map(|&c| self.intrinsic[c.index()][axis.index()]);
        if a.direction.axis() == axis {
            let gaps = non_negative(a.gap) * children.len().saturating_sub(1) as f64;
            return sizes.sum::<f64>() + gaps + padding;
        }
        if axis == Axis::Y && a.align == Align::Baseline && !children.is_empty() {
            // Fill children count with their content size while the parent
            // hugs, so the baselines are those at intrinsic size. A baseline
            // that moves when a fill child stretches later does not change
            // the hug size.
            let mut above = f64::NEG_INFINITY;
            let mut below = f64::NEG_INFINITY;
            for &c in children {
                let size = self.intrinsic[c.index()][axis.index()];
                let hugs = !matches!(
                    tree.nodes[c.index()].sizing.rule(axis).mode,
                    SizeMode::Fixed(_)
                );
                let b = self.arrange(c, axis, size, hugs, false).unwrap_or(size);
                above = above.max(b);
                below = below.max(size - b);
            }
            return above + below + padding;
        }
        sizes.fold(0.0, f64::max) + padding
    }

    /// Returns the size of a child along `axis` and whether it hugs there,
    /// for every case except fill on the parent's main axis.
    ///
    /// A fill child of a hugging parent that ends at its intrinsic size
    /// still hugs, so its own fill children keep their content sizes. Under
    /// a non-hugging parent a fill child never hugs, and its fill children
    /// share its space evenly.
    fn child_size(&self, child: NodeId, axis: Axis, inner: f64, parent_hugs: bool) -> (f64, bool) {
        let rule = self.tree.nodes[child.index()].sizing.rule(axis);
        let intrinsic = self.intrinsic[child.index()][axis.index()];
        match rule.mode {
            SizeMode::Fixed(_) => (intrinsic, false),
            SizeMode::Hug => (intrinsic, true),
            SizeMode::Fill => {
                let size = rule.clamp(inner);
                (size, parent_hugs && same(size, intrinsic))
            }
        }
    }

    /// Sizes and places the children of `node` along `axis`, given the
    /// node's own size there, and returns the node's first baseline when
    /// `axis` is vertical. With `record` unset, only the baseline is
    /// computed; nothing is stored.
    fn arrange(
        &mut self,
        node: NodeId,
        axis: Axis,
        size: f64,
        hugs: bool,
        record: bool,
    ) -> Option<f64> {
        let i = node.index();
        if record {
            self.size[i][axis.index()] = size;
        }
        let tree = self.tree;
        let baseline = match &tree.nodes[i].kind {
            NodeKind::Leaf(_) => match axis {
                // Kept from the top edge when a fixed or fill size differs
                // from the measured one.
                Axis::Y => self.measured[i].and_then(|m| m.baseline),
                Axis::X => None,
            },
            NodeKind::Container { style, children } => match style.layout {
                Arrangement::Free => self.arrange_free(children, axis, size, hugs, record),
                Arrangement::Auto(a) if a.direction.axis() == axis => {
                    self.arrange_main(children, &a, axis, size, hugs, record)
                }
                Arrangement::Auto(a) => self.arrange_cross(children, &a, axis, size, hugs, record),
            },
        };
        if record && axis == Axis::Y {
            self.baseline[i] = baseline;
        }
        baseline
    }

    fn arrange_free(
        &mut self,
        children: &[NodeId],
        axis: Axis,
        size: f64,
        hugs: bool,
        record: bool,
    ) -> Option<f64> {
        let mut baseline = None;
        for &c in children {
            let (child_size, child_hugs) = self.child_size(c, axis, size, hugs);
            let b = self.arrange(c, axis, child_size, child_hugs, record);
            let offset = finite(self.tree.nodes[c.index()].position(axis));
            if record {
                self.offset[c.index()][axis.index()] = offset;
            }
            if baseline.is_none() {
                baseline = b.map(|b| offset + b);
            }
        }
        baseline
    }

    fn arrange_main(
        &mut self,
        children: &[NodeId],
        a: &AutoLayout,
        axis: Axis,
        size: f64,
        hugs: bool,
        record: bool,
    ) -> Option<f64> {
        let tree = self.tree;
        let start = a.padding.start(axis);
        let inner = non_negative(size - start - a.padding.end(axis));
        let gap = non_negative(a.gap);
        let count = children.len();
        let gaps = gap * count.saturating_sub(1) as f64;

        let mut sizes = Vec::with_capacity(count);
        let mut child_hugs = Vec::with_capacity(count);
        let mut fills = Vec::new();
        let mut fill_rules = Vec::new();
        let mut used = gaps;
        for (k, &c) in children.iter().enumerate() {
            let rule = tree.nodes[c.index()].sizing.rule(axis);
            if rule.mode == SizeMode::Fill {
                // A hugging parent counted each fill child with its content
                // size, so the child keeps it and shares only the slack a
                // parent minimum adds. A non-hugging parent shares all its
                // free space evenly, whatever the content sizes.
                let base = if hugs {
                    self.intrinsic[c.index()][axis.index()]
                } else {
                    0.0
                };
                fills.push(k);
                fill_rules.push(beyond(rule, base));
                used += base;
                sizes.push(base);
                child_hugs.push(hugs);
            } else {
                let (s, h) = self.child_size(c, axis, inner, hugs);
                used += s;
                sizes.push(s);
                child_hugs.push(h);
            }
        }
        for (k, share) in fills.into_iter().zip(distribute(inner - used, &fill_rules)) {
            sizes[k] += share;
            child_hugs[k] &= same(share, 0.0);
        }

        let free = non_negative(inner - sizes.iter().sum::<f64>() - gaps);
        let (mut pos, spacing) = match a.justify {
            Justify::Start => (start, gap),
            Justify::Center => (start + free / 2.0, gap),
            Justify::End => (start + free, gap),
            Justify::SpaceBetween if count > 1 => (start, gap + free / (count - 1) as f64),
            Justify::SpaceBetween => (start, gap),
        };

        let mut baseline = None;
        for (k, &c) in children.iter().enumerate() {
            let b = self.arrange(c, axis, sizes[k], child_hugs[k], record);
            if record {
                self.offset[c.index()][axis.index()] = pos;
            }
            if baseline.is_none() {
                baseline = b.map(|b| pos + b);
            }
            pos += sizes[k] + spacing;
        }
        baseline
    }

    fn arrange_cross(
        &mut self,
        children: &[NodeId],
        a: &AutoLayout,
        axis: Axis,
        size: f64,
        hugs: bool,
        record: bool,
    ) -> Option<f64> {
        let start = a.padding.start(axis);
        let inner = non_negative(size - start - a.padding.end(axis));
        let mut placed = Vec::with_capacity(children.len());
        for &c in children {
            let (s, h) = self.child_size(c, axis, inner, hugs);
            let b = self.arrange(c, axis, s, h, record);
            placed.push((s, b));
        }

        // The cross axis is vertical only in a horizontal container, the one
        // case where baseline alignment applies.
        if axis == Axis::Y && a.align == Align::Baseline {
            let above = placed
                .iter()
                .map(|&(s, b)| b.unwrap_or(s))
                .fold(f64::NEG_INFINITY, f64::max);
            if record {
                for (&c, &(s, b)) in children.iter().zip(&placed) {
                    self.offset[c.index()][axis.index()] = start + above - b.unwrap_or(s);
                }
            }
            let any = placed.iter().any(|(_, b)| b.is_some());
            return any.then_some(start + above);
        }

        let mut baseline = None;
        for (&c, &(s, b)) in children.iter().zip(&placed) {
            let slack = non_negative(inner - s);
            let offset = start
                + match a.align {
                    Align::Start | Align::Baseline => 0.0,
                    Align::Center => slack / 2.0,
                    Align::End => slack,
                };
            if record {
                self.offset[c.index()][axis.index()] = offset;
            }
            if baseline.is_none() {
                baseline = b.map(|b| offset + b);
            }
        }
        baseline
    }

    /// Writes absolute rectangles and baselines for the subtree.
    fn place(&self, node: NodeId, x: f64, y: f64, layout: &mut Layout) {
        let i = node.index();
        let [width, height] = self.size[i];
        layout.rects[i] = Some(Rect {
            x,
            y,
            width,
            height,
        });
        layout.baselines[i] = self.baseline[i].map(|b| y + b);
        for &c in self.tree.children(node) {
            let [dx, dy] = self.offset[c.index()];
            self.place(c, x + dx, y + dy, layout);
        }
    }
}

/// Compares two lengths with a tolerance: padding added in the hug pass and
/// subtracted in the arrange pass can differ from the content size by an ulp.
fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// Returns the limits of `rule` for the length added on top of `base`.
fn beyond(rule: &SizeRule, base: f64) -> SizeRule {
    SizeRule {
        mode: rule.mode,
        min: rule.min.map(|m| m - base),
        max: rule.max.map(|m| m - base),
    }
}

/// Splits `space` evenly between fill children, honouring their limits.
///
/// A child whose share violates a limit is frozen at that limit and the
/// rest is split again among the others, as in CSS flexbox: when the
/// clamping adds space overall, the children raised to their minimum are
/// frozen; when it removes space, those cut to their maximum.
fn distribute(space: f64, rules: &[SizeRule]) -> Vec<f64> {
    let mut sizes = vec![0.0; rules.len()];
    let mut frozen = vec![false; rules.len()];
    loop {
        let open = frozen.iter().filter(|f| !**f).count();
        if open == 0 {
            break;
        }
        let taken: f64 = sizes
            .iter()
            .zip(&frozen)
            .filter(|(_, f)| **f)
            .map(|(s, _)| s)
            .sum();
        let share = non_negative((space - taken) / open as f64);
        let mut violation = 0.0;
        let mut any = false;
        for (k, rule) in rules.iter().enumerate() {
            if !frozen[k] {
                sizes[k] = rule.clamp(share);
                violation += sizes[k] - share;
                any |= sizes[k] != share;
            }
        }
        if !any {
            break;
        }
        for k in 0..rules.len() {
            if frozen[k] || sizes[k] == share {
                continue;
            }
            let raised = sizes[k] > share;
            if violation == 0.0 || (violation > 0.0) == raised {
                frozen[k] = true;
            }
        }
    }
    sizes
}
