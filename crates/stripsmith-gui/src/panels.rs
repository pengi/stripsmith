//! Layout of the dockable panels: which panels are open, how they split
//! the window and which are stacked as tabs.
//!
//! [`PanelLayout`] is the only way the UI changes the layout. Its public
//! methods take and return [`PanelKind`]s only, so a tool outside the UI
//! (an MCP tool) can drive the same operations.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, Frame, HighlightState, Id, Margin, PointerButton, Rect, Response, Sense,
    Stroke, StrokeKind, TextStyle, Ui, UiBuilder, Vec2, WidgetInfo, WidgetText, accesskit, vec2,
};
use egui_phosphor::regular as icon;
use egui_tiles::{
    Behavior, Container, EditAction, Linear, LinearDir, SimplificationOptions, TabState, Tile,
    TileId, Tiles, Tree, UiResponse,
};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::theme::{self, DockStyle};

/// Reason [`PanelLayout::close`] refuses the canvas.
pub const CANVAS_NOT_CLOSABLE: &str = "[panel error]: Cannot close canvas";

/// A panel of the main window.
///
/// The serde names are stored in the preferences; renaming one closes
/// that panel in stored layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    /// The label being edited; always open, alone in its group.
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
}

/// Rules that keep the tree in one shape: split containers hold tab
/// groups or splits of the other direction, tab groups hold panels.
const SIMPLIFICATION: SimplificationOptions = SimplificationOptions {
    prune_empty_tabs: true,
    prune_empty_containers: true,
    prune_single_child_tabs: true,
    prune_single_child_containers: true,
    all_panes_must_have_tabs: true,
    join_nested_linear_containers: true,
    flatten_tabs_in_tabs: true,
};

/// Arrangement of the panels.
///
/// Invariants: every kind appears exactly once, in a tab group; the group
/// of [`PanelKind::Canvas`] holds nothing else, and the canvas is
/// visible. A closed panel is an invisible tile, which keeps its place.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelLayout {
    tree: Tree<PanelKind>,
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self {
            tree: default_tree(),
        }
    }
}

/// Returns the id of the tree, which egui keys drags with. Stored layouts
/// take this one, not the stored value.
fn tree_id() -> Id {
    Id::unique("panels")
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
fn default_tree() -> Tree<PanelKind> {
    let mut tiles = Tiles::default();
    let mut group = |kinds: &[PanelKind]| {
        let panes = kinds.iter().map(|k| tiles.insert_pane(*k)).collect();
        tiles.insert_tab_tile(panes)
    };
    let [layers, fields, canvas, data, properties, media] = [
        group(&[PanelKind::Layers]),
        group(&[PanelKind::Fields]),
        group(&[PanelKind::Canvas]),
        group(&[PanelKind::Data]),
        group(&[PanelKind::Properties]),
        group(&[PanelKind::Media, PanelKind::Label, PanelKind::Fonts]),
    ];
    // The left column takes about 220 pt and the right one about 300 pt of
    // a 1280 pt window, Data about 300 pt of the height, the upper panel of
    // a side column a little more than half of it.
    let left = split(
        &mut tiles,
        LinearDir::Vertical,
        &[(layers, 0.55), (fields, 0.45)],
    );
    let centre = split(
        &mut tiles,
        LinearDir::Vertical,
        &[(canvas, 0.6), (data, 0.4)],
    );
    let right = split(
        &mut tiles,
        LinearDir::Vertical,
        &[(properties, 0.55), (media, 0.45)],
    );
    let root = split(
        &mut tiles,
        LinearDir::Horizontal,
        &[(left, 0.18), (centre, 0.574), (right, 0.246)],
    );
    Tree::new(tree_id(), root, tiles)
}

/// Inserts a split of `children` with their fractions of its size.
fn split(tiles: &mut Tiles<PanelKind>, dir: LinearDir, children: &[(TileId, f32)]) -> TileId {
    let mut linear = Linear::new(dir, children.iter().map(|(id, _)| *id).collect());
    for (id, fraction) in children {
        // A tile dropped into the split gets a share of 1, the average
        // while the shares add up to the number of children.
        linear
            .shares
            .set_share(*id, fraction * children.len() as f32);
    }
    tiles.insert_container(linear)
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
        self.tree.is_visible(self.tile(kind))
    }

    /// Opens `kind` at the place it was closed at and makes it the active
    /// tab. An open panel only becomes the active tab.
    pub fn open(&mut self, kind: PanelKind) {
        let tile = self.tile(kind);
        self.tree.set_visible(tile, true);
        self.tree.make_active(|id, _| id == tile);
    }

    /// Closes `kind`. The canvas stays open.
    pub fn close(&mut self, kind: PanelKind) -> Result<(), &'static str> {
        if !kind.is_closable() {
            return Err(CANVAS_NOT_CLOSABLE);
        }
        let tile = self.tile(kind);
        self.tree.set_visible(tile, false);
        let group = self.group(kind);
        if let Some(Tile::Container(Container::Tabs(mut tabs))) = self.tree.tiles.remove(group) {
            tabs.ensure_active(&self.tree.tiles);
            self.tree
                .tiles
                .insert(group, Tile::Container(Container::Tabs(tabs)));
        }
        Ok(())
    }

    /// Makes `kind` the active tab of its group, opening it first when
    /// closed.
    pub fn focus(&mut self, kind: PanelKind) {
        self.open(kind);
    }

    /// Returns to the default layout: every panel open at its default
    /// place.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn tile(&self, kind: PanelKind) -> TileId {
        self.tree
            .tiles
            .find_pane(&kind)
            .expect("layout holds every kind")
    }

    /// Returns the tab group that holds `kind`.
    fn group(&self, kind: PanelKind) -> TileId {
        self.tree
            .tiles
            .parent_of(self.tile(kind))
            .expect("every panel is in a tab group")
    }

    /// Shows the panels in `ui`; `content` draws each panel.
    pub(crate) fn show(&mut self, ui: &mut Ui, style: DockStyle, content: &mut impl PanelContent) {
        let drag = self.tree.dragged_id(ui).map(|id| (id, self.tree.clone()));
        let canvas = [self.tile(PanelKind::Canvas), self.group(PanelKind::Canvas)];
        let mut behavior = PanelBehavior {
            canvas_rects: canvas.map(|id| self.tree.tiles.rect(id)),
            canvas,
            dividers: dividers(&self.tree),
            style,
            content,
            dropped: false,
            closed: None,
        };
        self.tree.ui(&mut behavior, ui);
        let (dropped, closed) = (behavior.dropped, behavior.closed);
        if let (true, Some((tile, before))) = (dropped, drag) {
            self.settle(tile, before);
        }
        if let Some(kind) = closed {
            // Only closable tabs have a close button.
            let _ = self.close(kind);
        }
    }

    /// Normalizes the tree after a drop of `tile`, and undoes a drop that
    /// put a tab beside the canvas: egui_tiles 0.19 cannot refuse a drop
    /// target. Panels dock only beside the canvas, never over it.
    fn settle(&mut self, tile: TileId, before: Tree<PanelKind>) {
        hoist_split(&mut self.tree, tile);
        self.tree.simplify(&SIMPLIFICATION);
        if !is_valid(&self.tree) {
            self.tree = before;
        }
    }

    /// Returns the layout stored in `json`; `None` when it does not parse
    /// or breaks an invariant, as one stored before a kind was added does.
    fn from_json(json: &str) -> Option<Self> {
        let stored: Tree<PanelKind> = serde_json::from_str(json).ok()?;
        let tree = Tree::new(tree_id(), stored.root()?, stored.tiles);
        is_valid(&tree).then_some(Self { tree })
    }

    fn to_json(&self) -> String {
        serde_json::to_string(&self.tree).expect("layout serializes")
    }
}

/// Moves the split that a drop of `dropped` made inside a tab group out of
/// it, so the group splits as a whole.
///
/// egui_tiles 0.19 offers the halves of a group and of its active panel as
/// separate drop targets, a tab bar height apart. A drop on the latter
/// puts the split into the tab: `Tabs[Split[a, dropped], b]` becomes
/// `Split[Tabs[a, b], dropped]`.
fn hoist_split(tree: &mut Tree<PanelKind>, dropped: TileId) {
    let Some(split) = tree.tiles.parent_of(dropped) else {
        return;
    };
    let Some(group) = tree.tiles.parent_of(split) else {
        return;
    };
    let panel = match (
        tree.tiles.get_container(group),
        tree.tiles.get_container(split),
    ) {
        (Some(Container::Tabs(_)), Some(Container::Linear(linear))) => {
            linear.children.iter().copied().find(|c| *c != dropped)
        }
        _ => None,
    };
    let Some(panel) = panel else {
        return;
    };
    let parent = tree.tiles.parent_of(group);
    if let Some(Tile::Container(Container::Tabs(tabs))) = tree.tiles.get_mut(group) {
        replace(&mut tabs.children, split, panel);
        tabs.set_active(panel);
    }
    if let Some(Tile::Container(Container::Linear(linear))) = tree.tiles.get_mut(split) {
        replace(&mut linear.children, panel, group);
        linear.shares.replace_with(panel, group);
    }
    match parent.and_then(|p| tree.tiles.get_mut(p)) {
        Some(Tile::Container(Container::Linear(linear))) => {
            replace(&mut linear.children, group, split);
            linear.shares.replace_with(group, split);
        }
        Some(_) => {}
        None => tree.root = Some(split),
    }
}

fn replace(children: &mut [TileId], old: TileId, new: TileId) {
    for child in children.iter_mut().filter(|c| **c == old) {
        *child = new;
    }
}

/// Returns whether `tree` keeps the invariants of [`PanelLayout`] and holds
/// no tile outside them.
fn is_valid(tree: &Tree<PanelKind>) -> bool {
    /// Walks the tile `id`; `false` for a tile seen before or out of place.
    fn walk(tiles: &Tiles<PanelKind>, id: TileId, seen: &mut HashSet<TileId>) -> bool {
        if !seen.insert(id) || !tiles.is_visible(id) {
            return false;
        }
        match tiles.get(id) {
            Some(Tile::Container(Container::Tabs(tabs))) => {
                !tabs.children.is_empty()
                    && tabs.active.is_none_or(|a| tabs.children.contains(&a))
                    && tabs
                        .children
                        .iter()
                        .all(|c| seen.insert(*c) && tiles.get(*c).is_some_and(Tile::is_pane))
            }
            Some(Tile::Container(Container::Linear(linear))) => {
                !linear.children.is_empty()
                    && linear.children.iter().all(|c| {
                        let share = linear.shares[*c];
                        share.is_finite() && share > 0.0 && walk(tiles, *c, seen)
                    })
            }
            Some(Tile::Container(Container::Grid(_)) | Tile::Pane(_)) | None => false,
        }
    }
    let tiles = &tree.tiles;
    let mut seen = HashSet::new();
    let well_formed = tree
        .root
        .is_some_and(|root| walk(tiles, root, &mut seen) && seen.len() == tiles.len());
    let panes = tiles.tiles().filter(|t| t.is_pane()).count();
    let canvas = tiles.find_pane(&PanelKind::Canvas);
    let canvas_alone = canvas.is_some_and(|c| {
        tiles.is_visible(c)
            && tiles
                .parent_of(c)
                .and_then(|group| tiles.get_container(group))
                .is_some_and(|group| group.num_children() == 1)
    });
    well_formed
        && canvas_alone
        && panes == PanelKind::ALL.len()
        && PanelKind::ALL.iter().all(|k| tiles.find_pane(k).is_some())
}

/// A divider between two neighbours of a split.
struct Divider {
    split: TileId,
    /// Position among the dividers shown in the split.
    index: usize,
    label: String,
}

/// Returns the dividers `tree` shows, named after the panels beside them.
fn dividers(tree: &Tree<PanelKind>) -> Vec<Divider> {
    let tiles = &tree.tiles;
    let mut dividers = Vec::new();
    for (id, tile) in tiles.iter() {
        let Tile::Container(Container::Linear(linear)) = tile else {
            continue;
        };
        let names: Vec<&str> = linear
            .children
            .iter()
            .filter_map(|c| first_tab(tiles, *c).map(PanelKind::title))
            .collect();
        dividers.extend(names.windows(2).enumerate().map(|(index, pair)| Divider {
            split: *id,
            index,
            label: format!("Resize {} and {}", pair[0], pair[1]),
        }));
    }
    dividers
}

/// Returns the active tab of the top left group under `id`; `None` when
/// every panel there is closed.
fn first_tab(tiles: &Tiles<PanelKind>, id: TileId) -> Option<PanelKind> {
    match tiles.get(id)? {
        Tile::Pane(kind) => tiles.is_visible(id).then_some(*kind),
        Tile::Container(Container::Tabs(tabs)) => first_tab(tiles, tabs.next_active(tiles)?),
        Tile::Container(container) => container.children().find_map(|c| first_tab(tiles, *c)),
    }
}

/// Source of the titles and contents of the panels.
pub(crate) trait PanelContent {
    /// Returns the text of `kind`'s tab, after its icon.
    fn title(&self, kind: PanelKind) -> String;
    /// Draws `kind` into `ui`, inside the panel's margins.
    fn ui(&mut self, ui: &mut Ui, kind: PanelKind);
}

/// Returns the space between the edge of `kind` and its content.
fn margin(kind: PanelKind) -> Margin {
    match kind {
        PanelKind::Canvas => Margin::ZERO,
        // Row highlights of lists reach closer to the edges than forms.
        PanelKind::Layers | PanelKind::Fields => Margin::symmetric(6, theme::PANEL_MARGIN),
        PanelKind::Properties | PanelKind::Media | PanelKind::Label | PanelKind::Fonts => {
            Margin::same(theme::PANEL_MARGIN)
        }
        PanelKind::Data => Margin::symmetric(10, 0),
    }
}

/// Width of the close button at the end of a tab, in points.
const CLOSE_BUTTON: f32 = 24.0;
/// Edge length of the cross in the close button, in points.
const CLOSE_CROSS: f32 = 9.0;

/// Look and rules of the tree for one pass.
struct PanelBehavior<'a, C> {
    content: &'a mut C,
    style: DockStyle,
    /// The canvas and its tab group.
    canvas: [TileId; 2],
    /// Where `canvas` was drawn in the last pass.
    canvas_rects: [Option<Rect>; 2],
    dividers: Vec<Divider>,
    /// A dragged tile was dropped in this pass.
    dropped: bool,
    /// Panel whose close button was clicked in this pass.
    closed: Option<PanelKind>,
}

impl<C: PanelContent> PanelBehavior<'_, C> {
    fn tab_title(&self, kind: PanelKind) -> String {
        format!("{}  {}", kind.icon(), self.content.title(kind))
    }

    /// Returns whether `preview`, inside `parent`, is a place for a tab
    /// beside the canvas, which [`PanelLayout::settle`] undoes.
    fn covers_canvas(&self, parent: Rect, preview: Rect) -> bool {
        let near = |a: Rect, b: Rect| (a.min - b.min).length() + (a.max - b.max).length() < 1.0;
        let bar = self.style.tab_bar_height;
        self.canvas_rects.iter().flatten().any(|canvas| {
            let mut body = *canvas;
            body.min.y += bar;
            near(parent, *canvas) && (near(preview, body) || preview.height() <= bar)
        })
    }
}

impl<C: PanelContent> Behavior<PanelKind> for PanelBehavior<'_, C> {
    fn pane_ui(&mut self, ui: &mut Ui, _id: TileId, kind: &mut PanelKind) -> UiResponse {
        let rect = ui.max_rect();
        // The canvas paints its own background edge to edge.
        if *kind != PanelKind::Canvas {
            ui.painter().rect_filled(rect, 0.0, self.style.body);
        }
        // The id follows the panel when it moves, so its scroll position and
        // widget state do too.
        let mut ui = ui.new_child(
            UiBuilder::new()
                .scope_id(Id::unique(("panel", *kind)))
                .max_rect(rect - margin(*kind)),
        );
        self.content.ui(&mut ui, *kind);
        UiResponse::None
    }

    fn tab_title_for_pane(&mut self, kind: &PanelKind) -> WidgetText {
        self.tab_title(*kind).into()
    }

    fn tab_ui(
        &mut self,
        tiles: &mut Tiles<PanelKind>,
        ui: &mut Ui,
        id: Id,
        tile: TileId,
        state: &TabState,
    ) -> Response {
        let kind = *tiles.get_pane(&tile).expect("tabs hold panels");
        let title = self.tab_title(kind);
        let galley = WidgetText::from(title.as_str()).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            TextStyle::Button,
        );
        let close_width = if state.closable { CLOSE_BUTTON } else { 0.0 };
        let text_width = galley.size().x + 2.0 * self.tab_title_spacing(ui.visuals());
        let size = vec2(text_width + close_width, ui.available_height());
        let (_, rect) = ui.allocate_space(size);
        let draggable = self.is_tile_draggable(tiles, tile);
        let sense = if draggable {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let mut response = ui.interact(rect, id, sense);
        response
            .widget_info(|| WidgetInfo::selected(egui::Role::Button, true, state.active, &title));
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(accesskit::Role::Tab);
            node.set_selected(state.active);
            node.clear_toggled();
        });
        if draggable {
            response = response.on_hover_cursor(self.tab_hover_cursor_icon());
        }
        // The place of a dragged tab stays empty.
        if state.is_being_dragged {
            return response;
        }

        let (mut fill, mut outline, text) = self.style.tab(state.active, response.hovered());
        if response.has_focus() {
            outline = self.style.accent;
            if !state.active {
                fill = Color32::TRANSPARENT;
            }
        }
        let painter = ui.painter().clone();
        let radius = self.style.tab_radius;
        let stroke = Stroke::new(1.0, outline);
        painter.rect(rect, radius, fill, stroke, StrokeKind::Inside);
        if state.active {
            // Joins the tab with its body.
            painter.hline(
                rect.x_range().shrink(1.0),
                rect.bottom() - 0.5,
                Stroke::new(2.0, fill),
            );
        }
        let mut text_rect = rect;
        text_rect.set_width(text_width);
        let pos = Align2::CENTER_CENTER
            .align_size_within_rect(galley.size(), text_rect)
            .min;
        painter.galley(pos, galley, text);

        if state.closable {
            let button = Rect::from_center_size(
                egui::pos2(text_rect.right() + close_width / 2.0, rect.center().y),
                Vec2::splat(CLOSE_BUTTON),
            );
            let close = ui
                .interact(button, id.with("close"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            close.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Close tab"));
            let mut color = self.style.text_weak;
            if close.hovered() || close.has_focus() {
                color = self.style.text;
                painter.rect_filled(button, radius, self.style.close_hovered);
            }
            let cross = Rect::from_center_size(button.center(), Vec2::splat(CLOSE_CROSS));
            let stroke = Stroke::new(1.0, color);
            painter.line_segment([cross.left_top(), cross.right_bottom()], stroke);
            painter.line_segment([cross.right_top(), cross.left_bottom()], stroke);
            let mut clicked = close.clicked() || response.clicked_by(PointerButton::Middle);
            response.context_menu(|ui| {
                if ui.button("Close").clicked() {
                    clicked = true;
                    ui.close();
                }
            });
            if clicked {
                self.closed = Some(kind);
            }
        }
        response
    }

    /// Draws the title of the dragged panel, or of each panel of a group.
    fn drag_ui(&mut self, tiles: &Tiles<PanelKind>, ui: &mut Ui, tile: TileId) {
        let kinds: Vec<PanelKind> = match tiles.get(tile) {
            Some(Tile::Pane(kind)) => vec![*kind],
            Some(Tile::Container(group)) => group
                .children()
                .filter(|c| tiles.is_visible(**c))
                .filter_map(|c| tiles.get_pane(c).copied())
                .collect(),
            None => return,
        };
        Frame::new()
            .fill(self.style.body)
            .stroke(Stroke::new(1.0, self.style.border))
            .corner_radius(theme::RADIUS)
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for kind in kinds {
                        ui.add(egui::Label::new(self.tab_title(kind)).extend());
                    }
                });
            });
    }

    fn is_tab_closable(&self, tiles: &Tiles<PanelKind>, tile: TileId) -> bool {
        tiles.get_pane(&tile).is_some_and(|k| k.is_closable())
    }

    /// Holds the canvas in place: as a dragged tab it could only be
    /// refused by every group. The other panels move around it.
    fn is_tile_draggable(&self, _tiles: &Tiles<PanelKind>, tile: TileId) -> bool {
        !self.canvas.contains(&tile)
    }

    fn simplification_options(&self) -> SimplificationOptions {
        SIMPLIFICATION
    }

    fn tab_bar_height(&self, _style: &egui::Style) -> f32 {
        self.style.tab_bar_height
    }

    fn tab_bar_color(&self, _visuals: &egui::Visuals) -> Color32 {
        self.style.tab_bar
    }

    /// Smallest size a drag leaves a panel, in points.
    fn min_size(&self) -> f32 {
        150.0
    }

    /// Returns the line of a divider and names the divider for screen
    /// readers and tests: egui_tiles 0.19 gives it neither role nor label.
    fn resize_stroke(&self, ui: &Ui, resize_id: Id, state: HighlightState) -> Stroke {
        // The id `Linear` gives a divider in the `Ui` it passes here.
        let divider = self
            .dividers
            .iter()
            .find(|d| ui.scope_id().with((d.split, "resize", d.index)) == resize_id);
        if let Some(divider) = divider {
            ui.ctx().accesskit_node_builder(resize_id, |node| {
                node.set_role(accesskit::Role::Splitter);
                node.set_label(divider.label.as_str());
            });
        }
        let color = match state {
            HighlightState::Idle => self.style.border,
            _ => self.style.accent,
        };
        Stroke::new(1.0, color)
    }

    fn paint_drag_preview(
        &self,
        _visuals: &egui::Visuals,
        painter: &egui::Painter,
        parent: Option<Rect>,
        preview: Rect,
    ) {
        if parent.is_some_and(|parent| self.covers_canvas(parent, preview)) {
            return;
        }
        let stroke = Stroke::new(1.0, self.style.accent);
        if let Some(parent) = parent {
            painter.rect(
                parent,
                theme::RADIUS,
                self.style.drop_parent,
                stroke,
                StrokeKind::Inside,
            );
        }
        painter.rect_filled(preview, 0.0, self.style.drop_target);
    }

    fn on_edit(&mut self, action: EditAction) {
        self.dropped |= action == EditAction::TileDropped;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn open_kinds(l: &PanelLayout) -> Vec<PanelKind> {
        l.panels()
            .into_iter()
            .filter_map(|(k, open)| open.then_some(k))
            .collect()
    }

    /// Returns the open panels in their groups, left to right and top to
    /// bottom, with the split directions between them.
    fn shape(l: &PanelLayout) -> String {
        fn walk(tiles: &Tiles<PanelKind>, id: TileId) -> Option<String> {
            let (parts, separator) = match tiles.get(id).unwrap() {
                Tile::Pane(kind) => {
                    return tiles.is_visible(id).then(|| kind.title().to_owned());
                }
                Tile::Container(c) => (
                    c.children()
                        .filter_map(|c| walk(tiles, *c))
                        .collect::<Vec<_>>(),
                    match c {
                        Container::Tabs(_) => "|",
                        Container::Linear(l) if l.dir == LinearDir::Horizontal => " , ",
                        _ => " / ",
                    },
                ),
            };
            match parts.as_slice() {
                [] => None,
                [only] => Some(only.clone()),
                _ if separator == "|" => Some(parts.join(separator)),
                _ => Some(format!("({})", parts.join(separator))),
            }
        }
        walk(&l.tree.tiles, l.tree.root.unwrap()).unwrap()
    }

    const DEFAULT_SHAPE: &str =
        "((Layers / Fields) , (Canvas / Data) , (Properties / Media|Label|Fonts))";

    /// Every kind the user can close, in [`PanelKind::ALL`] order.
    fn closable() -> Vec<PanelKind> {
        PanelKind::ALL
            .into_iter()
            .filter(|k| k.is_closable())
            .collect()
    }

    /// Moves `kind` into the tab group of `target`, as a drop on its tab
    /// bar does.
    fn stack(l: &mut PanelLayout, kind: PanelKind, target: PanelKind) {
        let (tile, group) = (l.tile(kind), l.group(target));
        l.tree
            .move_tile_to_container(tile, group, usize::MAX, false);
    }

    /// Moves `kind` into a split with the panel `target` inside the
    /// target's tab, as a drop on the right half of the panel does.
    fn split_tab(l: &mut PanelLayout, kind: PanelKind, target: PanelKind) {
        let (tile, panel, group) = (l.tile(kind), l.tile(target), l.group(target));
        let old = l.group(kind);
        if let Some(Tile::Container(Container::Tabs(tabs))) = l.tree.tiles.get_mut(old) {
            tabs.children.retain(|c| *c != tile);
        }
        let split = l.tree.tiles.insert_horizontal_tile(vec![panel, tile]);
        if let Some(Tile::Container(Container::Tabs(tabs))) = l.tree.tiles.get_mut(group) {
            replace(&mut tabs.children, panel, split);
        }
    }

    #[test]
    fn default_layout_opens_every_kind_once() {
        let l = PanelLayout::default();
        assert_eq!(open_kinds(&l), PanelKind::ALL);
        assert_eq!(shape(&l), DEFAULT_SHAPE);
        assert!(is_valid(&l.tree));
        // The rules of the tree leave the default as it is.
        let mut simplified = l.clone();
        simplified.tree.simplify(&SIMPLIFICATION);
        assert_eq!(simplified, l);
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
            assert!(is_valid(&l.tree));
            l.open(kind);
            // Opening makes the panel the active tab of its group; Media is
            // the active one by default.
            l.focus(PanelKind::Media);
            assert_eq!(l, PanelLayout::default(), "{kind:?}");
        }
    }

    #[test]
    fn every_panel_closes_and_reopens() {
        let mut l = PanelLayout::default();
        for kind in closable() {
            l.close(kind).unwrap();
        }
        assert_eq!(shape(&l), "Canvas");
        assert!(is_valid(&l.tree));
        for kind in closable().into_iter().rev() {
            l.open(kind);
        }
        l.focus(PanelKind::Media);
        assert_eq!(l, PanelLayout::default());
    }

    #[test]
    fn open_panel_is_not_duplicated() {
        let mut l = PanelLayout::default();
        l.open(PanelKind::Data);
        l.focus(PanelKind::Layers);
        assert_eq!(shape(&l), DEFAULT_SHAPE);
    }

    #[test]
    fn moved_panel_reopens_where_it_was_closed() {
        let mut l = PanelLayout::default();
        stack(&mut l, PanelKind::Data, PanelKind::Properties);
        l.tree.simplify(&SIMPLIFICATION);
        let moved = "((Layers / Fields) , Canvas , (Properties|Data / Media|Label|Fonts))";
        assert_eq!(shape(&l), moved);
        l.close(PanelKind::Data).unwrap();
        l.open(PanelKind::Data);
        assert_eq!(shape(&l), moved);
        assert!(is_valid(&l.tree));
    }

    #[test]
    fn focus_selects_the_tab() {
        let mut l = PanelLayout::default();
        let active = |l: &PanelLayout| {
            let group = l.tree.tiles.get_container(l.group(PanelKind::Media));
            match group {
                Some(Container::Tabs(tabs)) => *l.tree.tiles.get_pane(&tabs.active?)?,
                _ => return None,
            }
            .into()
        };
        assert_eq!(active(&l), Some(PanelKind::Media));
        l.focus(PanelKind::Fonts);
        assert_eq!(active(&l), Some(PanelKind::Fonts));
        l.close(PanelKind::Fonts).unwrap();
        assert_eq!(active(&l), Some(PanelKind::Media));
    }

    #[test]
    fn reset_restores_the_default() {
        let mut l = PanelLayout::default();
        l.close(PanelKind::Layers).unwrap();
        stack(&mut l, PanelKind::Data, PanelKind::Properties);
        l.reset();
        assert_eq!(l, PanelLayout::default());
    }

    #[test]
    fn json_round_trip_keeps_closed_and_moved_panels() {
        let mut l = PanelLayout::default();
        stack(&mut l, PanelKind::Data, PanelKind::Properties);
        l.tree.simplify(&SIMPLIFICATION);
        l.close(PanelKind::Layers).unwrap();
        let json = serde_json::to_string(&l).unwrap();
        let back: PanelLayout = serde_json::from_str(&json).unwrap();
        assert_eq!(back, l);
        assert!(!back.is_open(PanelKind::Layers));
    }

    #[test]
    fn invalid_layouts_load_as_default() {
        let load = |tree: Tree<PanelKind>| PanelLayout::from_json(&PanelLayout { tree }.to_json());

        let mut twice = default_tree();
        let extra = twice.tiles.insert_pane(PanelKind::Data);
        let group = PanelLayout::default().group(PanelKind::Media);
        twice.move_tile_to_container(extra, group, 0, false);
        assert!(load(twice).is_none());

        let missing_kinds = Tree::new_tabs(tree_id(), vec![PanelKind::Canvas]);
        assert!(load(missing_kinds).is_none());

        let mut beside_canvas = PanelLayout::default();
        stack(&mut beside_canvas, PanelKind::Data, PanelKind::Canvas);
        assert!(load(beside_canvas.tree).is_none());

        let mut hidden_canvas = PanelLayout::default();
        let canvas = hidden_canvas.tile(PanelKind::Canvas);
        hidden_canvas.tree.set_visible(canvas, false);
        assert!(load(hidden_canvas.tree).is_none());

        let mut cycle = default_tree();
        let root = cycle.root.unwrap();
        if let Some(Tile::Container(Container::Linear(linear))) = cycle.tiles.get_mut(root) {
            linear.children.push(root);
        }
        assert!(load(cycle).is_none());

        assert!(PanelLayout::from_json("{\"root\": 3}").is_none());
        let unknown = PanelLayout::default()
            .to_json()
            .replace("\"data\"", "\"printer\"");
        assert!(PanelLayout::from_json(&unknown).is_none());
    }

    #[test]
    fn drop_onto_canvas_is_undone() {
        let mut l = PanelLayout::default();
        let before = l.tree.clone();
        stack(&mut l, PanelKind::Data, PanelKind::Canvas);
        l.settle(l.tile(PanelKind::Data), before);
        assert_eq!(l, PanelLayout::default());
    }

    #[test]
    fn drop_beside_canvas_stays() {
        let mut l = PanelLayout::default();
        let before = l.tree.clone();
        split_tab(&mut l, PanelKind::Data, PanelKind::Canvas);
        l.settle(l.tile(PanelKind::Data), before);
        assert_eq!(
            shape(&l),
            "((Layers / Fields) , Canvas , Data , (Properties / Media|Label|Fonts))"
        );
        assert!(is_valid(&l.tree));
    }

    #[test]
    fn drop_beside_a_stacked_panel_splits_its_group() {
        let mut l = PanelLayout::default();
        let before = l.tree.clone();
        split_tab(&mut l, PanelKind::Data, PanelKind::Media);
        l.settle(l.tile(PanelKind::Data), before);
        assert_eq!(
            shape(&l),
            "((Layers / Fields) , Canvas , (Properties / (Media|Label|Fonts , Data)))"
        );
        assert!(is_valid(&l.tree));
    }

    #[test]
    fn stored_value_of_another_shape_loads_as_default() {
        let l: PanelLayout = serde_json::from_str("{\"a\": [1, 2]}").unwrap();
        assert_eq!(l, PanelLayout::default());
        let l: PanelLayout = serde_json::from_str("\"not json\"").unwrap();
        assert_eq!(l, PanelLayout::default());
    }
}
