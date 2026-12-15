//! Outline panel: the element tree in stored draw order, with selection
//! shared with the canvas, inline rename, drag and drop to reorder and
//! reparent, and a context menu for grouping.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Key, Modifiers, Pos2, Rect, Response,
    ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    Command, ElementKind, LayoutDirection, Node, Point, Size, SizeRule, Template, ZPosition,
    is_valid_field_name,
};

use crate::actions::{self, EditAction};
use crate::prefs::OutlinePrefs;
use crate::state::{Editor, outermost};
use crate::theme::{self, Palette};
use crate::tools::Tool;

/// Default width of the panel, points.
pub const DEFAULT_WIDTH: f32 = 220.0;
/// Width range the panel resizes in, points.
pub const WIDTH_RANGE: std::ops::RangeInclusive<f32> = 160.0..=360.0;
/// Accessible label and tooltip of the toggle that shows the panel.
pub const TOGGLE_LABEL: &str = "Outline";
/// Accessible label of the root row, which stands for the label itself.
pub const ROOT_LABEL: &str = "Label";

const ROW_HEIGHT: f32 = 24.0;
/// Indent per nesting level, points.
const INDENT: f32 = 14.0;
/// Width of the disclosure triangle column, points.
const CARET_WIDTH: f32 = 14.0;
/// Characters of text content shown as a default name.
const NAME_CHARS: usize = 24;
const CHIP_FONT: f32 = 11.0;

/// Reason a drop into a dragged frame or one of its descendants is
/// refused.
pub const INTO_ITSELF: &str = "[outline error]: Cannot move frame into itself";

/// Place where dragged rows land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropTarget {
    /// Below the element in its parent's draw order: directly above it in
    /// the outline.
    Before(String),
    /// Directly after the element in its parent.
    After(String),
    /// On top of the frame's children; `None` is the top level.
    Into(Option<String>),
}

/// Inline name edit of a row.
#[derive(Debug, Clone, PartialEq)]
struct Rename {
    id: String,
    text: String,
    focused: bool,
}

/// Rows being dragged and where they would land.
#[derive(Debug, Clone, PartialEq)]
struct Drag {
    ids: Vec<String>,
    target: Option<DropTarget>,
}

/// State of the outline panel.
#[derive(Debug, Clone)]
pub struct OutlineState {
    /// Shows the panel; persisted in the preferences.
    pub visible: bool,
    /// Width of the panel as last shown, points; persisted in the
    /// preferences.
    pub width: f32,
    /// Frames shown collapsed; all others are expanded.
    collapsed: HashSet<String>,
    /// Row a Shift+click range starts from.
    anchor: Option<String>,
    rename: Option<Rename>,
    drag: Option<Drag>,
    /// Selection at the end of the outline's last frame; a different
    /// selection came from elsewhere (canvas, undo, MCP).
    seen: Vec<String>,
    /// Row to scroll into view on the next frame.
    scroll_to: Option<String>,
}

impl Default for OutlineState {
    fn default() -> Self {
        Self::new(OutlinePrefs::default())
    }
}

impl OutlineState {
    /// Returns the state of a panel shown or hidden, all frames expanded.
    pub fn new(prefs: OutlinePrefs) -> Self {
        Self {
            visible: prefs.visible,
            width: prefs.width,
            collapsed: HashSet::new(),
            anchor: None,
            rename: None,
            drag: None,
            seen: Vec::new(),
            scroll_to: None,
        }
    }
}

impl OutlineState {
    /// Returns whether the frame `id` shows its children.
    pub fn is_expanded(&self, id: &str) -> bool {
        !self.collapsed.contains(id)
    }

    /// Shows or hides the children of frame `id`.
    pub fn set_expanded(&mut self, id: &str, expanded: bool) {
        if expanded {
            self.collapsed.remove(id);
        } else {
            self.collapsed.insert(id.to_owned());
        }
    }

    /// Returns whether a row's name is being edited.
    pub fn is_renaming(&self) -> bool {
        self.rename.is_some()
    }

    /// Expands the ancestors of a selection made elsewhere and scrolls its
    /// last element into view.
    fn follow_selection(&mut self, t: &Template, selection: &[String]) {
        if selection == self.seen {
            return;
        }
        for id in selection {
            let mut parent = t.location(id).ok().and_then(|l| l.parent);
            while let Some(p) = parent {
                parent = t.location(&p).ok().and_then(|l| l.parent);
                self.collapsed.remove(&p);
            }
        }
        self.scroll_to = selection.last().cloned();
        self.anchor = selection.last().cloned();
    }
}

/// Row of the tree as shown.
#[derive(Debug, Clone)]
struct Row {
    id: String,
    depth: usize,
    /// The element is a frame: a drop on the middle of its row nests.
    frame: bool,
    /// The frame has children, so its row has a caret.
    parent: bool,
    /// The frame shows children below it.
    open: bool,
}

/// Returns the rows of `t` in draw order, without the descendants of
/// collapsed frames.
fn visible_rows(t: &Template, collapsed: &HashSet<String>) -> Vec<Row> {
    let mut hidden: Vec<&str> = Vec::new();
    let mut rows = Vec::new();
    for n in t.walk() {
        let id = n.element.id();
        if n.parent.is_some_and(|p| hidden.contains(&p)) {
            hidden.push(id);
            continue;
        }
        let frame = n.element.node().is_frame();
        let parent = !n.element.children().is_empty();
        let open = parent && !collapsed.contains(id);
        if parent && collapsed.contains(id) {
            hidden.push(id);
        }
        rows.push(Row {
            id: id.to_owned(),
            depth: n.depth,
            frame,
            parent,
            open,
        });
    }
    rows
}

/// Returns the field name of a text whose content is exactly one
/// placeholder, such as `{{ room }}`.
pub fn single_placeholder(content: &str) -> Option<&str> {
    let inner = content
        .trim()
        .strip_prefix("{{")?
        .strip_suffix("}}")?
        .trim();
    is_valid_field_name(inner).then_some(inner)
}

/// Returns the name a row shows: the element's name; else, for a text,
/// its field name if the content is one placeholder, otherwise the first
/// line of its content shortened to [`NAME_CHARS`] characters; else the
/// id.
pub fn display_name(e: &Node) -> String {
    if let Some(name) = e.name.as_deref().filter(|n| !n.is_empty()) {
        return name.to_owned();
    }
    if let ElementKind::Text(text) = &e.kind {
        if let Some(field) = single_placeholder(&text.content) {
            return field.to_owned();
        }
        let line = text.content.lines().next().unwrap_or("").trim();
        if !line.is_empty() {
            return shorten(line, NAME_CHARS);
        }
    }
    e.id.clone()
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

/// Returns the icon of an element: its palette tool's, the rectangle's
/// for an empty frame, and the group icon for a frame with children.
pub fn element_icon(e: &Node) -> &'static str {
    match &e.kind {
        ElementKind::Text(_) => Tool::Text.icon(),
        ElementKind::Barcode(_) => Tool::Barcode.icon(),
        ElementKind::Qr(_) => Tool::Qr.icon(),
        ElementKind::Image(_) => Tool::Image.icon(),
        ElementKind::Frame(_) if e.children().is_empty() => Tool::Rect.icon(),
        ElementKind::Frame(_) => icon::BOUNDING_BOX,
        ElementKind::Line(_) => Tool::Line.icon(),
    }
}

/// Indicator chip after a row's name.
#[derive(Debug, Clone, PartialEq)]
struct Chip {
    text: String,
    /// Accent colours: auto layout.
    accent: bool,
    /// Hover text and accessible description.
    hover: &'static str,
}

fn chips(e: &Node) -> Vec<Chip> {
    let mut out = Vec::new();
    match &e.kind {
        ElementKind::Frame(g) => {
            if let Some(layout) = g.arrangement.layout() {
                let (glyph, hover) = match layout.direction() {
                    LayoutDirection::Horizontal => (icon::ARROW_RIGHT, "Horizontal auto layout"),
                    LayoutDirection::Vertical => (icon::ARROW_DOWN, "Vertical auto layout"),
                };
                out.push(Chip {
                    text: glyph.to_owned(),
                    accent: true,
                    hover,
                });
            }
        }
        ElementKind::Text(t) => {
            if let Some(field) = single_placeholder(&t.content) {
                out.push(Chip {
                    text: format!("{{{{ {field} }}}}"),
                    accent: false,
                    hover: "Shows one field",
                });
            }
        }
        _ => {}
    }
    out
}

fn length_chip(t: &Template) -> Chip {
    match t.media.fixed_length() {
        None => Chip {
            text: format!("{} hug", icon::ARROW_RIGHT),
            accent: false,
            hover: "Length follows the content",
        },
        Some(mm) => Chip {
            text: format!("{} mm", (mm * 10.0).round() / 10.0),
            accent: false,
            hover: "Fixed length",
        },
    }
}

/// Change of the template the panel requests; applied after the rows are
/// laid out, so the rows of this frame stay valid.
#[derive(Debug, Clone, PartialEq)]
enum Request {
    Action(EditAction),
    Rename {
        id: String,
        name: Option<String>,
    },
    Drop {
        ids: Vec<String>,
        target: DropTarget,
    },
}

/// Shows the outline panel's contents.
pub fn show(ui: &mut Ui, state: &mut OutlineState, editor: &mut Editor) {
    theme::section_heading(ui, "Outline");
    state.follow_selection(editor.template(), &editor.selection);
    if state
        .rename
        .as_ref()
        .is_some_and(|r| editor.template().element(&r.id).is_none())
    {
        state.rename = None;
    }
    let rows = visible_rows(editor.template(), &state.collapsed);
    let mut requests = Vec::new();
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let root = root_row(ui, editor);
            let mut rects = Vec::with_capacity(rows.len());
            for i in 0..rows.len() {
                rects.push(element_row(ui, state, editor, &rows, i, &mut requests));
            }
            let height = ui.available_height().max(ROW_HEIGHT);
            let (rest, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
            if response.clicked() || root.clicked() {
                editor.selection.clear();
            }
            drag_update(
                ui,
                state,
                editor,
                &rows,
                &rects,
                root.rect,
                rest,
                &mut requests,
            );
        });
    for request in requests {
        perform(ui.ctx(), editor, request);
    }
    state.seen = editor.selection.clone();
}

fn perform(ctx: &egui::Context, editor: &mut Editor, request: Request) {
    match request {
        Request::Action(action) => actions::perform(ctx, editor, action),
        Request::Rename { id, name } => {
            editor.commit_pending();
            editor.apply(vec![Command::RenameElement { id, name }]);
        }
        Request::Drop { ids, target } => {
            editor.commit_pending();
            match drop_commands(editor.template(), &ids, &target) {
                Ok(commands) => {
                    editor.apply(commands);
                }
                Err(e) => editor.report(e),
            }
        }
    }
}

/// Paints a row's hover or selection background.
fn paint_background(ui: &Ui, rect: Rect, p: &Palette, selected: bool, hovered: bool) {
    let fill = if selected {
        p.accent_weak
    } else if hovered {
        p.hover
    } else {
        return;
    };
    ui.painter()
        .rect_filled(rect.shrink2(vec2(2.0, 1.0)), CornerRadius::same(4), fill);
}

/// Paints `chips` right-aligned before `right`; returns the left edge of
/// the leftmost chip.
fn paint_chips(ui: &Ui, rect: Rect, chips: &[Chip], p: &Palette) -> f32 {
    let mut right = rect.right() - 6.0;
    for chip in chips.iter().rev() {
        let color = if chip.accent { p.accent } else { p.text_weak };
        let galley =
            ui.painter()
                .layout_no_wrap(chip.text.clone(), FontId::proportional(CHIP_FONT), color);
        let size = galley.size() + vec2(10.0, 4.0);
        let chip_rect =
            Rect::from_min_size(pos2(right - size.x, rect.center().y - size.y / 2.0), size);
        let fill = if chip.accent { p.accent_weak } else { p.hover };
        ui.painter()
            .rect_filled(chip_rect, CornerRadius::same(4), fill);
        if !chip.accent {
            ui.painter().rect_stroke(
                chip_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
        }
        ui.painter()
            .galley(chip_rect.center() - galley.size() / 2.0, galley, color);
        let id = ui
            .scope_id()
            .with(("chip", rect.top().to_bits(), right.to_bits()));
        let response = ui.interact(chip_rect, id, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, &chip.text));
        response.on_hover_text(chip.hover);
        right = chip_rect.left() - 4.0;
    }
    right
}

/// Paints `text` from `x` up to `right`, cut with an ellipsis.
fn paint_name(ui: &Ui, rect: Rect, x: f32, right: f32, text: &str, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((right - x).max(0.0));
    let galley = ui.painter().layout_job(job);
    let y = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(x, y), galley, color);
}

fn paint_icon(ui: &Ui, center: Pos2, glyph: &str, color: Color32) {
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(14.0),
        color,
    );
}

/// Shows the root row, which stands for the label and its length mode.
fn root_row(ui: &mut Ui, editor: &Editor) -> Response {
    let p = theme::current(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::TreeItem, true, ROOT_LABEL));
    paint_background(ui, rect, &p, false, response.hovered());
    let x = rect.left() + 4.0 + CARET_WIDTH;
    paint_icon(ui, pos2(x + 8.0, rect.center().y), icon::TAG, p.text_weak);
    let right = paint_chips(ui, rect, &[length_chip(editor.template())], &p);
    paint_name(ui, rect, x + 20.0, right - 4.0, ROOT_LABEL, p.text);
    response
}

/// Shows row `i` of `rows`; returns its rect.
fn element_row(
    ui: &mut Ui,
    state: &mut OutlineState,
    editor: &mut Editor,
    rows: &[Row],
    i: usize,
    requests: &mut Vec<Request>,
) -> Rect {
    let row = &rows[i];
    let p = theme::current(ui);
    let Some(e) = editor.template().node(&row.id).cloned() else {
        return Rect::NOTHING;
    };
    let name = display_name(&e);
    let selected = editor.is_selected(&row.id);
    let id = ui.scope_id().with(("outline-row", &row.id));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let response = ui.interact(rect, id, Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::selected(egui::Role::TreeItem, true, selected, &name));
    if state.scroll_to.as_deref() == Some(row.id.as_str()) {
        response.scroll_to_me(None);
        state.scroll_to = None;
    }
    let dragging = state.drag.is_some();
    paint_background(ui, rect, &p, selected, response.hovered() && !dragging);

    let mut x = rect.left() + 4.0 + row.depth as f32 * INDENT;
    if row.parent {
        let caret_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(CARET_WIDTH, ROW_HEIGHT));
        let caret = ui.interact(caret_rect, id.with("caret"), Sense::click());
        let expanded = state.is_expanded(&row.id);
        let verb = if expanded { "Collapse" } else { "Expand" };
        caret.widget_info(|| {
            WidgetInfo::labeled(egui::Role::Button, true, format!("{verb} {name}"))
        });
        let glyph = if expanded {
            icon::CARET_DOWN
        } else {
            icon::CARET_RIGHT
        };
        let color = if caret.hovered() { p.text } else { p.text_weak };
        ui.painter().text(
            caret_rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(10.0),
            color,
        );
        if caret.clicked() {
            state.set_expanded(&row.id, !expanded);
        }
    }
    x += CARET_WIDTH;
    let icon_color = if selected { p.accent } else { p.text_weak };
    paint_icon(
        ui,
        pos2(x + 8.0, rect.center().y),
        element_icon(&e),
        icon_color,
    );
    x += 20.0;
    let right = paint_chips(ui, rect, &chips(&e), &p) - 4.0;

    if state.rename.as_ref().is_some_and(|r| r.id == row.id) {
        rename_field(
            ui,
            state,
            &e,
            Rect::from_x_y_ranges(x - 3.0..=right, rect.y_range()),
            requests,
        );
    } else {
        paint_name(ui, rect, x, right, &name, p.text);
    }

    if response.clicked() {
        let m = ui.input(|i| i.modifiers);
        click_row(state, editor, rows, &row.id, m);
    }
    if response.secondary_clicked() && !selected {
        editor.select(&row.id, false);
        state.anchor = Some(row.id.clone());
    }
    if response.double_clicked() {
        start_rename(state, &e);
    }
    if response.drag_started() {
        let ids = if editor.is_selected(&row.id) {
            outermost(editor.template(), &editor.selection)
        } else {
            editor.select(&row.id, false);
            state.anchor = Some(row.id.clone());
            vec![row.id.clone()]
        };
        state.drag = Some(Drag { ids, target: None });
    }
    response.context_menu(|ui| row_menu(ui, state, editor, &e, requests));
    rect
}

fn start_rename(state: &mut OutlineState, e: &Node) {
    state.rename = Some(Rename {
        id: e.id.clone(),
        text: display_name(e),
        focused: false,
    });
}

/// Shows the inline name field: Enter or a click elsewhere commits, Esc
/// cancels, an empty name clears the element's name.
fn rename_field(
    ui: &mut Ui,
    state: &mut OutlineState,
    e: &Node,
    rect: Rect,
    requests: &mut Vec<Request>,
) {
    let Some(rename) = state.rename.as_mut() else {
        return;
    };
    let field = TextEdit::singleline(&mut rename.text)
        .id(ui.scope_id().with(("outline-rename", &e.id)))
        .margin(vec2(3.0, 2.0));
    let response = ui.put(rect.shrink2(vec2(0.0, 1.0)), field);
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_label("Element name"));
    if !rename.focused {
        response.request_focus();
        rename.focused = true;
        return;
    }
    // The canvas would also read the key and clear the selection.
    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        state.rename = None;
        return;
    }
    if response.lost_focus() {
        let text = rename.text.trim();
        let name = (!text.is_empty()).then(|| text.to_owned());
        // An unnamed element shows its default name; keeping that text
        // keeps it unnamed.
        let unchanged = name == e.name || (e.name.is_none() && text == display_name(e));
        if !unchanged {
            requests.push(Request::Rename {
                id: e.id.clone(),
                name,
            });
        }
        state.rename = None;
    }
}

/// Updates the selection for a click on row `id`: Ctrl/Cmd toggles,
/// Shift selects the visible rows from the anchor to `id`.
fn click_row(state: &mut OutlineState, editor: &mut Editor, rows: &[Row], id: &str, m: Modifiers) {
    if m.shift
        && let Some(anchor) = state.anchor.as_deref()
        && let Some(a) = rows.iter().position(|r| r.id == anchor)
        && let Some(b) = rows.iter().position(|r| r.id == id)
    {
        let range: Vec<String> = if a <= b {
            rows[a..=b].iter().map(|r| r.id.clone()).collect()
        } else {
            rows[b..=a].iter().rev().map(|r| r.id.clone()).collect()
        };
        editor.selection = range;
        return;
    }
    editor.select(id, m.command);
    state.anchor = Some(id.to_owned());
}

fn row_menu(
    ui: &mut Ui,
    state: &mut OutlineState,
    editor: &Editor,
    e: &Node,
    requests: &mut Vec<Request>,
) {
    ui.set_min_width(200.0);
    for action in [
        EditAction::Group,
        EditAction::Ungroup,
        EditAction::AutoLayout,
    ] {
        if actions::menu_entry(ui, editor, action) {
            requests.push(Request::Action(action));
        }
    }
    ui.separator();
    if ui
        .add(
            egui::Button::new(format!("{}  Rename", icon::PENCIL_SIMPLE))
                .shortcut_text("Double-click"),
        )
        .clicked()
    {
        start_rename(state, e);
        ui.close();
    }
    if actions::menu_entry(ui, editor, EditAction::Delete) {
        requests.push(Request::Action(EditAction::Delete));
    }
}

/// Tracks a row drag: finds the drop target under the pointer, paints its
/// indicator and requests the move on release.
#[allow(clippy::too_many_arguments)]
fn drag_update(
    ui: &Ui,
    state: &mut OutlineState,
    editor: &Editor,
    rows: &[Row],
    rects: &[Rect],
    root: Rect,
    rest: Rect,
    requests: &mut Vec<Request>,
) {
    let Some(drag) = state.drag.as_mut() else {
        return;
    };
    let t = editor.template();
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
        drag.target = ui
            .clip_rect()
            .contains(pos)
            .then(|| target_at(pos, rows, rects, root, rest))
            .flatten()
            .filter(|target| refusal(t, &drag.ids, target).is_none());
    }
    let p = theme::current(ui);
    let indent = |id: &str| {
        let depth = rows.iter().find(|r| r.id == id).map_or(0, |r| r.depth);
        4.0 + depth as f32 * INDENT + CARET_WIDTH
    };
    let rect_of = |id: &str| {
        rows.iter()
            .position(|r| r.id == id)
            .map(|i| rects[i])
            .unwrap_or(Rect::NOTHING)
    };
    let line = |rect: Rect, y: f32, x: f32| {
        let from = pos2(rect.left() + x, y);
        ui.painter().line_segment(
            [from, pos2(rect.right() - 4.0, y)],
            Stroke::new(2.0, p.accent),
        );
        ui.painter()
            .circle_stroke(from, 3.0, Stroke::new(1.5, p.accent));
    };
    match &drag.target {
        Some(DropTarget::Before(id)) => {
            let r = rect_of(id);
            line(r, r.top(), indent(id));
        }
        Some(DropTarget::After(id)) => {
            let r = rect_of(id);
            line(r, r.bottom(), indent(id));
        }
        Some(DropTarget::Into(parent)) => {
            let r = parent.as_deref().map_or(root, rect_of);
            ui.painter().rect(
                r.shrink2(vec2(2.0, 1.0)),
                CornerRadius::same(4),
                p.accent_weak,
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        None => {}
    }
    if !ui.input(|i| i.pointer.primary_down()) {
        let drag = state.drag.take().expect("drag checked above");
        if let Some(target) = drag.target {
            requests.push(Request::Drop {
                ids: drag.ids,
                target,
            });
        }
    }
}

/// Returns the drop target at `pos`: the upper or lower quarter of a row
/// (half for other kinds) inserts before or after it, the middle of a
/// frame row, empty or not, appends into the frame, and the root row and
/// the space below the rows append to the top level. The lower quarter of
/// an open frame inserts before its first child, where the indicator line
/// shows.
fn target_at(
    pos: Pos2,
    rows: &[Row],
    rects: &[Rect],
    root: Rect,
    rest: Rect,
) -> Option<DropTarget> {
    if root.contains(pos) || rest.contains(pos) {
        return Some(DropTarget::Into(None));
    }
    let i = rects.iter().position(|r| r.y_range().contains(pos.y))?;
    let row = &rows[i];
    let f = (pos.y - rects[i].top()) / rects[i].height();
    let edge = if row.frame { 0.25 } else { 0.5 };
    Some(if f < edge {
        DropTarget::Before(row.id.clone())
    } else if f <= 1.0 - edge {
        DropTarget::Into(Some(row.id.clone()))
    } else if row.open {
        DropTarget::Before(rows[i + 1].id.clone())
    } else {
        DropTarget::After(row.id.clone())
    })
}

/// Returns whether `id` is `root` or lies inside it.
fn within(t: &Template, id: &str, root: &str) -> bool {
    let mut current = Some(id.to_owned());
    while let Some(c) = current {
        if c == root {
            return true;
        }
        current = t.location(&c).ok().and_then(|l| l.parent);
    }
    false
}

/// Returns the parent `target` places elements in: `None` for an unknown
/// anchor, `Some(None)` for the top level.
fn target_parent(t: &Template, target: &DropTarget) -> Option<Option<String>> {
    match target {
        DropTarget::Before(a) | DropTarget::After(a) => t.location(a).ok().map(|l| l.parent),
        DropTarget::Into(p) => Some(p.clone()),
    }
}

/// Returns why the elements `ids` cannot drop on `target`.
pub fn refusal(t: &Template, ids: &[String], target: &DropTarget) -> Option<String> {
    let Some(parent) = target_parent(t, target) else {
        return Some("[outline error]: Unknown drop target".to_owned());
    };
    let p = parent.as_deref()?;
    if !t.node(p).is_some_and(Node::is_frame) {
        return Some(format!(
            "[outline error]: Cannot drop into `{p}`, not a frame"
        ));
    }
    ids.iter()
        .any(|id| within(t, p, id))
        .then(|| INTO_ITSELF.to_owned())
}

/// Returns the commands that move the elements `ids` (the outermost of
/// them, in draw order) to `target`, keeping their order: `reorder_element`
/// within their parent, `move_to_parent` into another, which keeps their
/// position on the label. Moves that change nothing are left out.
///
/// `move_to_parent` leaves out the position and size: the model keeps the
/// place on the label of a stored free chain, and the workspace fills in
/// what only the layout knows.
pub fn drop_commands(
    t: &Template,
    ids: &[String],
    target: &DropTarget,
) -> Result<Vec<Command>, String> {
    if let Some(reason) = refusal(t, ids, target) {
        return Err(reason);
    }
    let moving = outermost(t, ids);
    let parent = target_parent(t, target).flatten();
    let siblings: Vec<&str> = t
        .children(parent.as_deref())
        .map_err(|e| e.to_string())?
        .iter()
        .map(|e| e.id())
        .collect();
    let staying: Vec<&str> = siblings
        .iter()
        .copied()
        .filter(|s| !moving.iter().any(|m| m == s))
        .collect();
    // Number of staying siblings below the insertion point.
    let k = match target {
        DropTarget::Before(a) | DropTarget::After(a) => {
            let at = siblings
                .iter()
                .position(|s| s == a)
                .unwrap_or(siblings.len());
            let end = if matches!(target, DropTarget::After(_)) {
                (at + 1).min(siblings.len())
            } else {
                at
            };
            siblings[..end]
                .iter()
                .filter(|s| staying.contains(s))
                .count()
        }
        DropTarget::Into(_) => staying.len(),
    };
    let next: Option<String> = staying.get(k).map(|s| (*s).to_owned());
    // The first element goes below the next staying sibling, each further
    // one directly above the one placed before it. A scratch copy keeps
    // the indices of later moves right.
    let mut scratch = t.clone();
    let mut commands = Vec::new();
    let mut previous: Option<&str> = None;
    for m in &moving {
        let list: Vec<String> = scratch
            .children(parent.as_deref())
            .map_err(|e| e.to_string())?
            .iter()
            .map(|e| e.id().to_owned())
            .filter(|s| s != m)
            .collect();
        let find = |id: &str| list.iter().position(|s| s == id);
        let index = match (previous, &next) {
            (Some(prev), _) => find(prev).map_or(list.len(), |i| i + 1),
            (None, Some(n)) => find(n).unwrap_or(list.len()),
            (None, None) => list.len(),
        };
        let from = scratch.location(m).map_err(|e| e.to_string())?;
        previous = Some(m);
        if from.parent == parent {
            if from.index == index {
                continue;
            }
            let command = Command::ReorderElement {
                id: m.clone(),
                position: ZPosition::Index(index),
            };
            command.apply(&mut scratch).map_err(|e| e.to_string())?;
            commands.push(command);
            continue;
        }
        let command = Command::MoveToParent {
            id: m.clone(),
            parent: parent.clone(),
            index: Some(index),
            position: None,
            size: None,
        };
        // The scratch copy only tracks sibling order; where the model
        // cannot place the element, a stand-in placement does.
        if command.clone().apply(&mut scratch).is_err() {
            let size = scratch
                .element(m)
                .map(|e| {
                    e.size().map(|r| match r {
                        SizeRule::Fill(_) => SizeRule::Fixed(0.0),
                        r => r,
                    })
                })
                .unwrap_or_else(|| Size::both(SizeRule::Fixed(0.0)));
            let free = !scratch
                .children(parent.as_deref())
                .map_err(|e| e.to_string())?
                .is_auto();
            Command::MoveToParent {
                id: m.clone(),
                parent: parent.clone(),
                index: Some(index),
                position: free.then(Point::default),
                size: Some(size),
            }
            .apply(&mut scratch)
            .map_err(|e| e.to_string())?;
        }
        commands.push(command);
    }
    Ok(commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tree::{group, rect};
    use stripsmith_model::{Elements, FreeChild};

    /// Top level `a`, `g` (holding `c`, `d`), `b`.
    fn template() -> Template {
        let mut t = crate::test_tree::template(12.0);
        let g = group(
            "g",
            [10.0, 1.0, 5.0, 5.0],
            vec![
                rect("c", [0.0, 0.0, 1.0, 1.0]),
                rect("d", [2.0, 0.0, 1.0, 1.0]),
            ],
        );
        t.elements = vec![
            rect("a", [0.0, 0.0, 1.0, 1.0]),
            g,
            rect("b", [20.0, 0.0, 1.0, 1.0]),
        ];
        t
    }

    fn ids(list: &[FreeChild]) -> Vec<&str> {
        list.iter().map(|e| e.node.id.as_str()).collect()
    }

    fn child_ids(list: Elements<'_>) -> Vec<&str> {
        list.iter().map(|e| e.id()).collect()
    }

    fn drop(t: &mut Template, moving: &[&str], target: DropTarget) -> usize {
        let moving: Vec<String> = moving.iter().map(|s| (*s).to_owned()).collect();
        let commands = drop_commands(t, &moving, &target).unwrap();
        let n = commands.len();
        for c in commands {
            c.apply(t).unwrap();
        }
        n
    }

    #[test]
    fn reorders_within_parent() {
        let mut t = template();
        drop(&mut t, &["a"], DropTarget::After("b".into()));
        assert_eq!(ids(&t.elements), ["g", "b", "a"]);
        drop(&mut t, &["a", "g"], DropTarget::Before("b".into()));
        assert_eq!(ids(&t.elements), ["g", "a", "b"]);
        // Dropping in place changes nothing.
        assert_eq!(drop(&mut t, &["a"], DropTarget::After("g".into())), 0);
    }

    #[test]
    fn reparents_and_keeps_position() {
        let mut t = template();
        drop(&mut t, &["b", "a"], DropTarget::Into(Some("g".into())));
        assert_eq!(ids(&t.elements), ["g"]);
        assert_eq!(
            child_ids(t.elements[0].node.children()),
            ["c", "d", "a", "b"]
        );
        assert_eq!(t.absolute_position("b").unwrap().x, 20.0);
        drop(&mut t, &["c"], DropTarget::Into(None));
        assert_eq!(ids(&t.elements), ["g", "c"]);
        drop(&mut t, &["d"], DropTarget::Before("g".into()));
        assert_eq!(ids(&t.elements), ["d", "g", "c"]);
        assert_eq!(t.absolute_position("d").unwrap().x, 12.0);
    }

    /// Any frame row nests a drop on its middle, an empty one too; only
    /// frames with children get a caret and the group icon.
    #[test]
    fn empty_frames_take_drops() {
        let mut t = template();
        let rows = visible_rows(&t, &HashSet::new());
        let (a, g) = (&rows[0], &rows[1]);
        assert!(a.frame && !a.parent && !a.open);
        assert!(g.frame && g.parent && g.open);
        assert_eq!(element_icon(&t.elements[0].node), Tool::Rect.icon());
        assert_eq!(element_icon(&t.elements[1].node), icon::BOUNDING_BOX);

        let rects: Vec<Rect> = (0..rows.len())
            .map(|i| Rect::from_min_size(pos2(0.0, 20.0 * i as f32), vec2(100.0, 20.0)))
            .collect();
        let nowhere = Rect::NOTHING;
        let middle = pos2(50.0, 10.0);
        assert_eq!(
            target_at(middle, &rows, &rects, nowhere, nowhere),
            Some(DropTarget::Into(Some("a".into())))
        );
        assert!(refusal(&t, &["b".to_owned()], &DropTarget::Into(Some("a".into()))).is_none());
        drop(&mut t, &["b"], DropTarget::Into(Some("a".into())));
        assert_eq!(child_ids(t.elements[0].node.children()), ["b"]);
    }

    #[test]
    fn refuses_group_into_itself() {
        let t = template();
        let g = vec!["g".to_owned()];
        assert_eq!(
            drop_commands(&t, &g, &DropTarget::Into(Some("g".into()))),
            Err(INTO_ITSELF.to_owned())
        );
        assert!(refusal(&t, &g, &DropTarget::After("c".into())).is_some());
        assert!(refusal(&t, &g, &DropTarget::After("b".into())).is_none());
    }

    #[test]
    fn names_and_chips() {
        let mut e = Node::new(
            "text-1",
            ElementKind::Text(stripsmith_model::TextProps {
                content: " {{ room }} ".into(),
                ..Default::default()
            }),
        );
        assert_eq!(display_name(&e), "room");
        assert_eq!(chips(&e)[0].text, "{{ room }}");
        if let ElementKind::Text(t) = &mut e.kind {
            t.content = "A rather long first line of text\nsecond".into();
        }
        assert_eq!(display_name(&e), "A rather long first lin…");
        assert!(chips(&e).is_empty());
        e.name = Some("Title".into());
        assert_eq!(display_name(&e), "Title");
        assert_eq!(single_placeholder("{{ a }} {{ b }}"), None);
    }
}
