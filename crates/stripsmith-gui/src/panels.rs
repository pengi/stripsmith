//! Layout of the dockable panels: which panels are open, how they split
//! the window, which are stacked as tabs and which float.
//!
//! [`PanelLayout`] is the only way the UI changes the layout. Its public
//! methods take and return [`PanelKind`]s only, so a tool outside the UI
//! (an MCP tool) can drive the same operations.

use eframe::egui::{self, Rect};
use egui_dock::{
    DockArea, DockState, Node, NodeIndex, NodePath, Split, Surface, SurfaceIndex, TabViewer, Tree,
};
use egui_phosphor::regular as icon;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Reason [`PanelLayout::close`] refuses the canvas.
pub const CANVAS_NOT_CLOSABLE: &str = "[panel error]: Cannot close canvas";

/// A panel of the main window.
///
/// The serde names are stored in the preferences; renaming one closes
/// that panel in stored layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    /// The label being edited; always open, never in a floating window.
    Canvas,
    /// Element tree.
    Layers,
    /// Properties of the selected elements.
    Properties,
    /// Target tape, resolution and the material checks at print.
    Media,
    /// Template name, label length, margins and cutting.
    Label,
    /// Fields that placeholders take their values from.
    Fields,
    /// Font families in use and the embedded font files.
    Fonts,
    /// Data rows and batch preview.
    Data,
}

impl PanelKind {
    /// Every kind, in the order of the Panels menu.
    pub const ALL: [PanelKind; 8] = [
        PanelKind::Canvas,
        PanelKind::Layers,
        PanelKind::Properties,
        PanelKind::Media,
        PanelKind::Label,
        PanelKind::Fields,
        PanelKind::Fonts,
        PanelKind::Data,
    ];

    /// Returns the name shown in the tab and the Panels menu.
    pub fn title(self) -> &'static str {
        match self {
            PanelKind::Canvas => "Canvas",
            PanelKind::Layers => "Layers",
            PanelKind::Properties => "Properties",
            PanelKind::Media => "Media",
            PanelKind::Label => "Label",
            PanelKind::Fields => "Fields",
            PanelKind::Fonts => "Fonts",
            PanelKind::Data => "Data",
        }
    }

    /// Returns the Phosphor glyph shown before the title.
    pub fn icon(self) -> &'static str {
        match self {
            PanelKind::Canvas => icon::PENCIL_RULER,
            PanelKind::Layers => icon::TREE_VIEW,
            PanelKind::Properties => icon::SLIDERS_HORIZONTAL,
            PanelKind::Media => icon::CASSETTE_TAPE,
            PanelKind::Label => icon::TAG,
            PanelKind::Fields => icon::BRACKETS_CURLY,
            PanelKind::Fonts => icon::TEXT_AA,
            PanelKind::Data => icon::TABLE,
        }
    }

    /// Returns whether the user can close the panel.
    pub fn is_closable(self) -> bool {
        self != PanelKind::Canvas
    }

    /// Returns whether the panel may move into a floating window.
    pub fn floats(self) -> bool {
        self != PanelKind::Canvas
    }
}

/// Arrangement of the panels.
///
/// Invariants: every kind appears at most once; [`PanelKind::Canvas`]
/// is always present, on the main surface. Kinds that do not appear are
/// closed.
#[derive(Debug, Clone)]
pub struct PanelLayout {
    dock: DockState<PanelKind>,
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self {
            dock: default_dock(),
        }
    }
}

/// Returns the default layout:
///
/// ```text
/// +--------+-----------------+-------------+
/// | Layers |                 | Properties  |
/// |        |     Canvas      |             |
/// +--------+                 +-------------+
/// | Fields +-----------------+ Media|Label |
/// |        |      Data       | |Fonts      |
/// +--------+-----------------+-------------+
/// ```
///
/// Each column is a node of its own, so a panel reopened later splits its
/// column without moving the others.
fn default_dock() -> DockState<PanelKind> {
    let mut dock = DockState::new(vec![PanelKind::Canvas]);
    let tree = dock.main_surface_mut();
    // Fractions are the share of the left or upper part: the left column
    // about 220 pt and the right one about 300 pt of a 1280 pt window,
    // Data about 300 pt of the height, the upper panel of a side column a
    // little more than half of it.
    let [centre, left] = tree.split_left(NodeIndex::root(), 0.18, vec![PanelKind::Layers]);
    let [centre, right] = tree.split_right(centre, 0.7, vec![PanelKind::Properties]);
    let [canvas, _data] = tree.split_below(centre, 0.6, vec![PanelKind::Data]);
    tree.split_below(left, 0.55, vec![PanelKind::Fields]);
    tree.split_below(
        right,
        0.55,
        vec![PanelKind::Media, PanelKind::Label, PanelKind::Fonts],
    );
    dock.set_focused_node_and_surface(NodePath::new(SurfaceIndex::main(), canvas));
    dock
}

impl PanelLayout {
    /// Returns every kind with whether it is open, in [`PanelKind::ALL`]
    /// order.
    pub fn panels(&self) -> Vec<(PanelKind, bool)> {
        PanelKind::ALL
            .into_iter()
            .map(|k| (k, self.is_open(k)))
            .collect()
    }

    /// Returns whether `kind` is shown as a tab, active or not.
    pub fn is_open(&self, kind: PanelKind) -> bool {
        self.dock.find_tab(&kind).is_some()
    }

    /// Opens `kind` at its place in the default layout and makes it the
    /// active tab. When the panels around that place moved or closed, it
    /// goes beside the nearest open panel that shares the place's column
    /// or row. An open panel only gets focus.
    pub fn open(&mut self, kind: PanelKind) {
        if !self.is_open(kind) {
            self.insert(kind);
        }
        self.focus(kind);
    }

    /// Closes `kind`. The canvas stays open.
    pub fn close(&mut self, kind: PanelKind) -> Result<(), &'static str> {
        if !kind.is_closable() {
            return Err(CANVAS_NOT_CLOSABLE);
        }
        if let Some(path) = self.dock.find_tab(&kind) {
            self.dock.remove_tab(path);
            self.focus(PanelKind::Canvas);
        }
        Ok(())
    }

    /// Makes `kind` the active tab of its group and the focused group,
    /// opening it first when closed.
    pub fn focus(&mut self, kind: PanelKind) {
        let Some(path) = self.dock.find_tab(&kind) else {
            self.open(kind);
            return;
        };
        // The path comes from `find_tab`, so both calls succeed.
        let _ = self.dock.set_active_tab(path);
        self.dock.set_focused_node_and_surface(path.node_path());
    }

    /// Returns to the default layout: every panel open at its default
    /// place, no floating windows.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Places closed panel `kind` in the main surface, following the
    /// default layout: as a tab beside an open panel that shares its tab
    /// group there, in the group's default order, else split off the smallest node holding the open
    /// panels of its nearest sibling subtree.
    fn insert(&mut self, kind: PanelKind) {
        let default = default_dock();
        let reference = default.main_surface();
        let (mut node, _) = reference
            .find_tab(&kind)
            .expect("default layout holds every kind");
        let main = self.dock.main_surface_mut();
        let mates = reference[node].tabs().unwrap_or_default();
        if let Some((leaf, _)) = mates.iter().find_map(|m| main.find_tab(m))
            && let Ok(leaf) = main.leaf_mut(leaf)
        {
            // After the last mate that precedes it by default, else first,
            // so the mates keep their default order.
            let before = &mates[..mates.iter().position(|m| *m == kind).unwrap_or(0)];
            let index = leaf
                .tabs
                .iter()
                .rposition(|t| before.contains(t))
                .map_or(0, |i| i + 1);
            leaf.insert_tab(index, kind);
            return;
        }
        while let Some(parent) = node.parent() {
            let sibling = if node.is_left() {
                parent.right()
            } else {
                parent.left()
            };
            let open: Vec<NodeIndex> = kinds_under(reference, sibling)
                .iter()
                .filter_map(|k| main.find_tab(k).map(|(n, _)| n))
                .collect();
            if let Some(target) = common_ancestor(&open) {
                let (split, fraction) = match &reference[parent] {
                    Node::Horizontal(s) if node.is_left() => (Split::Left, s.fraction),
                    Node::Horizontal(s) => (Split::Right, s.fraction),
                    Node::Vertical(s) if node.is_left() => (Split::Above, s.fraction),
                    Node::Vertical(s) => (Split::Below, s.fraction),
                    _ => unreachable!("parent of a node is a split"),
                };
                main.split(target, split, fraction, Node::leaf(kind));
                return;
            }
            node = parent;
        }
        // Unreachable while the canvas sits in both layouts; kept total.
        self.dock.push_to_first_leaf(kind);
    }

    /// Shows the panels in `ui` through `viewer`, which draws each
    /// panel's content.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        style: egui_dock::Style,
        viewer: &mut impl TabViewer<Tab = PanelKind>,
    ) {
        let bounds = ui.max_rect();
        let before = self.dock.clone();
        DockArea::new(&mut self.dock)
            .id(egui::Id::unique("panels"))
            .style(style)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            // Junction handles have no accessible name and no id to give
            // one; dividers drag one at a time.
            .draggable_separator_junctions(false)
            .window_bounds(bounds)
            .show_inside(ui, viewer);
        self.settle(before);
        self.label_dividers(ui.ctx());
    }

    /// Undoes a drop that put a tab beside the canvas: egui_dock 0.23
    /// cannot refuse a drop target, so the canvas leaf accepts tabs on
    /// its tab bar and centre. Panels dock only beside the canvas, never
    /// over it.
    fn settle(&mut self, before: DockState<PanelKind>) {
        if !canvas_alone(&self.dock) {
            self.dock = before;
        }
        // The viewer keeps the canvas open and out of windows, and drag
        // and drop only moves tabs, so this holds; a breach resets rather
        // than leaving a layout without the canvas.
        if !is_valid(&self.dock) {
            debug_assert!(false, "panel layout lost an invariant");
            self.reset();
        }
    }

    /// Names the dividers between panels for screen readers and tests:
    /// egui_dock 0.23 gives them the splitter role but no label, and no
    /// access to their ids. A divider is the click-and-drag widget that
    /// spans its split across the split direction, a few points thick.
    fn label_dividers(&self, ctx: &egui::Context) {
        let mut splits = Vec::new();
        for surface in self.dock.iter_surfaces() {
            let Some(tree) = surface.node_tree() else {
                continue;
            };
            for (i, node) in tree.iter().enumerate() {
                let (Node::Horizontal(split) | Node::Vertical(split)) = node else {
                    continue;
                };
                let side = |n: NodeIndex| first_tab(tree, n).map(PanelKind::title);
                let index = NodeIndex(i);
                if let (Some(a), Some(b)) = (side(index.left()), side(index.right())) {
                    let label = format!("Resize {a} and {b}");
                    splits.push((split.rect, split.fraction, node.is_horizontal(), label));
                }
            }
        }
        let labels: Vec<(egui::Id, String)> = ctx.viewport(|viewport| {
            let widgets = &viewport.this_pass.widgets;
            widgets
                .layers()
                .flat_map(|(_, rects)| rects.iter())
                .filter(|w| w.sense == egui::Sense::click_and_drag())
                .filter_map(|w| {
                    let r = w.interact_rect;
                    splits
                        .iter()
                        .find(|(rect, fraction, horizontal, _)| {
                            // A drag this pass moved the split after its
                            // divider was placed, hence the tolerance.
                            let near = |a: f32, b: f32, tolerance: f32| (a - b).abs() <= tolerance;
                            if *horizontal {
                                near(r.top(), rect.top(), 1.0)
                                    && near(r.bottom(), rect.bottom(), 1.0)
                                    && near(
                                        r.center().x,
                                        rect.lerp_inside(egui::vec2(*fraction, 0.5)).x,
                                        12.0,
                                    )
                                    && r.width() < 12.0
                            } else {
                                near(r.left(), rect.left(), 1.0)
                                    && near(r.right(), rect.right(), 1.0)
                                    && near(
                                        r.center().y,
                                        rect.lerp_inside(egui::vec2(0.5, *fraction)).y,
                                        12.0,
                                    )
                                    && r.height() < 12.0
                            }
                        })
                        .map(|(_, _, _, label)| (w.id, label.clone()))
                })
                .collect()
        });
        for (id, label) in labels {
            ctx.accesskit_node_builder(id, |node| node.set_label(label));
        }
    }

    /// Returns the layout stored in `json`; `None` when it does not parse
    /// or breaks an invariant.
    fn from_json(json: &str) -> Option<Self> {
        let mut dock: DockState<PanelKind> = serde_json::from_str(json).ok()?;
        if !is_valid(&dock) {
            return None;
        }
        // Stored focus may name nodes or surfaces that no longer exist.
        for surface in dock.iter_surfaces_mut() {
            if let Some(tree) = surface.node_tree_mut() {
                let first = tree.iter().position(Node::is_leaf).unwrap_or(0);
                tree.set_focused_node(NodeIndex(first));
            }
        }
        let (canvas, _) = dock.main_surface().find_tab(&PanelKind::Canvas)?;
        dock.set_focused_node_and_surface(NodePath::new(SurfaceIndex::main(), canvas));
        Some(Self { dock })
    }

    /// Returns the layout as JSON, without screen rectangles: those are
    /// recomputed on the next frame, and `Rect::NOTHING` (infinite)
    /// serializes as `null`, which does not parse back.
    fn to_json(&self) -> String {
        let mut dock = self.dock.clone();
        for surface in dock.iter_surfaces_mut() {
            if let Surface::Window(_, window) = surface {
                // A window keeps its place through the next position.
                let rect = window.rect();
                if rect.is_finite() {
                    window.set_position(rect.min).set_size(rect.size());
                }
            }
            let Some(tree) = surface.node_tree_mut() else {
                continue;
            };
            for node in tree.iter_mut() {
                match node {
                    Node::Leaf(leaf) => {
                        leaf.rect = Rect::ZERO;
                        leaf.viewport = Rect::ZERO;
                    }
                    Node::Horizontal(split) | Node::Vertical(split) => split.rect = Rect::ZERO,
                    Node::Empty => {}
                }
            }
        }
        serde_json::to_string(&dock).expect("layout serializes")
    }

    /// Returns a comparable description of the arrangement: per surface,
    /// each node's kind, split fraction, tabs and active tab.
    fn shape(&self) -> Vec<Vec<String>> {
        self.dock
            .iter_surfaces()
            .map(|s| {
                s.iter_nodes()
                    .map(|n| match n {
                        Node::Empty => "-".to_owned(),
                        Node::Leaf(l) => format!("{:?}@{}", l.tabs, l.active.0),
                        Node::Horizontal(s) => format!("h{}", s.fraction),
                        Node::Vertical(s) => format!("v{}", s.fraction),
                    })
                    .collect()
            })
            .collect()
    }
}

impl PartialEq for PanelLayout {
    fn eq(&self, other: &Self) -> bool {
        self.shape() == other.shape()
    }
}

/// Stored as a JSON string: eframe parses the whole preferences in one
/// pass, so a layout that fails to parse inside them would discard every
/// other preference. As a string, only the layout falls back to the
/// default.
impl Serialize for PanelLayout {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_json())
    }
}

impl<'de> Deserialize<'de> for PanelLayout {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Json(String),
            Other(IgnoredAny),
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Json(json) => Self::from_json(&json).unwrap_or_default(),
            Stored::Other(_) => Self::default(),
        })
    }
}

/// Returns whether `dock` is a well-formed tree that keeps the
/// invariants of [`PanelLayout`].
fn is_valid(dock: &DockState<PanelKind>) -> bool {
    if !canvas_alone(dock) {
        return false;
    }
    let mut seen = Vec::new();
    for (index, surface) in dock.iter_surfaces_indexed() {
        let tree = match surface {
            Surface::Empty => continue,
            Surface::Main(_) if index != SurfaceIndex::main() => return false,
            Surface::Window(..) if index == SurfaceIndex::main() => return false,
            Surface::Main(tree) | Surface::Window(tree, _) => tree,
        };
        if !is_well_formed(tree) {
            return false;
        }
        for tab in tree.tabs() {
            if seen.contains(tab) {
                return false;
            }
            seen.push(*tab);
        }
    }
    true
}

/// Returns whether the main surface holds the canvas in a leaf of its
/// own.
fn canvas_alone(dock: &DockState<PanelKind>) -> bool {
    let Some(Surface::Main(main)) = dock.get_surface(SurfaceIndex::main()) else {
        return false;
    };
    main.find_tab(&PanelKind::Canvas)
        .and_then(|(node, _)| main[node].tabs())
        .is_some_and(|tabs| tabs.len() == 1)
}

/// Returns whether `tree` is a non-empty binary tree whose splits have
/// two children, whose leaves have tabs and no children, and whose
/// fractions lie in 0..=1, so egui_dock can lay it out without panicking.
fn is_well_formed(tree: &Tree<PanelKind>) -> bool {
    let nodes: Vec<&Node<PanelKind>> = tree.iter().collect();
    let present = |i: usize| nodes.get(i).is_some_and(|n| !n.is_empty());
    if !present(0) {
        return false;
    }
    nodes.iter().enumerate().all(|(i, node)| {
        let reachable = NodeIndex(i).parent().is_none_or(|p| nodes[p.0].is_parent());
        let children = [2 * i + 1, 2 * i + 2].map(present);
        match node {
            Node::Empty => !reachable && children == [false, false],
            Node::Leaf(leaf) => {
                reachable
                    && !leaf.tabs.is_empty()
                    && leaf.active.0 < leaf.tabs.len()
                    && children == [false, false]
            }
            Node::Horizontal(split) | Node::Vertical(split) => {
                reachable && (0.0..=1.0).contains(&split.fraction) && children == [true, true]
            }
        }
    })
}

/// Returns the kinds in the subtree of `tree` rooted at `root`.
fn kinds_under(tree: &Tree<PanelKind>, root: NodeIndex) -> Vec<PanelKind> {
    tree.iter()
        .enumerate()
        .filter(|(i, _)| is_descendant(NodeIndex(*i), root))
        .flat_map(|(_, n)| n.iter_tabs().copied().collect::<Vec<_>>())
        .collect()
}

/// Returns the active tab of the top left leaf under `node`.
fn first_tab(tree: &Tree<PanelKind>, mut node: NodeIndex) -> Option<PanelKind> {
    loop {
        match tree.iter().nth(node.0)? {
            Node::Leaf(leaf) => return leaf.tabs.get(leaf.active.0).copied(),
            Node::Horizontal(_) | Node::Vertical(_) => node = node.left(),
            Node::Empty => return None,
        }
    }
}

/// Returns whether `node` is `root` or lies below it.
fn is_descendant(mut node: NodeIndex, root: NodeIndex) -> bool {
    loop {
        if node == root {
            return true;
        }
        match node.parent() {
            Some(p) if p.level() >= root.level() => node = p,
            _ => return false,
        }
    }
}

/// Returns the lowest node that holds every node of `nodes`; `None` for
/// none.
fn common_ancestor(nodes: &[NodeIndex]) -> Option<NodeIndex> {
    let (&first, rest) = nodes.split_first()?;
    Some(rest.iter().fold(first, |mut a, &b| {
        let mut b = b;
        while a != b {
            if a.level() >= b.level() {
                a = a.parent().expect("deeper node has a parent");
            } else {
                b = b.parent().expect("deeper node has a parent");
            }
        }
        a
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_kinds(l: &PanelLayout) -> Vec<PanelKind> {
        l.panels()
            .into_iter()
            .filter_map(|(k, open)| open.then_some(k))
            .collect()
    }

    /// Returns the kinds of the main surface's leaves, left to right and
    /// top to bottom, with the split directions between them.
    fn main_shape(l: &PanelLayout) -> String {
        fn walk(tree: &Tree<PanelKind>, i: NodeIndex, out: &mut String) {
            match &tree[i] {
                Node::Leaf(leaf) => {
                    let names: Vec<&str> = leaf.tabs.iter().map(|k| k.title()).collect();
                    out.push_str(&names.join("|"));
                }
                Node::Horizontal(_) | Node::Vertical(_) => {
                    let sep = if tree[i].is_horizontal() {
                        " , "
                    } else {
                        " / "
                    };
                    out.push('(');
                    walk(tree, i.left(), out);
                    out.push_str(sep);
                    walk(tree, i.right(), out);
                    out.push(')');
                }
                Node::Empty => out.push('-'),
            }
        }
        let mut out = String::new();
        walk(l.dock.main_surface(), NodeIndex::root(), &mut out);
        out
    }

    const DEFAULT_SHAPE: &str =
        "((Layers / Fields) , ((Canvas / Data) , (Properties / Media|Label|Fonts)))";

    /// Every kind the user can close, in [`PanelKind::ALL`] order.
    fn closable() -> Vec<PanelKind> {
        PanelKind::ALL
            .into_iter()
            .filter(|k| k.is_closable())
            .collect()
    }

    /// Calls `visit` with every permutation of `items` (Heap's algorithm).
    fn permutations(items: &mut [PanelKind], k: usize, visit: &mut impl FnMut(&[PanelKind])) {
        if k <= 1 {
            visit(items);
            return;
        }
        for i in 0..k {
            permutations(items, k - 1, visit);
            items.swap(if k.is_multiple_of(2) { i } else { 0 }, k - 1);
        }
    }

    #[test]
    fn default_layout_opens_every_kind_once() {
        let l = PanelLayout::default();
        assert_eq!(open_kinds(&l), PanelKind::ALL);
        assert_eq!(main_shape(&l), DEFAULT_SHAPE);
        assert!(is_valid(&l.dock));
    }

    #[test]
    fn serde_names_are_snake_case() {
        let names: Vec<String> = PanelKind::ALL
            .iter()
            .map(|k| serde_json::to_string(k).unwrap())
            .collect();
        assert_eq!(
            names,
            [
                r#""canvas""#,
                r#""layers""#,
                r#""properties""#,
                r#""media""#,
                r#""label""#,
                r#""fields""#,
                r#""fonts""#,
                r#""data""#
            ]
        );
    }

    #[test]
    fn canvas_does_not_close() {
        let mut l = PanelLayout::default();
        assert_eq!(l.close(PanelKind::Canvas), Err(CANVAS_NOT_CLOSABLE));
        assert!(l.is_open(PanelKind::Canvas));
        assert_eq!(l, PanelLayout::default());
    }

    #[test]
    fn closed_panels_reopen_at_their_default_place() {
        for kind in closable() {
            let mut l = PanelLayout::default();
            l.close(kind).unwrap();
            assert!(!l.is_open(kind));
            assert!(is_valid(&l.dock));
            l.open(kind);
            assert_eq!(main_shape(&l), DEFAULT_SHAPE, "{kind:?}");
            // Opening makes the panel the active tab of its group; Media is
            // the active one by default.
            l.focus(PanelKind::Media);
            assert_eq!(l, PanelLayout::default(), "{kind:?}");
        }
    }

    #[test]
    fn panels_reopen_in_any_order() {
        let mut others = closable();
        let n = others.len();
        let mut count = 0;
        permutations(&mut others, n, &mut |order| {
            let mut l = PanelLayout::default();
            for k in order {
                l.close(*k).unwrap();
            }
            assert_eq!(main_shape(&l), "Canvas");
            for k in order {
                l.open(*k);
                assert!(is_valid(&l.dock));
            }
            assert_eq!(main_shape(&l), DEFAULT_SHAPE, "{order:?}");
            l.focus(PanelKind::Media);
            assert_eq!(l, PanelLayout::default(), "{order:?}");
            count += 1;
        });
        assert_eq!(count, (1..=n).product::<usize>());
    }

    #[test]
    fn tab_reopens_in_its_group_order() {
        let mut l = PanelLayout::default();
        for kind in [PanelKind::Media, PanelKind::Fonts] {
            l.close(kind).unwrap();
        }
        // Data stacked into the group keeps its place before Label.
        l.close(PanelKind::Data).unwrap();
        let main = l.dock.main_surface_mut();
        let (group, _) = main.find_tab(&PanelKind::Label).unwrap();
        main.leaf_mut(group).unwrap().insert_tab(0, PanelKind::Data);
        l.open(PanelKind::Fonts);
        l.open(PanelKind::Media);
        assert_eq!(
            main_shape(&l),
            "((Layers / Fields) , (Canvas , (Properties / Media|Data|Label|Fonts)))"
        );
    }

    #[test]
    fn open_panel_is_not_duplicated() {
        let mut l = PanelLayout::default();
        l.open(PanelKind::Data);
        l.focus(PanelKind::Layers);
        assert_eq!(main_shape(&l), DEFAULT_SHAPE);
    }

    #[test]
    fn panel_reopens_beside_moved_neighbours() {
        // Data stacked as a tab on Properties, Layers and Fields closed: Layers comes
        // back on the left of everything.
        let mut l = PanelLayout::default();
        l.close(PanelKind::Data).unwrap();
        l.close(PanelKind::Layers).unwrap();
        l.close(PanelKind::Fields).unwrap();
        let main = l.dock.main_surface_mut();
        let (props, _) = main.find_tab(&PanelKind::Properties).unwrap();
        main.leaf_mut(props).unwrap().append_tab(PanelKind::Data);
        l.open(PanelKind::Layers);
        assert_eq!(
            main_shape(&l),
            "(Layers , (Canvas , (Properties|Data / Media|Label|Fonts)))"
        );
        assert!(is_valid(&l.dock));
    }

    #[test]
    fn focus_selects_the_tab() {
        let mut l = PanelLayout::default();
        l.close(PanelKind::Data).unwrap();
        let main = l.dock.main_surface_mut();
        let (props, _) = main.find_tab(&PanelKind::Properties).unwrap();
        main.leaf_mut(props).unwrap().append_tab(PanelKind::Data);
        let active = |l: &PanelLayout| {
            let leaf = l.dock.main_surface().leaf(props).unwrap();
            leaf.tabs[leaf.active.0]
        };
        assert_eq!(active(&l), PanelKind::Data);
        l.focus(PanelKind::Properties);
        assert_eq!(active(&l), PanelKind::Properties);
        assert_eq!(l.dock.focused_leaf().map(|p| p.node), Some(props));
    }

    #[test]
    fn floating_panel_closes_with_its_window() {
        let mut l = PanelLayout::default();
        let path = l.dock.find_tab(&PanelKind::Data).unwrap();
        l.dock.detach_tab(
            path,
            Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(200.0, 100.0)),
        );
        assert!(is_valid(&l.dock));
        assert_eq!(l.dock.iter_surfaces().filter(|s| !s.is_empty()).count(), 2);
        l.close(PanelKind::Data).unwrap();
        assert!(!l.is_open(PanelKind::Data));
        assert_eq!(l.dock.iter_surfaces().filter(|s| !s.is_empty()).count(), 1);
        l.open(PanelKind::Data);
        assert_eq!(main_shape(&l), DEFAULT_SHAPE);
    }

    #[test]
    fn reset_restores_the_default() {
        let mut l = PanelLayout::default();
        l.close(PanelKind::Layers).unwrap();
        l.close(PanelKind::Data).unwrap();
        l.reset();
        assert_eq!(l, PanelLayout::default());
    }

    #[test]
    fn json_round_trip_keeps_floating_windows() {
        let mut l = PanelLayout::default();
        let path = l.dock.find_tab(&PanelKind::Layers).unwrap();
        l.dock.detach_tab(
            path,
            Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(200.0, 100.0)),
        );
        let json = serde_json::to_string(&l).unwrap();
        let back: PanelLayout = serde_json::from_str(&json).unwrap();
        assert_eq!(back, l);
        assert!(back.is_open(PanelKind::Layers));
    }

    #[test]
    fn invalid_layouts_load_as_default() {
        let layout = |dock: DockState<PanelKind>| PanelLayout { dock }.to_json();
        let load = |json: String| PanelLayout::from_json(&json);

        let mut twice = PanelLayout::default().dock;
        twice.push_to_first_leaf(PanelKind::Data);
        assert!(load(layout(twice)).is_none());

        let no_canvas = DockState::new(vec![PanelKind::Layers]);
        assert!(load(layout(no_canvas)).is_none());

        let mut beside_canvas = DockState::new(vec![PanelKind::Canvas]);
        beside_canvas.push_to_first_leaf(PanelKind::Data);
        assert!(load(layout(beside_canvas)).is_none());

        let mut canvas_window = DockState::new(vec![PanelKind::Layers]);
        canvas_window.add_window(vec![PanelKind::Canvas]);
        assert!(load(layout(canvas_window)).is_none());

        assert!(load("{\"surfaces\": 3}".to_owned()).is_none());
        let unknown = layout(PanelLayout::default().dock).replace("\"data\"", "\"printer\"");
        assert!(load(unknown).is_none());
    }

    #[test]
    fn drop_onto_canvas_is_undone() {
        let mut l = PanelLayout::default();
        let before = l.dock.clone();
        l.close(PanelKind::Data).unwrap();
        let (canvas, _) = l.dock.main_surface().find_tab(&PanelKind::Canvas).unwrap();
        l.dock.main_surface_mut()[canvas].append_tab(PanelKind::Data);
        l.settle(before);
        assert_eq!(l, PanelLayout::default());
    }

    #[test]
    fn drop_beside_canvas_stays() {
        let mut l = PanelLayout::default();
        let before = l.dock.clone();
        l.close(PanelKind::Data).unwrap();
        let (canvas, _) = l.dock.main_surface().find_tab(&PanelKind::Canvas).unwrap();
        l.dock
            .main_surface_mut()
            .split_right(canvas, 0.7, vec![PanelKind::Data]);
        let moved = l.clone();
        l.settle(before);
        assert_eq!(l, moved);
    }

    #[test]
    fn missing_kinds_stay_closed() {
        let mut dock = DockState::new(vec![PanelKind::Canvas]);
        dock.main_surface_mut()
            .split_right(NodeIndex::root(), 0.7, vec![PanelKind::Properties]);
        let l = PanelLayout::from_json(&PanelLayout { dock }.to_json()).unwrap();
        assert_eq!(open_kinds(&l), [PanelKind::Canvas, PanelKind::Properties]);
    }

    #[test]
    fn stored_value_of_another_shape_loads_as_default() {
        let l: PanelLayout = serde_json::from_str("{\"a\": [1, 2]}").unwrap();
        assert_eq!(l, PanelLayout::default());
        let l: PanelLayout = serde_json::from_str("\"not json\"").unwrap();
        assert_eq!(l, PanelLayout::default());
    }
}
