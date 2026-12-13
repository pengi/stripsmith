use crate::{
    Align, AutoLayout, Available, ContainerStyle, Justify, Layout, LayoutTree, Measured, NodeId,
    Sides, SizeRule, Sizing, compute,
};

/// Leaves carry their own content size as the key.
type Tree = LayoutTree<Measured>;

fn leaf(tree: &mut Tree, width: f64, height: f64) -> NodeId {
    tree.leaf(Measured::new(width, height), Sizing::hug())
}

fn text(tree: &mut Tree, width: f64, height: f64, baseline: f64) -> NodeId {
    tree.leaf(
        Measured::new(width, height).with_baseline(baseline),
        Sizing::hug(),
    )
}

fn run(tree: &Tree, root: NodeId) -> Layout {
    run_in(tree, root, Available::UNBOUNDED)
}

fn run_in(tree: &Tree, root: NodeId, available: Available) -> Layout {
    let mut measure = |m: &Measured, _: Available| *m;
    compute(tree, root, available, &mut measure)
}

fn rect(layout: &Layout, node: NodeId) -> (f64, f64, f64, f64) {
    let r = layout.rect(node).expect("node laid out");
    (r.x, r.y, r.width, r.height)
}

#[test]
fn row_of_hugs_with_gap_and_padding() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 10.0, 4.0);
    let b = leaf(&mut tree, 20.0, 6.0);
    let c = leaf(&mut tree, 5.0, 2.0);
    let padding = Sides {
        left: 1.0,
        right: 3.0,
        top: 2.0,
        bottom: 1.0,
    };
    let row = tree.container(
        AutoLayout::horizontal().with_gap(2.0).with_padding(padding),
        Sizing::hug(),
        [a, b, c],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, row), (0.0, 0.0, 43.0, 9.0));
    assert_eq!(rect(&layout, a), (1.0, 2.0, 10.0, 4.0));
    assert_eq!(rect(&layout, b), (13.0, 2.0, 20.0, 6.0));
    assert_eq!(rect(&layout, c), (35.0, 2.0, 5.0, 2.0));
}

#[test]
fn stack_of_rows_centred_in_fixed_height() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 10.0, 5.0);
    let b = leaf(&mut tree, 6.0, 3.0);
    let c = leaf(&mut tree, 8.0, 5.0);
    let row1 = tree.container(AutoLayout::horizontal(), Sizing::hug(), [a, b]);
    let row2 = tree.container(AutoLayout::horizontal(), Sizing::hug(), [c]);
    let stack = tree.container(
        AutoLayout::vertical()
            .with_gap(2.0)
            .with_justify(Justify::Center),
        Sizing::new(SizeRule::hug(), SizeRule::fixed(20.0)),
        [row1, row2],
    );
    let layout = run(&tree, stack);
    assert_eq!(rect(&layout, stack), (0.0, 0.0, 16.0, 20.0));
    assert_eq!(rect(&layout, row1), (0.0, 4.0, 16.0, 5.0));
    assert_eq!(rect(&layout, row2), (0.0, 11.0, 8.0, 5.0));
    assert_eq!(rect(&layout, b), (10.0, 4.0, 6.0, 3.0));
    assert_eq!(rect(&layout, c), (0.0, 11.0, 8.0, 5.0));
}

#[test]
fn fill_between_hugs_in_fixed_row() {
    let mut tree = Tree::new();
    let qr = tree.leaf(Measured::new(0.0, 0.0), Sizing::fixed(10.0, 10.0));
    let label = tree.leaf(
        Measured::new(30.0, 4.0).with_baseline(3.0),
        Sizing::new(SizeRule::fill(), SizeRule::hug()),
    );
    let icon = leaf(&mut tree, 5.0, 5.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_gap(2.0)
            .with_padding(Sides::all(1.0))
            .with_align(Align::Center),
        Sizing::fixed(62.0, 12.0),
        [qr, label, icon],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, qr), (1.0, 1.0, 10.0, 10.0));
    assert_eq!(rect(&layout, label), (13.0, 4.0, 41.0, 4.0));
    assert_eq!(rect(&layout, icon), (56.0, 3.5, 5.0, 5.0));
    assert_eq!(layout.baseline(label), Some(7.0));
    assert_eq!(layout.baseline(row), Some(7.0));
}

#[test]
fn fill_limits_redistribute_space() {
    let mut tree = Tree::new();
    let fill = |rule: SizeRule| Sizing::new(rule, SizeRule::hug());
    let a = tree.leaf(
        Measured::new(1.0, 1.0),
        fill(SizeRule::fill().with_max(10.0)),
    );
    let b = tree.leaf(
        Measured::new(1.0, 1.0),
        fill(SizeRule::fill().with_min(50.0)),
    );
    let c = tree.leaf(Measured::new(1.0, 1.0), fill(SizeRule::fill()));
    let row = tree.container(
        AutoLayout::horizontal(),
        Sizing::fixed(100.0, 1.0),
        [a, b, c],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, a), (0.0, 0.0, 10.0, 1.0));
    assert_eq!(rect(&layout, b), (10.0, 0.0, 50.0, 1.0));
    assert_eq!(rect(&layout, c), (60.0, 0.0, 40.0, 1.0));
}

#[test]
fn fill_max_leaves_rest_to_siblings() {
    let mut tree = Tree::new();
    let fill = |rule: SizeRule| Sizing::new(rule, SizeRule::hug());
    let a = tree.leaf(
        Measured::new(1.0, 1.0),
        fill(SizeRule::fill().with_max(5.0)),
    );
    let b = tree.leaf(Measured::new(1.0, 1.0), fill(SizeRule::fill()));
    let c = tree.leaf(Measured::new(1.0, 1.0), fill(SizeRule::fill()));
    let row = tree.container(
        AutoLayout::horizontal().with_gap(1.0),
        Sizing::fixed(47.0, 1.0),
        [a, b, c],
    );
    let layout = run(&tree, row);
    assert_eq!(layout.rect(a).unwrap().width, 5.0);
    assert_eq!(layout.rect(b).unwrap().width, 20.0);
    assert_eq!(rect(&layout, c), (27.0, 0.0, 20.0, 1.0));
}

#[test]
fn baseline_alignment_of_different_heights() {
    let mut tree = Tree::new();
    let big = text(&mut tree, 10.0, 8.0, 6.0);
    let small = text(&mut tree, 10.0, 4.0, 3.0);
    let image = leaf(&mut tree, 5.0, 2.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_padding(Sides::symmetric(0.0, 1.0))
            .with_align(Align::Baseline),
        Sizing::hug(),
        [big, small, image],
    );
    let layout = run(&tree, row);
    // 6 above the baseline (big), 2 below it (big), plus padding.
    assert_eq!(rect(&layout, row), (0.0, 0.0, 25.0, 10.0));
    assert_eq!(rect(&layout, big).1, 1.0);
    assert_eq!(rect(&layout, small).1, 4.0);
    // Without a baseline, the bottom edge sits on the shared baseline.
    assert_eq!(layout.rect(image).unwrap().bottom(), 7.0);
    assert_eq!(layout.baseline(big), Some(7.0));
    assert_eq!(layout.baseline(small), Some(7.0));
    assert_eq!(layout.baseline(row), Some(7.0));
}

#[test]
fn baseline_alignment_of_nested_containers() {
    let mut tree = Tree::new();
    let title = text(&mut tree, 20.0, 6.0, 5.0);
    let small = text(&mut tree, 8.0, 3.0, 2.0);
    // A fixed-height column centres its text: baseline at 3 + 2 = 5.
    let column = tree.container(
        AutoLayout::vertical().with_justify(Justify::Center),
        Sizing::new(SizeRule::hug(), SizeRule::fixed(9.0)),
        [small],
    );
    let row = tree.container(
        AutoLayout::horizontal().with_align(Align::Baseline),
        Sizing::hug(),
        [title, column],
    );
    let layout = run(&tree, row);
    assert_eq!(layout.baseline(column), Some(5.0));
    assert_eq!(rect(&layout, title).1, 0.0);
    assert_eq!(rect(&layout, column).1, 0.0);
    assert_eq!(rect(&layout, row), (0.0, 0.0, 28.0, 9.0));
    assert_eq!(layout.baseline(small), Some(5.0));
}

#[test]
fn baseline_in_vertical_container_acts_as_start() {
    let mut tree = Tree::new();
    let a = text(&mut tree, 10.0, 4.0, 3.0);
    let b = text(&mut tree, 6.0, 4.0, 3.0);
    let stack = tree.container(
        AutoLayout::vertical()
            .with_padding(Sides::all(1.0))
            .with_gap(1.0)
            .with_align(Align::Baseline),
        Sizing::hug(),
        [a, b],
    );
    let layout = run(&tree, stack);
    assert_eq!(rect(&layout, b), (1.0, 6.0, 6.0, 4.0));
    assert_eq!(layout.baseline(stack), Some(4.0));
}

#[test]
fn nested_hug_takes_widest_line() {
    for (room_width, expected) in [(30.0, 30.0), (20.0, 24.0)] {
        let mut tree = Tree::new();
        let room = text(&mut tree, room_width, 5.0, 4.0);
        let rack = text(&mut tree, 12.0, 4.0, 3.0);
        let shelf = text(&mut tree, 10.0, 4.0, 3.0);
        let line2 = tree.container(
            AutoLayout::horizontal()
                .with_gap(2.0)
                .with_align(Align::Baseline),
            Sizing::hug(),
            [rack, shelf],
        );
        let stack = tree.container(
            AutoLayout::vertical().with_gap(1.0),
            Sizing::hug(),
            [room, line2],
        );
        let layout = run(&tree, stack);
        assert_eq!(rect(&layout, stack), (0.0, 0.0, expected, 10.0));
        assert_eq!(rect(&layout, line2), (0.0, 6.0, 24.0, 4.0));
        assert_eq!(rect(&layout, shelf), (14.0, 6.0, 10.0, 4.0));
        assert_eq!(layout.baseline(stack), Some(4.0));
        assert_eq!(layout.baseline(line2), Some(9.0));
    }
}

#[test]
fn free_container_hugs_furthest_edge() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 10.0, 4.0);
    let b = text(&mut tree, 6.0, 2.0, 1.5);
    tree.set_position(a, 5.0, 2.0);
    tree.set_position(b, -3.0, 10.0);
    let frame = tree.container(ContainerStyle::free(), Sizing::hug(), [a, b]);
    let layout = run(&tree, frame);
    // b's negative x counts as 0 for the extent but not for placement.
    assert_eq!(rect(&layout, frame), (0.0, 0.0, 15.0, 12.0));
    assert_eq!(rect(&layout, a), (5.0, 2.0, 10.0, 4.0));
    assert_eq!(rect(&layout, b), (-3.0, 10.0, 6.0, 2.0));
    assert_eq!(layout.baseline(frame), Some(11.5));
}

#[test]
fn free_container_fill_takes_inner_size() {
    let mut tree = Tree::new();
    let background = tree.leaf(Measured::new(1.0, 1.0), Sizing::fill());
    let free = tree.container(
        ContainerStyle::free(),
        Sizing::fixed(30.0, 12.0),
        [background],
    );
    let layout = run(&tree, free);
    assert_eq!(rect(&layout, background), (0.0, 0.0, 30.0, 12.0));
}

#[test]
fn root_fill_takes_available_space() {
    let mut tree = Tree::new();
    let label = tree.leaf(
        Measured::new(10.0, 4.0),
        Sizing::new(SizeRule::fill(), SizeRule::hug()),
    );
    let row = tree.container(
        AutoLayout::horizontal().with_padding(Sides::all(2.0)),
        Sizing::fill(),
        [label],
    );
    let layout = run_in(&tree, row, Available::new(Some(80.0), None));
    assert_eq!(rect(&layout, row), (0.0, 0.0, 80.0, 8.0));
    assert_eq!(rect(&layout, label), (2.0, 2.0, 76.0, 4.0));

    // Without available space, the root fill hugs; its fill child counts
    // with its content size and then spans the root's inner width.
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, row), (0.0, 0.0, 14.0, 8.0));
    assert_eq!(rect(&layout, label), (2.0, 2.0, 10.0, 4.0));
}

#[test]
fn space_between_spreads_children() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 10.0, 1.0);
    let b = leaf(&mut tree, 10.0, 1.0);
    let c = leaf(&mut tree, 10.0, 1.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_gap(2.0)
            .with_justify(Justify::SpaceBetween),
        Sizing::fixed(50.0, 1.0),
        [a, b, c],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, a).0, 0.0);
    assert_eq!(rect(&layout, b).0, 20.0);
    assert_eq!(rect(&layout, c).0, 40.0);
}

#[test]
fn space_between_with_one_child_acts_as_start() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 10.0, 1.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_padding(Sides::all(1.0))
            .with_justify(Justify::SpaceBetween),
        Sizing::fixed(50.0, 3.0),
        [a],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, a).0, 1.0);
}

#[test]
fn overflow_keeps_start() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 30.0, 10.0);
    let b = leaf(&mut tree, 30.0, 10.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_justify(Justify::End)
            .with_align(Align::Center),
        Sizing::fixed(40.0, 4.0),
        [a, b],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, a), (0.0, 0.0, 30.0, 10.0));
    assert_eq!(rect(&layout, b), (30.0, 0.0, 30.0, 10.0));
}

#[test]
fn cross_axis_fill_stretches() {
    let mut tree = Tree::new();
    let bar = tree.leaf(
        Measured::new(2.0, 1.0),
        Sizing::new(SizeRule::hug(), SizeRule::fill()),
    );
    let label = leaf(&mut tree, 10.0, 4.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_padding(Sides::symmetric(0.0, 2.0))
            .with_align(Align::Center),
        Sizing::new(SizeRule::hug(), SizeRule::fixed(20.0)),
        [bar, label],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, bar), (0.0, 2.0, 2.0, 16.0));
    assert_eq!(rect(&layout, label), (2.0, 8.0, 10.0, 4.0));
}

#[test]
fn cross_axis_fill_takes_width_of_hug_parent() {
    let mut tree = Tree::new();
    let wide = leaf(&mut tree, 30.0, 4.0);
    let narrow = tree.leaf(
        Measured::new(10.0, 4.0),
        Sizing::new(SizeRule::fill(), SizeRule::hug()),
    );
    let capped = tree.leaf(
        Measured::new(10.0, 4.0),
        Sizing::new(SizeRule::fill().with_max(20.0), SizeRule::hug()),
    );
    let stack = tree.container(
        AutoLayout::vertical().with_padding(Sides::all(1.0)),
        Sizing::hug(),
        [wide, narrow, capped],
    );
    let layout = run(&tree, stack);
    assert_eq!(rect(&layout, stack), (0.0, 0.0, 32.0, 14.0));
    assert_eq!(rect(&layout, narrow), (1.0, 5.0, 30.0, 4.0));
    assert_eq!(rect(&layout, capped), (1.0, 9.0, 20.0, 4.0));
}

/// Builds a hugging stack of a name line over a row of two texts that
/// fills the stack's width and spreads its texts apart.
fn name_over_spread_row(tree: &mut Tree, name_width: f64) -> [NodeId; 5] {
    let name = text(tree, name_width, 5.0, 4.0);
    let left = text(tree, 8.0, 4.0, 3.0);
    let right = text(tree, 6.0, 4.0, 3.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_gap(2.0)
            .with_justify(Justify::SpaceBetween),
        Sizing::new(SizeRule::fill(), SizeRule::hug()),
        [left, right],
    );
    let stack = tree.container(
        AutoLayout::vertical()
            .with_gap(1.0)
            .with_padding(Sides::all(1.0)),
        Sizing::hug(),
        [name, row],
    );
    [stack, name, row, left, right]
}

#[test]
fn fill_row_spans_hugging_stack() {
    let mut tree = Tree::new();
    let [stack, name, row, left, right] = name_over_spread_row(&mut tree, 40.0);
    let layout = run(&tree, stack);
    assert_eq!(rect(&layout, stack), (0.0, 0.0, 42.0, 12.0));
    assert_eq!(rect(&layout, name), (1.0, 1.0, 40.0, 5.0));
    assert_eq!(rect(&layout, row), (1.0, 7.0, 40.0, 4.0));
    assert_eq!(rect(&layout, left), (1.0, 7.0, 8.0, 4.0));
    assert_eq!(rect(&layout, right), (35.0, 7.0, 6.0, 4.0));
    assert_eq!(
        layout.rect(right).unwrap().right(),
        layout.rect(row).unwrap().right()
    );
}

#[test]
fn hugging_stack_takes_content_width_of_fill_row() {
    let mut tree = Tree::new();
    let [stack, name, row, _, right] = name_over_spread_row(&mut tree, 10.0);
    let layout = run(&tree, stack);
    assert_eq!(rect(&layout, stack), (0.0, 0.0, 18.0, 12.0));
    assert_eq!(rect(&layout, name), (1.0, 1.0, 10.0, 5.0));
    assert_eq!(rect(&layout, row), (1.0, 7.0, 16.0, 4.0));
    assert_eq!(rect(&layout, right), (11.0, 7.0, 6.0, 4.0));
}

#[test]
fn main_axis_fill_in_hug_parent_keeps_content_size() {
    let mut tree = Tree::new();
    let fill = Sizing::new(SizeRule::fill(), SizeRule::hug());
    let a = tree.leaf(Measured::new(10.0, 1.0), fill);
    let b = tree.leaf(Measured::new(30.0, 1.0), fill);
    let c = leaf(&mut tree, 5.0, 1.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_gap(1.0)
            .with_justify(Justify::End),
        Sizing::hug(),
        [a, b, c],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, row), (0.0, 0.0, 47.0, 1.0));
    assert_eq!(rect(&layout, a), (0.0, 0.0, 10.0, 1.0));
    assert_eq!(rect(&layout, b), (11.0, 0.0, 30.0, 1.0));
    assert_eq!(rect(&layout, c), (42.0, 0.0, 5.0, 1.0));
}

#[test]
fn hug_parent_minimum_grows_fill_children() {
    let mut tree = Tree::new();
    let fill = |rule: SizeRule| Sizing::new(rule, SizeRule::hug());
    let a = tree.leaf(Measured::new(10.0, 1.0), fill(SizeRule::fill()));
    let b = tree.leaf(
        Measured::new(20.0, 1.0),
        fill(SizeRule::fill().with_max(24.0)),
    );
    let c = leaf(&mut tree, 5.0, 1.0);
    let row = tree.container(
        AutoLayout::horizontal().with_justify(Justify::End),
        Sizing::new(SizeRule::hug().with_min(55.0), SizeRule::hug()),
        [a, b, c],
    );
    let layout = run(&tree, row);
    // 20 beyond the content: b takes 4 up to its maximum, a the other 16.
    assert_eq!(rect(&layout, row), (0.0, 0.0, 55.0, 1.0));
    assert_eq!(rect(&layout, a), (0.0, 0.0, 26.0, 1.0));
    assert_eq!(rect(&layout, b), (26.0, 0.0, 24.0, 1.0));
    assert_eq!(rect(&layout, c), (50.0, 0.0, 5.0, 1.0));
}

#[test]
fn fill_at_content_size_keeps_content_sizes_of_its_fills() {
    let mut tree = Tree::new();
    let fill = Sizing::new(SizeRule::fill(), SizeRule::hug());
    let a = tree.leaf(Measured::new(10.0, 1.0), fill);
    let b = tree.leaf(Measured::new(30.0, 1.0), fill);
    let inner = tree.container(AutoLayout::horizontal(), fill, [a, b]);
    let outer = tree.container(AutoLayout::horizontal(), Sizing::hug(), [inner]);
    let layout = run(&tree, outer);
    assert_eq!(rect(&layout, inner), (0.0, 0.0, 40.0, 1.0));
    assert_eq!(rect(&layout, a), (0.0, 0.0, 10.0, 1.0));
    assert_eq!(rect(&layout, b), (10.0, 0.0, 30.0, 1.0));
}

#[test]
fn stretched_fill_shares_its_space_evenly() {
    let mut tree = Tree::new();
    let fill = Sizing::new(SizeRule::fill(), SizeRule::hug());
    let wide = leaf(&mut tree, 60.0, 1.0);
    let a = tree.leaf(Measured::new(10.0, 1.0), fill);
    let b = tree.leaf(Measured::new(30.0, 1.0), fill);
    let row = tree.container(AutoLayout::horizontal(), fill, [a, b]);
    let stack = tree.container(AutoLayout::vertical(), Sizing::hug(), [wide, row]);
    let layout = run(&tree, stack);
    // Stretched beyond its content, the row no longer hugs: its fills
    // split its width as in a fixed row.
    assert_eq!(rect(&layout, row), (0.0, 1.0, 60.0, 1.0));
    assert_eq!(rect(&layout, a), (0.0, 1.0, 30.0, 1.0));
    assert_eq!(rect(&layout, b), (30.0, 1.0, 30.0, 1.0));
}

#[test]
fn fill_child_of_fill_container_follows_root() {
    let mut tree = Tree::new();
    let a = tree.leaf(Measured::new(5.0, 1.0), Sizing::fill());
    let inner = tree.container(AutoLayout::horizontal(), Sizing::fill(), [a]);
    let outer = tree.container(AutoLayout::vertical(), Sizing::fixed(40.0, 10.0), [inner]);
    let layout = run(&tree, outer);
    assert_eq!(rect(&layout, inner), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(rect(&layout, a), (0.0, 0.0, 40.0, 10.0));
}

#[test]
fn fixed_and_hug_clamp_to_limits() {
    let mut tree = Tree::new();
    let fixed = tree.leaf(
        Measured::new(1.0, 1.0),
        Sizing::new(
            SizeRule::fixed(5.0).with_min(8.0),
            SizeRule::fixed(5.0).with_max(3.0),
        ),
    );
    let hug = tree.leaf(
        Measured::new(20.0, 1.0),
        Sizing::new(
            SizeRule::hug().with_max(12.0),
            SizeRule::hug().with_min(2.0),
        ),
    );
    let row = tree.container(AutoLayout::horizontal(), Sizing::hug(), [fixed, hug]);
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, fixed), (0.0, 0.0, 8.0, 3.0));
    assert_eq!(rect(&layout, hug), (8.0, 0.0, 12.0, 2.0));
    assert_eq!(rect(&layout, row), (0.0, 0.0, 20.0, 3.0));
}

#[test]
fn invalid_lengths_count_as_zero() {
    let mut tree = Tree::new();
    let a = tree.leaf(Measured::new(f64::NAN, -4.0), Sizing::hug());
    let b = leaf(&mut tree, 3.0, 2.0);
    let row = tree.container(
        AutoLayout::horizontal()
            .with_gap(-1.0)
            .with_padding(Sides::all(f64::NAN)),
        Sizing::new(SizeRule::hug(), SizeRule::fixed(f64::NAN)),
        [a, b],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, a), (0.0, 0.0, 0.0, 0.0));
    assert_eq!(rect(&layout, b), (0.0, 0.0, 3.0, 2.0));
    assert_eq!(rect(&layout, row), (0.0, 0.0, 3.0, 0.0));
}

#[test]
fn measures_each_leaf_once() {
    let mut tree = LayoutTree::new();
    let a = tree.leaf(0, Sizing::hug());
    let b = tree.leaf(1, Sizing::fixed(4.0, 4.0));
    let c = tree.leaf(2, Sizing::hug());
    let inner = tree.container(
        AutoLayout::horizontal().with_align(Align::Baseline),
        Sizing::hug(),
        [b, c],
    );
    let outer = tree.container(
        AutoLayout::horizontal().with_align(Align::Baseline),
        Sizing::hug(),
        [a, inner],
    );
    let unused = tree.leaf(3, Sizing::hug());
    let mut calls = [0; 4];
    let mut seen = Vec::new();
    let mut measure = |key: &usize, available: Available| {
        calls[*key] += 1;
        seen.push((*key, available));
        Measured::new(4.0, 4.0).with_baseline(3.0)
    };
    let layout = compute(&tree, outer, Available::UNBOUNDED, &mut measure);
    assert_eq!(calls, [1, 1, 1, 0]);
    assert!(seen.contains(&(1, Available::new(Some(4.0), Some(4.0)))));
    assert!(seen.contains(&(0, Available::UNBOUNDED)));
    assert_eq!(layout.rect(unused), None);
}

#[test]
fn layout_of_subtree_starts_at_origin() {
    let mut tree = Tree::new();
    let a = leaf(&mut tree, 4.0, 4.0);
    let b = leaf(&mut tree, 6.0, 4.0);
    let row = tree.container(
        AutoLayout::horizontal().with_padding(Sides::all(1.0)),
        Sizing::hug(),
        [a, b],
    );
    let outer = tree.container(
        AutoLayout::vertical().with_padding(Sides::all(5.0)),
        Sizing::hug(),
        [row],
    );
    let layout = run(&tree, row);
    assert_eq!(rect(&layout, row), (0.0, 0.0, 12.0, 6.0));
    assert_eq!(layout.rect(outer), None);
}
