//! Centre canvas: label preview texture, guides, selection overlays, and
//! pointer and keyboard interaction (select, move, resize, zoom, pan).

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, CursorIcon, Key, PointerButton, Pos2, Rect, Sense,
    Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use stripsmith_app::DocId;
use stripsmith_model::{Frame, validate};
use stripsmith_render::PreviewOptions;

use crate::mapping::{LabelLayout, Mapping};
use crate::state::{Editor, MAX_ZOOM, MIN_ZOOM, round_mm};
use crate::theme;

/// Smallest frame edge a resize drag produces, mm.
const MIN_FRAME_MM: f64 = 0.5;
/// Edge length of a drawn resize handle, points.
const HANDLE_SIZE: f32 = 8.0;
/// Pointer distance at which a handle reacts, points.
const HANDLE_HIT: f32 = 7.0;
/// Pointer distance outside a frame that still hits it, points; thin
/// lines would otherwise be hard to pick.
const FRAME_HIT: f32 = 3.0;
/// Free space around the label after "fit", points.
const FIT_PADDING: f32 = 48.0;

/// Rendered preview of the document's current revision.
#[derive(Default)]
pub struct PreviewCache {
    key: Option<(DocId, u64)>,
    texture: Option<TextureHandle>,
    /// Model validation, missing asset and render issues of the revision.
    pub issue_count: usize,
    /// Render failure of the revision, unchanged library message.
    pub error: Option<String>,
}

/// Which frame edges a resize handle moves: -1 the left/top edge, 1 the
/// right/bottom edge, 0 neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle {
    pub hx: i8,
    pub hy: i8,
}

impl Handle {
    const ALL: [Handle; 8] = [
        Handle { hx: -1, hy: -1 },
        Handle { hx: 0, hy: -1 },
        Handle { hx: 1, hy: -1 },
        Handle { hx: 1, hy: 0 },
        Handle { hx: 1, hy: 1 },
        Handle { hx: 0, hy: 1 },
        Handle { hx: -1, hy: 1 },
        Handle { hx: -1, hy: 0 },
    ];

    fn pos(self, r: Rect) -> Pos2 {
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
    fn resize(self, frame: &Frame, dx: f64, dy: f64) -> Frame {
        let mut f = *frame;
        match self.hx {
            -1 => {
                let x = round_mm((frame.x + dx).min(frame.right() - MIN_FRAME_MM));
                f.w = round_mm(frame.right() - x);
                f.x = x;
            }
            1 => f.w = round_mm((frame.w + dx).max(MIN_FRAME_MM)),
            _ => {}
        }
        match self.hy {
            -1 => {
                let y = round_mm((frame.y + dy).min(frame.bottom() - MIN_FRAME_MM));
                f.h = round_mm(frame.bottom() - y);
                f.y = y;
            }
            1 => f.h = round_mm((frame.h + dy).max(MIN_FRAME_MM)),
            _ => {}
        }
        f
    }
}

#[derive(Debug, Clone, PartialEq)]
enum DragKind {
    Move,
    Resize(Handle),
    Pan,
}

/// Pointer drag in progress. Frames change in the model only on release,
/// as one undo step.
#[derive(Debug, Clone, PartialEq)]
struct Drag {
    kind: DragKind,
    start: Pos2,
    /// Frames at drag start.
    original: Vec<(String, Frame)>,
    /// Frames the drag would produce now.
    current: Vec<(String, Frame)>,
}

/// Interaction state of the canvas between frames.
#[derive(Debug, Default)]
pub struct CanvasState {
    drag: Option<Drag>,
    /// Placement of the label in the last frame; tests and the toolbar's
    /// fit button read it.
    pub mapping: Option<Mapping>,
    /// Canvas area of the last frame.
    pub rect: Option<Rect>,
}

impl CanvasState {
    /// Returns whether a move or resize drag is in progress.
    pub fn is_dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.kind != DragKind::Pan)
    }
}

/// Re-renders the preview texture when the document revision changed.
pub fn refresh_preview(ctx: &egui::Context, editor: &mut Editor) {
    let info = editor.info();
    let key = (info.id.clone(), info.revision);
    if editor.preview.key.as_ref() == Some(&key) {
        return;
    }
    let cache = &mut editor.preview;
    cache.key = Some(key);
    cache.error = None;

    let template = editor
        .workspace
        .template(&editor.doc)
        .expect("editor document stays open");
    let mut issues = editor
        .workspace
        .profile(&editor.doc)
        .map(|p| validate(template, &p, None).len())
        .unwrap_or(0);
    issues += editor
        .workspace
        .document(&editor.doc)
        .map(|d| d.missing_assets().len())
        .unwrap_or(0);

    match editor.workspace.render_labels(&editor.doc, &[]) {
        Ok(labels) => {
            let Some(label) = labels.into_iter().next() else {
                return;
            };
            issues += label.issues.len();
            let img = label.preview(&PreviewOptions {
                scale: 1.0,
                show_printable_area: false,
                show_margins: false,
            });
            let size = [img.width() as usize, img.height() as usize];
            let max_side = ctx.input(|i| i.max_texture_side);
            if size[0] > max_side || size[1] > max_side {
                cache.error = Some(format!(
                    "[canvas error]: Preview too large, {} px exceeds texture limit {max_side} px",
                    size[0].max(size[1])
                ));
                cache.texture = None;
            } else {
                let image = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                match &mut cache.texture {
                    Some(t) => t.set(image, TextureOptions::NEAREST),
                    None => {
                        cache.texture =
                            Some(ctx.load_texture("label-preview", image, TextureOptions::NEAREST));
                    }
                }
            }
        }
        Err(e) => {
            cache.error = Some(e.to_string());
            cache.texture = None;
        }
    }
    cache.issue_count = issues;
}

/// Returns the zoom that fits `layout` into `rect` with padding.
pub fn fit_zoom(layout: &LabelLayout, rect: Rect) -> f32 {
    let avail = (rect.size() - Vec2::splat(2.0 * FIT_PADDING)).max(Vec2::splat(16.0));
    let unit = layout.points_per_px(1.0);
    let z = (avail.x / (layout.width_px * unit)).min(avail.y / (layout.height_px * unit));
    z.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Shows the canvas in the remaining space of `ui`.
pub fn show(ui: &mut Ui, editor: &mut Editor) {
    refresh_preview(ui.ctx(), editor);
    let p = theme::current(ui);
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, p.canvas);
    editor.canvas.rect = Some(rect);

    let template = editor.template().clone();
    let layout = editor
        .profile()
        .and_then(|profile| LabelLayout::new(&template, &profile));
    let Some(layout) = layout else {
        editor.canvas.mapping = None;
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            format!(
                "[canvas error]: Unsupported tape width {} mm for device `{}`",
                template.tape.width_mm, template.device
            ),
            egui::FontId::proportional(14.0),
            p.error_text,
        );
        return;
    };

    if editor.view.fit_pending {
        editor.view.zoom = fit_zoom(&layout, rect);
        editor.view.pan = Vec2::ZERO;
        editor.view.fit_pending = false;
    }
    zoom_and_scroll(ui, &response, rect, &layout, editor);
    let mapping = Mapping::centered(layout, rect.center(), editor.view.pan, editor.view.zoom);
    editor.canvas.mapping = Some(mapping);

    interact(ui, &response, &mapping, editor);
    keyboard(ui, editor);

    paint_label(&painter, &mapping, editor, &p);
    paint_overlays(&painter, &mapping, editor, &p);
}

fn zoom_and_scroll(
    ui: &Ui,
    response: &egui::Response,
    rect: Rect,
    layout: &LabelLayout,
    editor: &mut Editor,
) {
    if !response.hovered() {
        return;
    }
    let (zoom_delta, scroll, pointer) = ui.input(|i| {
        (
            i.zoom_delta(),
            i.smooth_scroll_delta(),
            i.pointer.hover_pos(),
        )
    });
    let view = &mut editor.view;
    if zoom_delta != 1.0 {
        let old = layout.points_per_px(view.zoom);
        view.zoom = (view.zoom * zoom_delta).clamp(MIN_ZOOM, MAX_ZOOM);
        let new = layout.points_per_px(view.zoom);
        // Keeps the label point under the pointer in place.
        if let Some(ptr) = pointer {
            let rel = ptr - rect.center() - view.pan;
            view.pan = ptr - rect.center() - rel * (new / old);
        }
    } else if scroll != Vec2::ZERO {
        view.pan += scroll;
    }
}

/// Returns the topmost element under `pos`.
fn element_at(mapping: &Mapping, editor: &Editor, pos: Pos2) -> Option<String> {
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

fn interact(ui: &Ui, response: &egui::Response, mapping: &Mapping, editor: &mut Editor) {
    let (shift, space, escape, press_origin) = ui.input(|i| {
        (
            i.modifiers.shift,
            i.key_down(Key::Space),
            i.key_pressed(Key::Escape),
            i.pointer.press_origin(),
        )
    });
    let space = space && !ui.ctx().egui_wants_keyboard_input();

    if response.drag_started_by(PointerButton::Middle)
        || (response.drag_started_by(PointerButton::Primary) && space)
    {
        editor.canvas.drag = Some(Drag {
            kind: DragKind::Pan,
            start: press_origin.unwrap_or_default(),
            original: Vec::new(),
            current: Vec::new(),
        });
    } else if response.drag_started_by(PointerButton::Primary) {
        let origin = press_origin
            .or_else(|| response.interact_pointer_pos())
            .unwrap_or_default();
        editor.canvas.drag = start_drag(mapping, editor, origin, shift);
    }

    if let Some(drag) = &mut editor.canvas.drag {
        if escape {
            editor.canvas.drag = None;
        } else if response.dragged() {
            if drag.kind == DragKind::Pan {
                editor.view.pan += response.drag_delta();
            } else if let Some(pos) = response.interact_pointer_pos() {
                let d = pos - drag.start;
                // Pointer deltas snap to 0.1 mm, the inspector's display step.
                let tenth = |v: f64| (v * 10.0).round() / 10.0;
                let (dx, dy) = (tenth(mapping.to_mm_len(d.x)), tenth(mapping.to_mm_len(d.y)));
                drag.current = drag
                    .original
                    .iter()
                    .map(|(id, f)| {
                        let nf = match drag.kind {
                            DragKind::Resize(h) => h.resize(f, dx, dy),
                            _ => Frame {
                                x: round_mm(f.x + dx),
                                y: round_mm(f.y + dy),
                                ..*f
                            },
                        };
                        (id.clone(), nf)
                    })
                    .collect();
            }
        }
    }

    if response.drag_stopped()
        && let Some(drag) = editor.canvas.drag.take()
    {
        let commands = drag
            .current
            .iter()
            .zip(&drag.original)
            .filter(|((_, now), (_, before))| now != before)
            .map(|((id, frame), _)| stripsmith_model::Command::SetFrame {
                id: id.clone(),
                frame: *frame,
            })
            .collect();
        editor.apply(commands);
    }

    if response.clicked_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        match element_at(mapping, editor, pos) {
            Some(id) => editor.select(&id, shift),
            None if !shift => editor.selection.clear(),
            None => {}
        }
    }

    // Cursor feedback.
    if let Some(pos) = response.hover_pos() {
        let icon = match &editor.canvas.drag {
            Some(Drag {
                kind: DragKind::Pan,
                ..
            }) => Some(CursorIcon::Grabbing),
            Some(Drag {
                kind: DragKind::Resize(h),
                ..
            }) => Some(h.cursor()),
            Some(_) => Some(CursorIcon::Move),
            None if space => Some(CursorIcon::Grab),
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
}

fn start_drag(mapping: &Mapping, editor: &mut Editor, origin: Pos2, shift: bool) -> Option<Drag> {
    let frames = |editor: &Editor, ids: &[String]| -> Vec<(String, Frame)> {
        let t = editor.template();
        ids.iter()
            .filter_map(|id| t.element(id).map(|e| (id.clone(), e.frame)))
            .collect()
    };
    if let Some((id, handle)) = handle_at(mapping, editor, origin) {
        let original = frames(editor, &[id]);
        return Some(Drag {
            kind: DragKind::Resize(handle),
            start: origin,
            current: original.clone(),
            original,
        });
    }
    match element_at(mapping, editor, origin) {
        Some(id) => {
            if !editor.is_selected(&id) {
                editor.select(&id, shift);
            }
            let ids = editor.selection.clone();
            let original = frames(editor, &ids);
            Some(Drag {
                kind: DragKind::Move,
                start: origin,
                current: original.clone(),
                original,
            })
        }
        None => {
            if !shift {
                editor.selection.clear();
            }
            None
        }
    }
}

fn keyboard(ui: &Ui, editor: &mut Editor) {
    if ui.ctx().egui_wants_keyboard_input() || editor.canvas.is_dragging() {
        return;
    }
    let (shift, mut dx, mut dy, delete, escape) = ui.input(|i| {
        let step = |k: Key| {
            i.events
                .iter()
                .filter(|e| matches!(e, egui::Event::Key { key, pressed: true, .. } if *key == k))
                .count() as f64
        };
        (
            i.modifiers.shift,
            step(Key::ArrowRight) - step(Key::ArrowLeft),
            step(Key::ArrowDown) - step(Key::ArrowUp),
            i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
            i.key_pressed(Key::Escape),
        )
    });
    if editor.selection.is_empty() {
        return;
    }
    let unit = if shift { 1.0 } else { 0.1 };
    dx *= unit;
    dy *= unit;
    if dx != 0.0 || dy != 0.0 {
        editor.nudge(dx, dy);
    }
    if delete {
        editor.delete_selection();
    }
    if escape {
        editor.selection.clear();
    }
}

fn paint_label(painter: &egui::Painter, mapping: &Mapping, editor: &Editor, p: &theme::Palette) {
    let img = mapping.image_rect();
    // Soft drop shadow lifts the tape off the canvas.
    for (grow, alpha) in [(6.0, 10), (3.0, 18), (1.0, 30)] {
        painter.rect_filled(
            img.expand(grow).translate(vec2(0.0, 2.0)),
            CornerRadius::same(2),
            Color32::from_black_alpha(alpha),
        );
    }
    match &editor.preview.texture {
        Some(tex) => {
            painter.image(
                tex.id(),
                img,
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            painter.rect_filled(img, CornerRadius::ZERO, p.surface);
        }
    }
    if let Some(err) = &editor.preview.error {
        painter.text(
            img.center_bottom() + vec2(0.0, 14.0),
            egui::Align2::CENTER_TOP,
            err,
            egui::FontId::proportional(13.0),
            p.error_text,
        );
    }
}

fn dashed_rect(rect: Rect, stroke: Stroke, dash: f32) -> Vec<Shape> {
    let pts = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    Shape::dashed_line(&pts, stroke, dash, dash)
}

fn paint_overlays(painter: &egui::Painter, mapping: &Mapping, editor: &Editor, p: &theme::Palette) {
    let guide = Stroke::new(1.0, p.guide);
    painter.extend(dashed_rect(mapping.printable_rect(), guide, 4.0));
    let img = mapping.image_rect();
    let (lead, trail) = mapping.margin_xs();
    for x in [lead, trail] {
        painter.extend(Shape::dashed_line(
            &[pos2(x, img.top()), pos2(x, img.bottom())],
            guide,
            3.0,
            3.0,
        ));
    }

    let template = editor.template();
    let drag = editor
        .canvas
        .drag
        .as_ref()
        .filter(|d| d.kind != DragKind::Pan);
    let thin = Stroke::new(1.0, p.frame_outline);
    for e in &template.elements {
        if editor.is_selected(&e.id) {
            continue;
        }
        painter.rect_stroke(
            mapping.frame_rect(&e.frame),
            CornerRadius::ZERO,
            thin,
            StrokeKind::Middle,
        );
    }

    let accent = Stroke::new(1.5, p.accent);
    if let Some(drag) = drag {
        // Content of the dragged elements follows the pointer, cut from the
        // current preview texture; the model changes on release.
        if let Some(tex) = &editor.preview.texture {
            for ((_, now), (_, before)) in drag.current.iter().zip(&drag.original) {
                painter.image(
                    tex.id(),
                    mapping.frame_rect(now),
                    mapping.frame_uv(before),
                    Color32::from_white_alpha(170),
                );
            }
        }
        for (_, frame) in &drag.current {
            painter.rect_stroke(
                mapping.frame_rect(frame),
                CornerRadius::ZERO,
                accent,
                StrokeKind::Middle,
            );
        }
        return;
    }

    for id in &editor.selection {
        if let Some(e) = template.element(id) {
            painter.rect_stroke(
                mapping.frame_rect(&e.frame),
                CornerRadius::ZERO,
                accent,
                StrokeKind::Middle,
            );
        }
    }
    if let [id] = editor.selection.as_slice()
        && let Some(e) = template.element(id)
    {
        let r = mapping.frame_rect(&e.frame);
        for h in Handle::ALL {
            let hr = Rect::from_center_size(h.pos(r), Vec2::splat(HANDLE_SIZE));
            // White in both themes: handles sit on the tape, not on the panel.
            painter.rect_filled(hr, CornerRadius::same(2), Color32::WHITE);
            painter.rect_stroke(
                hr,
                CornerRadius::same(2),
                Stroke::new(1.2, p.accent),
                StrokeKind::Inside,
            );
        }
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
