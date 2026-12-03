//! Pointer and keyboard interaction of the canvas: click selection, rubber
//! band, move and resize with snapping, element creation by palette tools,
//! the context menu and the edit shortcuts.

use eframe::egui::{self, CursorIcon, Event, Key, PointerButton, Pos2, Rect, Ui, pos2};
use stripsmith_model::{Command, Frame, LineDirection, floor_mm};

use crate::actions::{self, EditAction};
use crate::clipboard;
use crate::live;
use crate::mapping::Mapping;
use crate::snap::{self, Guides, Targets};
use crate::state::{Editor, round_mm};
use crate::tools::{self, Tool};

/// Smallest frame edge a resize drag produces, mm.
pub const MIN_FRAME_MM: f64 = 0.5;
/// Pointer distance at which a handle reacts, points.
const HANDLE_HIT: f32 = 7.0;
/// Pointer distance outside a frame that still hits it, points; thin
/// lines would otherwise be hard to pick.
const FRAME_HIT: f32 = 3.0;

/// Which frame edges a resize handle moves: -1 the left/top edge, 1 the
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

    /// Returns `frame` with the handle's edges moved by a delta in mm.
    pub fn resize(self, frame: &Frame, dx: f64, dy: f64) -> Frame {
        let mut f = *frame;
        match self.hx {
            -1 => f = set_left(&f, frame.x + dx),
            1 => f.w = round_mm((frame.w + dx).max(MIN_FRAME_MM)),
            _ => {}
        }
        match self.hy {
            -1 => f = set_top(&f, frame.y + dy),
            1 => f.h = round_mm((frame.h + dy).max(MIN_FRAME_MM)),
            _ => {}
        }
        f
    }
}

/// Moves the left edge to `x`, keeping the right edge.
fn set_left(f: &Frame, x: f64) -> Frame {
    let x = round_mm(x.min(f.right() - MIN_FRAME_MM));
    Frame {
        w: round_mm(f.right() - x),
        x,
        ..*f
    }
}

/// Moves the top edge to `y`, keeping the bottom edge.
fn set_top(f: &Frame, y: f64) -> Frame {
    let y = round_mm(y.min(f.bottom() - MIN_FRAME_MM));
    Frame {
        h: round_mm(f.bottom() - y),
        y,
        ..*f
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragKind {
    Move,
    Resize(Handle),
    Pan,
    /// Draws the frame of a new element.
    Create(Tool),
    /// Rubber-band selection.
    Marquee,
}

/// Pointer drag in progress. Frames change in the model only on release,
/// as one undo step.
#[derive(Debug, Clone, PartialEq)]
pub struct Drag {
    pub kind: DragKind,
    pub start: Pos2,
    pub pointer: Pos2,
    /// Start point in mm, snapped (creation drags).
    pub start_mm: (f64, f64),
    /// Frames at drag start.
    pub original: Vec<(String, Frame)>,
    /// Frames the drag would produce now.
    pub current: Vec<(String, Frame)>,
    /// Frame and line direction a creation drag would produce now.
    pub create: Option<(Frame, LineDirection)>,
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

/// Returns the topmost element under `pos`.
pub fn element_at(mapping: &Mapping, editor: &Editor, pos: Pos2) -> Option<String> {
    editor
        .template()
        .elements
        .iter()
        .rev()
        .find(|e| mapping.frame_rect(&e.frame).expand(FRAME_HIT).contains(pos))
        .map(|e| e.id.clone())
}

/// Returns the resize handle under `pos`; handles exist with exactly one
/// selected element.
fn handle_at(mapping: &Mapping, editor: &Editor, pos: Pos2) -> Option<(String, Handle)> {
    let [id] = editor.selection.as_slice() else {
        return None;
    };
    let e = editor.template().element(id)?;
    let r = mapping.frame_rect(&e.frame);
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
/// 0.01 mm: frames snapped to it and rounded to 0.01 mm stay inside the
/// pins.
fn printable_height(mapping: &Mapping) -> f64 {
    floor_mm(f64::from(mapping.layout.pins) / mapping.layout.px_per_mm)
}

fn snap_targets(mapping: &Mapping, editor: &Editor, exclude: &[String]) -> Targets {
    snap::targets(editor.template(), printable_height(mapping), exclude)
}

/// Handles pointer input on the canvas response.
pub fn pointer(ui: &Ui, response: &egui::Response, mapping: &Mapping, editor: &mut Editor) {
    let (shift, alt, space, escape, press_origin) = ui.input(|i| {
        (
            i.modifiers.shift,
            i.modifiers.alt,
            i.key_down(Key::Space),
            i.key_pressed(Key::Escape),
            i.pointer.press_origin(),
        )
    });
    let space = space && !ui.ctx().egui_wants_keyboard_input();

    if response.drag_started_by(PointerButton::Middle)
        || (response.drag_started_by(PointerButton::Primary) && space)
    {
        editor.canvas.drag = Some(Drag::new(DragKind::Pan, press_origin.unwrap_or_default()));
    } else if response.drag_started_by(PointerButton::Primary) {
        let origin = press_origin
            .or_else(|| response.interact_pointer_pos())
            .unwrap_or_default();
        editor.canvas.drag = Some(start_drag(mapping, editor, origin, shift, alt));
    }

    if let Some(mut drag) = editor.canvas.drag.take() {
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
            editor.canvas.drag = Some(drag);
        }
    }

    if response.clicked_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        if editor.tool == Tool::Select {
            match element_at(mapping, editor, pos) {
                Some(id) => editor.select(&id, shift),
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
            Some(id) if !editor.is_selected(&id) => editor.select(&id, false),
            Some(_) => {}
            None => editor.selection.clear(),
        }
    }
    let mut chosen = None;
    response.context_menu(|ui| chosen = actions::context_menu(ui, editor));
    if let Some(action) = chosen {
        actions::perform(ui.ctx(), editor, action);
    }

    cursor_feedback(ui, response, mapping, editor, space);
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
    let icon = match editor.canvas.drag.as_ref().map(|d| d.kind) {
        Some(DragKind::Pan) => Some(CursorIcon::Grabbing),
        Some(DragKind::Resize(h)) => Some(h.cursor()),
        Some(DragKind::Move) => Some(CursorIcon::Move),
        Some(DragKind::Create(_) | DragKind::Marquee) => Some(CursorIcon::Crosshair),
        None if space => Some(CursorIcon::Grab),
        None if editor.tool != Tool::Select => Some(CursorIcon::Crosshair),
        None => handle_at(mapping, editor, pos)
            .map(|(_, h)| h.cursor())
            .or_else(|| {
                element_at(mapping, editor, pos)
                    .filter(|id| editor.is_selected(id))
                    .map(|_| CursorIcon::Move)
            }),
    };
    if let Some(icon) = icon {
        ui.ctx().set_cursor_icon(icon);
    }
}

fn frames_of(editor: &Editor, ids: &[String]) -> Vec<(String, Frame)> {
    let t = editor.template();
    ids.iter()
        .filter_map(|id| t.element(id).map(|e| (id.clone(), e.frame)))
        .collect()
}

fn start_drag(
    mapping: &Mapping,
    editor: &mut Editor,
    origin: Pos2,
    shift: bool,
    alt: bool,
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
        drag.original = frames_of(editor, &[id]);
        drag.current = drag.original.clone();
        return drag;
    }
    match element_at(mapping, editor, origin) {
        Some(id) => {
            if !editor.is_selected(&id) {
                editor.select(&id, shift);
            }
            let mut drag = Drag::new(DragKind::Move, origin);
            drag.original = frames_of(editor, &editor.selection.clone());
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
            if !alt && let Some(b) = snap::bounds(drag.original.iter().map(|(_, f)| f)) {
                let targets = snap_targets(mapping, editor, &exclude);
                let ((sx, sy), guides) = snap::snap_move(b, (dx, dy), &targets, threshold);
                (mx, my) = (sx, sy);
                drag.guides = guides;
            }
            drag.current = drag
                .original
                .iter()
                .map(|(id, f)| {
                    let nf = Frame {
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
                                Frame {
                                    w: round_mm((x - nf.x).max(MIN_FRAME_MM)),
                                    ..nf
                                }
                            };
                        }
                        if let Some(y) = sy.filter(|y| Some(*y) != ey) {
                            nf = if h.hy < 0 {
                                set_top(&nf, y)
                            } else {
                                Frame {
                                    h: round_mm((y - nf.y).max(MIN_FRAME_MM)),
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
            drag.create = tools::drag_frame(tool, drag.start_mm, (x, y));
        }
        DragKind::Marquee => {
            let r = drag.marquee_rect();
            let mut selection = if shift {
                drag.base_selection.clone()
            } else {
                Vec::new()
            };
            for e in &editor.template().elements {
                if mapping.frame_rect(&e.frame).intersects(r) && !selection.contains(&e.id) {
                    selection.push(e.id.clone());
                }
            }
            editor.selection = selection;
        }
        DragKind::Pan => {}
    }
    if matches!(drag.kind, DragKind::Move | DragKind::Resize(_)) {
        live::update(ctx, editor, &drag.current);
    }
}

fn finish_drag(drag: Drag, mapping: &Mapping, editor: &mut Editor) {
    editor.live.discard();
    match drag.kind {
        DragKind::Move | DragKind::Resize(_) => {
            let commands = drag
                .current
                .iter()
                .zip(&drag.original)
                .filter(|((_, now), (_, before))| now != before)
                .map(|((id, frame), _)| Command::SetFrame {
                    id: id.clone(),
                    frame: *frame,
                })
                .collect();
            editor.apply(commands);
        }
        DragKind::Create(tool) => match drag.create {
            Some((frame, dir)) => tools::create(editor, tool, frame, dir),
            None => {
                let ph = editor
                    .printable_height_mm()
                    .unwrap_or_else(|| printable_height(mapping));
                let (x, y) = drag.start_mm;
                let frame = tools::default_frame(tool, x, y, ph);
                tools::create(editor, tool, frame, LineDirection::Horizontal);
            }
        },
        DragKind::Pan | DragKind::Marquee => {}
    }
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
    let frame = tools::default_frame(editor.tool, x, y, ph);
    let tool = editor.tool;
    tools::create(editor, tool, frame, LineDirection::Horizontal);
}

/// Handles the canvas keyboard shortcuts: nudge, delete, rotate, z-order,
/// duplicate, clipboard, select all and Escape.
pub fn keyboard(ui: &Ui, editor: &mut Editor) {
    if ui.ctx().egui_wants_keyboard_input() || editor.canvas.is_dragging() {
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
        let f = Frame::new(10.0, 2.0, 20.0, 5.0);
        let left = Handle { hx: -1, hy: 0 }.resize(&f, 4.0, 1.0);
        assert_eq!((left.x, left.w, left.y, left.h), (14.0, 16.0, 2.0, 5.0));
        let br = Handle { hx: 1, hy: 1 }.resize(&f, -30.0, 1.0);
        assert_eq!((br.w, br.h), (MIN_FRAME_MM, 6.0));
        let top = Handle { hx: 0, hy: -1 }.resize(&f, 0.0, 10.0);
        assert_eq!(top.bottom(), f.bottom());
        assert_eq!(top.h, MIN_FRAME_MM);
    }
}
