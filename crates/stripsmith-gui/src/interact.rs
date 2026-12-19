//! Pointer and keyboard interaction of the canvas: click selection, rubber
//! band, move and resize with snapping, element creation by palette tools,
//! the context menu and the edit shortcuts.
//!
//! Click selection goes down the element tree one level per click
//! ([`click_target`]): the first click on nested content selects the
//! top-level frame, the next the frame's child under the pointer, and
//! clicks on the content of a selected element's siblings select those
//! siblings. A double-click goes one level down ([`double_click_target`]);
//! on a text it already selected it opens the text field
//! ([`crate::canvas_text`]), as Enter does with one text selected.
//! Shift adds to or removes from the selection by the same rule; Ctrl (Cmd
//! on macOS) selects the deepest element under the pointer. Alt keeps its
//! meaning in drags (no snapping, creation from the centre).

use eframe::egui::{self, CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, Rect, Ui, pos2};
use stripsmith_model::{Bounds, Command, LineDirection, SizeRule, floor_mm};

use crate::actions::{self, EditAction};
use crate::canvas_text;
use crate::clipboard;
use crate::field_drag;
use crate::live;
use crate::mapping::Mapping;
use crate::resolved::is_placed_by_layout;
use crate::snap::{self, Guides, Targets};
use crate::state::{Editor, click_target, double_click_target, outermost, path_to, round_mm};
use crate::tools::{self, Tool};

/// Smallest bounds edge a resize drag produces, mm.
pub const MIN_BOUNDS_MM: f64 = 0.5;
/// Pointer distance at which a handle reacts, points.
const HANDLE_HIT: f32 = 7.0;
/// Pointer distance outside the bounds that still hits it, points; thin
/// lines would otherwise be hard to pick.
const BOUNDS_HIT: f32 = 3.0;

/// Which bounds edges a resize handle moves: -1 the left/top edge, 1 the
/// right/bottom edge, 0 neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle {
    pub hx: i8,
    pub hy: i8,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle { hx: -1, hy: -1 },
        Handle { hx: 0, hy: -1 },
        Handle { hx: 1, hy: -1 },
        Handle { hx: 1, hy: 0 },
        Handle { hx: 1, hy: 1 },
        Handle { hx: 0, hy: 1 },
        Handle { hx: -1, hy: 1 },
        Handle { hx: -1, hy: 0 },
    ];

    pub fn pos(self, r: Rect) -> Pos2 {
        let f = |h: i8| (f32::from(h) + 1.0) / 2.0;
        pos2(
            egui::lerp(r.min.x..=r.max.x, f(self.hx)),
            egui::lerp(r.min.y..=r.max.y, f(self.hy)),
        )
    }

    fn cursor(self) -> CursorIcon {
        match (self.hx, self.hy) {
            (0, _) => CursorIcon::ResizeVertical,
            (_, 0) => CursorIcon::ResizeHorizontal,
            (a, b) if a == b => CursorIcon::ResizeNwSe,
            _ => CursorIcon::ResizeNeSw,
        }
    }

    /// Returns `bounds` with the handle's edges moved by a delta in mm.
    pub fn resize(self, bounds: &Bounds, dx: f64, dy: f64) -> Bounds {
        let mut f = *bounds;
        match self.hx {
            -1 => f = set_left(&f, bounds.x + dx),
            1 => f.width = round_mm((bounds.width + dx).max(MIN_BOUNDS_MM)),
            _ => {}
        }
        match self.hy {
            -1 => f = set_top(&f, bounds.y + dy),
            1 => f.height = round_mm((bounds.height + dy).max(MIN_BOUNDS_MM)),
            _ => {}
        }
        f
    }
}

/// Moves the left edge to `x`, keeping the right edge.
fn set_left(f: &Bounds, x: f64) -> Bounds {
    let x = round_mm(x.min(f.right() - MIN_BOUNDS_MM));
    Bounds {
        width: round_mm(f.right() - x),
        x,
        ..*f
    }
}

/// Moves the top edge to `y`, keeping the bottom edge.
fn set_top(f: &Bounds, y: f64) -> Bounds {
    let y = round_mm(y.min(f.bottom() - MIN_BOUNDS_MM));
    Bounds {
        height: round_mm(f.bottom() - y),
        y,
        ..*f
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragKind {
    Move,
    Resize(Handle),
    Pan,
    /// Draws the bounds of a new element.
    Create(Tool),
    /// Rubber-band selection.
    Marquee,
    /// Press on an element an auto-layout parent places; it does not
    /// move. `Drag::original` holds the element.
    Blocked,
}

/// Pointer drag in progress. Bounds change in the model only on release,
/// as one undo step.
#[derive(Debug, Clone, PartialEq)]
pub struct Drag {
    pub kind: DragKind,
    pub start: Pos2,
    pub pointer: Pos2,
    /// Start point in mm, snapped (creation drags).
    pub start_mm: (f64, f64),
    /// Bounds at drag start.
    pub original: Vec<(String, Bounds)>,
    /// Bounds the drag would produce now.
    pub current: Vec<(String, Bounds)>,
    /// Bounds and line direction a creation drag would produce now.
    pub create: Option<(Bounds, LineDirection)>,
    /// Snap guides of the current pointer position, mm.
    pub guides: Guides,
    /// Selection before a rubber-band drag; Shift adds to it.
    pub base_selection: Vec<String>,
}

impl Drag {
    fn new(kind: DragKind, start: Pos2) -> Self {
        Self {
            kind,
            start,
            pointer: start,
            start_mm: (0.0, 0.0),
            original: Vec::new(),
            current: Vec::new(),
            create: None,
            guides: Guides::default(),
            base_selection: Vec::new(),
        }
    }

    /// Returns the screen rectangle of a rubber-band drag.
    pub fn marquee_rect(&self) -> Rect {
        Rect::from_two_pos(self.start, self.pointer)
    }
}

/// Returns the topmost element under `pos`, nested elements included, at
/// the bounds the preview shows.
pub fn element_at(mapping: &Mapping, editor: &Editor, pos: Pos2) -> Option<String> {
    let ids: Vec<&str> = editor.template().walk().map(|n| n.element.id()).collect();
    ids.into_iter()
        .rev()
        .find(|id| {
            editor
                .bounds(id)
                .is_some_and(|b| mapping.bounds_rect(&b).expand(BOUNDS_HIT).contains(pos))
        })
        .map(str::to_owned)
}

/// Returns the element a press on `id` drags: `id` when selected, else
/// the nearest selected frame around it, else `id`. Dragging inside a
/// selected frame moves the frame.
fn drag_target(editor: &Editor, id: &str) -> String {
    if editor.is_selected(id) {
        return id.to_owned();
    }
    let t = editor.template();
    let mut current = id.to_owned();
    while let Some(parent) = t.location(&current).ok().and_then(|l| l.parent) {
        if editor.is_selected(&parent) {
            return parent;
        }
        current = parent;
    }
    id.to_owned()
}

/// Returns the selected element under `pos` that a drag would not move
/// because an auto-layout parent places it.
pub fn blocked_at(mapping: &Mapping, editor: &Editor, pos: Pos2) -> Option<String> {
    let id = drag_target(editor, &element_at(mapping, editor, pos)?);
    (editor.is_selected(&id) && is_placed_by_layout(editor.template(), &id)).then_some(id)
}

/// Returns the resize handle under `pos`; handles exist with exactly one
/// selected element.
fn handle_at(mapping: &Mapping, editor: &Editor, pos: Pos2) -> Option<(String, Handle)> {
    let [id] = editor.selection.as_slice() else {
        return None;
    };
    let bounds = editor.bounds(id)?;
    let r = mapping.bounds_rect(&bounds);
    Handle::ALL
        .into_iter()
        .find(|h| h.pos(r).distance(pos) <= HANDLE_HIT)
        .map(|h| (id.clone(), h))
}

/// Rounds to 0.1 mm, the inspector's display step.
fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Returns the printable height as reported to the user, rounded down to
/// 0.01 mm: bounds snapped to it and rounded to 0.01 mm stay inside the
/// pins or margins.
fn printable_height(mapping: &Mapping) -> f64 {
    floor_mm(f64::from(mapping.layout.printable_px) / mapping.layout.px_per_mm)
}

fn snap_targets(mapping: &Mapping, editor: &Editor, exclude: &[String]) -> Targets {
    snap::targets(
        editor.template(),
        printable_height(mapping),
        exclude,
        |id| editor.bounds(id),
    )
}

/// Handles pointer input on the canvas response.
pub fn pointer(ui: &Ui, response: &egui::Response, mapping: &Mapping, editor: &mut Editor) {
    let (shift, alt, deep, space, escape, press_origin, any_down) = ui.input(|i| {
        (
            i.modifiers.shift,
            i.modifiers.alt,
            i.modifiers.command,
            i.key_down(Key::Space),
            i.key_pressed(Key::Escape),
            i.pointer.press_origin(),
            i.pointer.any_down(),
        )
    });
    let space = space && !ui.ctx().egui_wants_keyboard_input();

    // Pointer use on the canvas is a click outside the text field.
    if response.drag_started() || response.clicked() || response.secondary_clicked() {
        canvas_text::commit(editor);
    }

    if response.drag_started_by(PointerButton::Middle)
        || (response.drag_started_by(PointerButton::Primary) && space)
    {
        let drag = Drag::new(DragKind::Pan, press_origin.unwrap_or_default());
        editor.canvas.start_drag(drag);
    } else if response.drag_started_by(PointerButton::Primary) {
        let origin = press_origin
            .or_else(|| response.interact_pointer_pos())
            .unwrap_or_default();
        let drag = start_drag(mapping, editor, origin, shift, alt, deep);
        editor.canvas.start_drag(drag);
    }

    if let Some(mut drag) = editor.canvas.take_drag() {
        if escape {
            if drag.kind == DragKind::Marquee {
                editor.selection = drag.base_selection;
            }
            editor.live.discard();
            return;
        }
        if response.dragged() {
            if drag.kind == DragKind::Pan {
                editor.view.pan += response.drag_delta();
            } else if let Some(pos) = response.interact_pointer_pos() {
                drag.pointer = pos;
                update_drag(ui.ctx(), &mut drag, mapping, editor, shift, alt);
            }
        }
        if response.drag_stopped() {
            finish_drag(drag, mapping, editor);
        } else {
            editor.canvas.start_drag(drag);
        }
    }

    if response.clicked_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        if editor.tool == Tool::Select {
            let pass = ui.ctx().cumulative_pass_nr();
            let base = editor.canvas.click_base.take();
            match element_at(mapping, editor, pos) {
                Some(hit) if response.double_clicked() && !shift && !deep => {
                    // The double-click's first click changed the selection
                    // in an earlier pass; its base is the selection before.
                    let base = match base {
                        Some((p, b)) if p < pass => b,
                        _ => editor.selection.clone(),
                    };
                    let t = editor.template();
                    let target = double_click_target(t, &base, &hit);
                    let edit = opens_text_field(t, &base, &target);
                    editor.select(&target, false);
                    if edit {
                        canvas_text::open(ui.ctx(), editor, &target);
                    }
                }
                Some(hit) => {
                    editor.canvas.click_base = Some((pass, editor.selection.clone()));
                    editor.click_select(&hit, shift, deep);
                }
                None if !shift => editor.selection.clear(),
                None => {}
            }
        } else {
            create_at(mapping, editor, pos, alt);
        }
    }

    if response.secondary_clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        editor.tool = Tool::Select;
        match element_at(mapping, editor, pos) {
            // The menu acts on the selection when the pointer is on it.
            Some(hit) if on_selection(editor, &hit) => {}
            Some(hit) => editor.click_select(&hit, false, deep),
            None => editor.selection.clear(),
        }
    }
    let mut chosen = None;
    response.context_menu(|ui| chosen = actions::context_menu(ui, editor));
    if let Some(action) = chosen {
        actions::perform(ui.ctx(), editor, action);
    }

    editor.canvas.hover_target = response
        .hover_pos()
        .filter(|_| {
            editor.tool == Tool::Select && editor.canvas.drag().is_none() && !any_down && !space
        })
        .and_then(|pos| element_at(mapping, editor, pos))
        .map(|hit| {
            if deep {
                hit
            } else {
                click_target(editor.template(), &editor.selection, &hit)
            }
        })
        .filter(|id| !editor.is_selected(id));

    cursor_feedback(ui, response, mapping, editor, space);
}

/// Returns whether a double-click that selects `target`, from the
/// selection `base` before its first click, opens the text field: on a
/// text that was selected already, or on a top-level text the first
/// click selected. A double-click that enters a frame only selects.
fn opens_text_field(t: &stripsmith_model::Template, base: &[String], target: &str) -> bool {
    let top_level = t.location(target).is_ok_and(|l| l.parent.is_none());
    canvas_text::is_text(t, target) && (top_level || base.iter().any(|s| s == target))
}

/// Returns whether `hit` or one of its frames is selected.
fn on_selection(editor: &Editor, hit: &str) -> bool {
    path_to(editor.template(), hit)
        .iter()
        .any(|id| editor.is_selected(id))
}

fn cursor_feedback(
    ui: &Ui,
    response: &egui::Response,
    mapping: &Mapping,
    editor: &Editor,
    space: bool,
) {
    let Some(pos) = response.hover_pos() else {
        return;
    };
    let icon = match editor.canvas.drag().map(|d| d.kind) {
        Some(DragKind::Pan) => Some(CursorIcon::Grabbing),
        Some(DragKind::Resize(h)) => Some(h.cursor()),
        Some(DragKind::Move) => Some(CursorIcon::Move),
        Some(DragKind::Create(_) | DragKind::Marquee) => Some(CursorIcon::Crosshair),
        Some(DragKind::Blocked) => Some(CursorIcon::NotAllowed),
        None if space => Some(CursorIcon::Grab),
        None if editor.tool != Tool::Select => Some(CursorIcon::Crosshair),
        None => handle_at(mapping, editor, pos)
            .map(|(_, h)| h.cursor())
            .or_else(|| {
                let id = drag_target(editor, &element_at(mapping, editor, pos)?);
                editor.is_selected(&id).then(|| {
                    if is_placed_by_layout(editor.template(), &id) {
                        CursorIcon::NotAllowed
                    } else {
                        CursorIcon::Move
                    }
                })
            }),
    };
    if let Some(icon) = icon {
        ui.ctx().set_cursor_icon(icon);
    }
}

/// Returns the bounds in label coordinates of the elements of `ids` a move
/// drags: not those whose frame is among them, since they move with it,
/// nor those an auto-layout parent places.
fn bounds_of(editor: &Editor, ids: &[String]) -> Vec<(String, Bounds)> {
    let t = editor.template();
    outermost(t, ids)
        .into_iter()
        .filter(|id| !is_placed_by_layout(t, id))
        .filter_map(|id| editor.bounds(&id).map(|f| (id, f)))
        .collect()
}

/// Returns the commands that apply a move or resize drag as it stands:
/// the size rules, then the stored position. A resize fixes each axis the
/// handle resizes at the new size; the other axes keep their rules. Live
/// rendering and the release apply the same commands.
fn drag_commands(editor: &Editor, drag: &Drag) -> Vec<Command> {
    let t = editor.template();
    let (resize_w, resize_h) = match drag.kind {
        DragKind::Resize(h) => (h.hx != 0, h.hy != 0),
        _ => (false, false),
    };
    let mut out = Vec::new();
    for ((id, now), (_, before)) in drag.current.iter().zip(&drag.original) {
        let Some(e) = t.element(id) else {
            continue;
        };
        if now == before {
            continue;
        }
        let mut size = e.size();
        if resize_w {
            size.width = SizeRule::Fixed(now.width);
        }
        if resize_h {
            size.height = SizeRule::Fixed(now.height);
        }
        if size != e.size() {
            out.push(Command::SetSize {
                id: id.clone(),
                size,
            });
        }
        // An auto-layout parent places the element: only free children
        // store a position.
        if let Some(stored) = e.position() {
            let position = editor.stored_position(id, now.position());
            if position != stored {
                out.push(Command::SetPosition {
                    id: id.clone(),
                    position,
                });
            }
        }
    }
    out
}

fn start_drag(
    mapping: &Mapping,
    editor: &mut Editor,
    origin: Pos2,
    shift: bool,
    alt: bool,
    deep: bool,
) -> Drag {
    if editor.tool != Tool::Select {
        let mut drag = Drag::new(DragKind::Create(editor.tool), origin);
        let (x, y) = mapping.to_mm(origin);
        let (x, y) = (tenth(x), tenth(y));
        drag.start_mm = if alt {
            (x, y)
        } else {
            let targets = snap_targets(mapping, editor, &[]);
            let threshold = mapping.to_mm_len(snap::SNAP_POINTS);
            let ((sx, sy), _) = snap::snap_point(Some(x), Some(y), &targets, threshold);
            (sx.unwrap_or(x), sy.unwrap_or(y))
        };
        return drag;
    }
    if let Some((id, handle)) = handle_at(mapping, editor, origin) {
        let mut drag = Drag::new(DragKind::Resize(handle), origin);
        drag.original = editor.bounds(&id).map(|f| (id, f)).into_iter().collect();
        drag.current = drag.original.clone();
        return drag;
    }
    match element_at(mapping, editor, origin) {
        Some(hit) => {
            // A press on selected content drags the selected element
            // around it; elsewhere it drags what a click would select.
            let id = if deep {
                hit
            } else if on_selection(editor, &hit) {
                drag_target(editor, &hit)
            } else {
                click_target(editor.template(), &editor.selection, &hit)
            };
            if !editor.is_selected(&id) {
                editor.select(&id, shift);
            }
            if is_placed_by_layout(editor.template(), &id) {
                let mut drag = Drag::new(DragKind::Blocked, origin);
                drag.original = editor.bounds(&id).map(|f| (id, f)).into_iter().collect();
                return drag;
            }
            let mut drag = Drag::new(DragKind::Move, origin);
            drag.original = bounds_of(editor, &editor.selection.clone());
            drag.current = drag.original.clone();
            drag
        }
        None => {
            let mut drag = Drag::new(DragKind::Marquee, origin);
            if shift {
                drag.base_selection = editor.selection.clone();
            } else {
                editor.selection.clear();
            }
            drag
        }
    }
}

fn update_drag(
    ctx: &egui::Context,
    drag: &mut Drag,
    mapping: &Mapping,
    editor: &mut Editor,
    shift: bool,
    alt: bool,
) {
    let threshold = mapping.to_mm_len(snap::SNAP_POINTS);
    let d = drag.pointer - drag.start;
    let (dx, dy) = (tenth(mapping.to_mm_len(d.x)), tenth(mapping.to_mm_len(d.y)));
    let exclude: Vec<String> = drag.original.iter().map(|(id, _)| id.clone()).collect();
    drag.guides = Guides::default();
    match drag.kind {
        DragKind::Move => {
            let (mut mx, mut my) = (dx, dy);
            if !alt && let Some(b) = snap::enclosing(drag.original.iter().map(|(_, f)| f)) {
                let targets = snap_targets(mapping, editor, &exclude);
                let ((sx, sy), guides) = snap::snap_move(b, (dx, dy), &targets, threshold);
                (mx, my) = (sx, sy);
                drag.guides = guides;
            }
            drag.current = drag
                .original
                .iter()
                .map(|(id, f)| {
                    let nf = Bounds {
                        x: round_mm(f.x + mx),
                        y: round_mm(f.y + my),
                        ..*f
                    };
                    (id.clone(), nf)
                })
                .collect();
        }
        DragKind::Resize(h) => {
            let targets = snap_targets(mapping, editor, &exclude);
            drag.current = drag
                .original
                .iter()
                .map(|(id, f)| {
                    let mut nf = h.resize(f, dx, dy);
                    if !alt {
                        let ex = match h.hx {
                            -1 => Some(nf.x),
                            1 => Some(nf.right()),
                            _ => None,
                        };
                        let ey = match h.hy {
                            -1 => Some(nf.y),
                            1 => Some(nf.bottom()),
                            _ => None,
                        };
                        let ((sx, sy), guides) = snap::snap_point(ex, ey, &targets, threshold);
                        if let Some(x) = sx.filter(|x| Some(*x) != ex) {
                            nf = if h.hx < 0 {
                                set_left(&nf, x)
                            } else {
                                Bounds {
                                    width: round_mm((x - nf.x).max(MIN_BOUNDS_MM)),
                                    ..nf
                                }
                            };
                        }
                        if let Some(y) = sy.filter(|y| Some(*y) != ey) {
                            nf = if h.hy < 0 {
                                set_top(&nf, y)
                            } else {
                                Bounds {
                                    height: round_mm((y - nf.y).max(MIN_BOUNDS_MM)),
                                    ..nf
                                }
                            };
                        }
                        drag.guides = guides;
                    }
                    (id.clone(), nf)
                })
                .collect();
        }
        DragKind::Create(tool) => {
            let (x, y) = mapping.to_mm(drag.pointer);
            let (mut x, mut y) = (tenth(x), tenth(y));
            if !alt {
                let targets = snap_targets(mapping, editor, &[]);
                let ((sx, sy), guides) = snap::snap_point(Some(x), Some(y), &targets, threshold);
                (x, y) = (sx.unwrap_or(x), sy.unwrap_or(y));
                drag.guides = guides;
            }
            drag.create = tools::drag_bounds(tool, drag.start_mm, (x, y));
        }
        DragKind::Marquee => {
            let r = drag.marquee_rect();
            let mut selection = if shift {
                drag.base_selection.clone()
            } else {
                Vec::new()
            };
            for e in &editor.template().elements {
                let id = &e.node.id;
                let touched = editor
                    .bounds(id)
                    .is_some_and(|f| mapping.bounds_rect(&f).intersects(r));
                if touched && !selection.contains(id) {
                    selection.push(id.clone());
                }
            }
            editor.selection = selection;
        }
        DragKind::Pan | DragKind::Blocked => {}
    }
    if matches!(drag.kind, DragKind::Move | DragKind::Resize(_)) {
        let commands = drag_commands(editor, drag);
        live::update(ctx, editor, &commands);
    }
}

fn finish_drag(drag: Drag, mapping: &Mapping, editor: &mut Editor) {
    match drag.kind {
        DragKind::Move | DragKind::Resize(_) => {
            let commands = drag_commands(editor, &drag);
            let before = editor.info().revision;
            editor.apply(commands);
            editor.live.settle(before, editor.info().revision);
            return;
        }
        DragKind::Create(tool) => match drag.create {
            Some((bounds, dir)) => tools::create(editor, tool, bounds, dir),
            None => {
                let ph = editor
                    .printable_height_mm()
                    .unwrap_or_else(|| printable_height(mapping));
                let (x, y) = drag.start_mm;
                let bounds = tools::default_bounds(tool, x, y, ph);
                tools::create(editor, tool, bounds, LineDirection::Horizontal);
            }
        },
        DragKind::Pan | DragKind::Marquee | DragKind::Blocked => {}
    }
    editor.live.discard();
}

/// Creates the active tool's element with its default size at `pos`.
fn create_at(mapping: &Mapping, editor: &mut Editor, pos: Pos2, alt: bool) {
    let (x, y) = mapping.to_mm(pos);
    let (mut x, mut y) = (tenth(x), tenth(y));
    if !alt {
        let targets = snap_targets(mapping, editor, &[]);
        let threshold = mapping.to_mm_len(snap::SNAP_POINTS);
        let ((sx, sy), _) = snap::snap_point(Some(x), Some(y), &targets, threshold);
        (x, y) = (sx.unwrap_or(x), sy.unwrap_or(y));
    }
    let ph = editor
        .printable_height_mm()
        .unwrap_or_else(|| printable_height(mapping));
    let bounds = tools::default_bounds(editor.tool, x, y, ph);
    let tool = editor.tool;
    tools::create(editor, tool, bounds, LineDirection::Horizontal);
}

/// Adds a text bound to `field` with its top-left corner at `pos`, snapped
/// like a placement (Alt: free), when `pos` lies on the label. A label of
/// automatic length also takes drops right of its end, on the tape's
/// band: it grows to the new text. Other drops do nothing.
pub fn drop_field(ui: &Ui, mapping: &Mapping, editor: &mut Editor, pos: Pos2, field: &str) {
    let img = mapping.image_rect();
    let grows = editor.template().media.fixed_length().is_none();
    let on_tape = (img.top()..=img.bottom()).contains(&pos.y)
        && pos.x >= img.left()
        && (pos.x <= img.right() || grows);
    if !on_tape {
        return;
    }
    let alt = ui.input(|i| i.modifiers.alt);
    let (x, y) = mapping.to_mm(pos);
    let (mut x, mut y) = (tenth(x), tenth(y));
    if !alt {
        let targets = snap_targets(mapping, editor, &[]);
        let threshold = mapping.to_mm_len(snap::SNAP_POINTS);
        let ((sx, sy), _) = snap::snap_point(Some(x), Some(y), &targets, threshold);
        (x, y) = (sx.unwrap_or(x), sy.unwrap_or(y));
    }
    let ph = editor
        .printable_height_mm()
        .unwrap_or_else(|| printable_height(mapping));
    editor.tool = Tool::Select;
    field_drag::add_text(editor, field, x, y, ph);
}

/// Handles the canvas keyboard shortcuts: nudge, delete, rotate, z-order,
/// duplicate, clipboard, select all, Escape, and Enter, which opens the
/// text field of the one selected text while the pointer is on the
/// canvas.
pub fn keyboard(ui: &Ui, response: &egui::Response, editor: &mut Editor) {
    if ui.ctx().egui_wants_keyboard_input()
        || editor.canvas.is_dragging()
        || editor.canvas.is_editing_text()
    {
        return;
    }
    if (response.hovered() || response.has_focus())
        && let [id] = editor.selection.as_slice()
        && canvas_text::is_text(editor.template(), id)
        && ui.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(Modifiers::NONE, Key::Enter))
        })
    {
        let id = id.clone();
        canvas_text::open(ui.ctx(), editor, &id);
        return;
    }
    let events = ui.input(|i| i.events.clone());
    let (mut dx, mut dy) = (0.0, 0.0);
    let mut queue = Vec::new();
    for ev in &events {
        match ev {
            Event::Copy => queue.push(EditAction::Copy),
            Event::Cut => queue.push(EditAction::Cut),
            Event::Paste(text) => {
                clipboard::paste(editor, text);
            }
            Event::Key {
                key,
                pressed: true,
                modifiers: m,
                ..
            } => {
                let unit = if m.shift { 1.0 } else { 0.1 };
                let action = match key {
                    Key::ArrowRight => {
                        dx += unit;
                        None
                    }
                    Key::ArrowLeft => {
                        dx -= unit;
                        None
                    }
                    Key::ArrowDown => {
                        dy += unit;
                        None
                    }
                    Key::ArrowUp => {
                        dy -= unit;
                        None
                    }
                    Key::Delete | Key::Backspace => Some(EditAction::Delete),
                    Key::R if !m.command && !m.alt => Some(if m.shift {
                        EditAction::RotateLeft
                    } else {
                        EditAction::RotateRight
                    }),
                    Key::D if m.command => Some(EditAction::Duplicate),
                    Key::A if m.command => Some(EditAction::SelectAll),
                    Key::CloseBracket if m.command => Some(if m.shift {
                        EditAction::BringToFront
                    } else {
                        EditAction::BringForward
                    }),
                    Key::OpenBracket if m.command => Some(if m.shift {
                        EditAction::SendToBack
                    } else {
                        EditAction::SendBackward
                    }),
                    Key::Escape => {
                        if editor.tool != Tool::Select {
                            editor.tool = Tool::Select;
                        } else {
                            editor.selection.clear();
                        }
                        None
                    }
                    _ => None,
                };
                queue.extend(action);
            }
            _ => {}
        }
    }
    if (dx != 0.0 || dy != 0.0) && !editor.selection.is_empty() {
        editor.nudge(round_mm(dx), round_mm(dy));
    }
    for action in queue {
        actions::perform(ui.ctx(), editor, action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_keeps_opposite_edge() {
        let f = Bounds::new(10.0, 2.0, 20.0, 5.0);
        let left = Handle { hx: -1, hy: 0 }.resize(&f, 4.0, 1.0);
        assert_eq!(
            (left.x, left.width, left.y, left.height),
            (14.0, 16.0, 2.0, 5.0)
        );
        let br = Handle { hx: 1, hy: 1 }.resize(&f, -30.0, 1.0);
        assert_eq!((br.width, br.height), (MIN_BOUNDS_MM, 6.0));
        let top = Handle { hx: 0, hy: -1 }.resize(&f, 0.0, 10.0);
        assert_eq!(top.bottom(), f.bottom());
        assert_eq!(top.height, MIN_BOUNDS_MM);
    }
}
