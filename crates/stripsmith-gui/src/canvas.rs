//! Centre canvas: label preview texture, guides, selection overlays, zoom
//! and pan. Pointer and keyboard handling live in [`crate::interact`].

use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use stripsmith_app::{DocId, ElementFacts, Issue, Row};
use stripsmith_model::{Bounds, Media, Severity};
use stripsmith_render::PreviewOptions;

use crate::auto_layout::{self, Preview};
use crate::canvas_text::{self, TextSession};
use crate::data_panel::row_hash;
use crate::field_drag::FieldDrag;
use crate::interact::{self, Drag, DragKind, Handle};
use crate::layout_overlay;
use crate::mapping::{LabelLayout, Mapping, preview_scale};
use crate::resolved::{self, Resolved};
use crate::state::{Editor, MAX_ZOOM, MIN_ZOOM};
use crate::theme;

/// Edge length of a drawn resize handle, points.
const HANDLE_SIZE: f32 = 8.0;
/// Free space around the label after "fit", points.
const FIT_PADDING: f32 = 48.0;
/// Overhang of snap guides beyond the label, points.
const GUIDE_OVERHANG: f32 = 12.0;

/// Rendered preview of the document's current revision with the selected
/// data row.
#[derive(Default)]
pub struct PreviewCache {
    /// Document, revision and hash of the bound row values.
    key: Option<(DocId, u64, u64)>,
    /// Row values of the last render.
    pub data: Row,
    texture: Option<TextureHandle>,
    /// Model validation, missing asset and render issues of the revision.
    pub issues: Vec<Issue>,
    /// Resolved sizes of text, barcode and QR elements in the render.
    pub facts: Vec<ElementFacts>,
    /// Render failure of the revision, unchanged library message.
    pub error: Option<String>,
    /// Time of the last render and preview conversion, ms.
    pub render_ms: Option<f32>,
    /// Label length and element bounds of the render; `None` when it
    /// failed.
    pub resolved: Option<Resolved>,
}

impl PreviewCache {
    /// Returns the issues of element `id`.
    pub fn issues_of<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Issue> + 'a {
        self.issues
            .iter()
            .filter(move |i| i.element_id.as_deref() == Some(id))
    }

    /// Returns whether element `id` has an error-severity issue.
    pub fn has_error(&self, id: &str) -> bool {
        self.issues_of(id).any(|i| i.severity == Severity::Error)
    }

    /// Returns the render facts of element `id`.
    pub fn facts_of(&self, id: &str) -> Option<&ElementFacts> {
        self.facts.iter().find(|f| f.element_id == id)
    }
}

/// Pointer or keyboard interaction of the canvas in progress; at most one
/// runs at a time.
#[derive(Debug, Default)]
pub(crate) enum Mode {
    #[default]
    Idle,
    Drag(Drag),
    /// The content of a text element is edited in a field on the canvas.
    EditText(TextSession),
}

/// Kind of sheet the canvas shows: a change refits the view, so a switch
/// between tape and paper, or to another paper size, shows the whole
/// sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Sheet {
    Tape,
    /// Page width and height, mm.
    Page(f64, f64),
}

impl Sheet {
    fn of(media: &Media) -> Self {
        match media {
            Media::Page(p) => Self::Page(p.width, p.height),
            Media::Tape(_) | Media::Label(_) => Self::Tape,
        }
    }
}

/// Interaction state of the canvas between frames.
#[derive(Debug, Default)]
pub struct CanvasState {
    pub(crate) mode: Mode,
    /// Placement of the label in the last frame; tests and the toolbar's
    /// fit button read it.
    pub mapping: Option<Mapping>,
    /// Canvas area of the last frame.
    pub rect: Option<Rect>,
    /// Sheet the canvas showed in the last frame; `None` before the first.
    sheet: Option<Sheet>,
    /// Frames the auto layout action would create, while its button or
    /// menu entry is hovered.
    pub layout_preview: Option<Preview>,
    /// Element a click at the pointer would select, while it hovers the
    /// canvas with no button down and that element is not selected.
    pub hover_target: Option<String>,
    /// Selection before the last single click on the canvas, and the pass
    /// it happened in: a double-click goes one level down from it.
    pub(crate) click_base: Option<(u64, Vec<String>)>,
}

impl CanvasState {
    /// Returns the drag in progress.
    pub(crate) fn drag(&self) -> Option<&Drag> {
        match &self.mode {
            Mode::Drag(d) => Some(d),
            _ => None,
        }
    }

    /// Starts `drag`, replacing the idle mode.
    pub(crate) fn start_drag(&mut self, drag: Drag) {
        self.mode = Mode::Drag(drag);
    }

    /// Removes the drag in progress and returns it; other modes stay.
    pub(crate) fn take_drag(&mut self) -> Option<Drag> {
        match std::mem::take(&mut self.mode) {
            Mode::Drag(d) => Some(d),
            other => {
                self.mode = other;
                None
            }
        }
    }

    /// Returns the text editing session in progress.
    pub fn text(&self) -> Option<&TextSession> {
        match &self.mode {
            Mode::EditText(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn text_mut(&mut self) -> Option<&mut TextSession> {
        match &mut self.mode {
            Mode::EditText(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn start_text(&mut self, session: TextSession) {
        self.mode = Mode::EditText(session);
    }

    /// Removes the text editing session in progress and returns it; other
    /// modes stay.
    pub(crate) fn take_text(&mut self) -> Option<TextSession> {
        match std::mem::take(&mut self.mode) {
            Mode::EditText(s) => Some(s),
            other => {
                self.mode = other;
                None
            }
        }
    }

    /// Returns whether the content of a text element is edited on the
    /// canvas.
    pub fn is_editing_text(&self) -> bool {
        matches!(self.mode, Mode::EditText(_))
    }

    /// Returns whether a drag that changes bounds, creates an element or
    /// selects by rubber band is in progress.
    pub fn is_dragging(&self) -> bool {
        self.drag()
            .is_some_and(|d| !matches!(d.kind, DragKind::Pan | DragKind::Blocked))
    }

    /// Returns whether the canvas shows a draft render instead of the
    /// document's preview: during a drag that changes bounds and while
    /// text is edited.
    pub fn shows_draft(&self) -> bool {
        self.is_editing_text()
            || self
                .drag()
                .is_some_and(|d| matches!(d.kind, DragKind::Move | DragKind::Resize(_)))
    }

    /// Returns the snap guides of the drag in progress, mm.
    pub fn guides(&self) -> Option<&crate::snap::Guides> {
        self.drag().map(|d| &d.guides)
    }
}

/// Re-renders the preview texture when the document revision or the
/// selected row's values changed.
pub fn refresh_preview(ctx: &egui::Context, editor: &mut Editor) {
    let info = editor.info();
    let data = editor.data.selected_data();
    let key = (info.id.clone(), info.revision, row_hash(&data));
    if editor.preview.key.as_ref() == Some(&key) {
        return;
    }
    editor.preview.key = Some(key);
    // Panels drawn earlier in this frame show the new issues next frame.
    ctx.request_repaint();
    editor.preview.error = None;
    editor.preview.data = data.clone();
    editor.preview.facts.clear();
    let mut issues: Vec<Issue> = stripsmith_app::template_target(editor.template())
        .map(|target| target.validate(editor.template(), None))
        .unwrap_or_default();
    let scale = preview_scale(&editor.template().media);
    let filter = texture_filter(&editor.template().media);
    let started = Instant::now();
    let rendered = {
        let mut ws = editor.ws();
        if let Ok(d) = ws.document(&editor.doc) {
            issues.extend(d.missing_assets().iter().map(|p| Issue::missing_asset(p)));
        }
        ws.render_labels(&editor.doc, &[data])
    };
    let resolved = rendered
        .as_ref()
        .ok()
        .and_then(|labels| labels.first())
        .map(|label| Resolved::new(label.length_mm, &label.bounds));
    let cache = &mut editor.preview;
    cache.resolved = resolved;
    match rendered {
        Ok(labels) => {
            let Some(label) = labels.into_iter().next() else {
                cache.issues = issues;
                return;
            };
            issues.extend(
                label
                    .issues
                    .iter()
                    .cloned()
                    .map(|i| Issue::from_render(i, None)),
            );
            cache.facts = label.facts.clone();
            let img = label.preview(&PreviewOptions {
                scale,
                show_printable_area: false,
                show_margins: false,
                show_bounds: false,
            });
            cache.render_ms = Some(started.elapsed().as_secs_f32() * 1000.0);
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
                    Some(t) => t.set(image, filter),
                    None => {
                        cache.texture = Some(ctx.load_texture("label-preview", image, filter));
                    }
                }
            }
        }
        Err(e) => {
            cache.error = Some(e.to_string());
            cache.texture = None;
            cache.render_ms = None;
        }
    }
    cache.issues = issues;
}

/// Returns the texture filter of a preview of `media`: nearest for tape,
/// whose dots show when zoomed in; linear for a page, whose preview is
/// scaled down from the printer's dots.
pub fn texture_filter(media: &Media) -> TextureOptions {
    match media {
        Media::Page(_) => TextureOptions::LINEAR,
        Media::Tape(_) | Media::Label(_) => TextureOptions::NEAREST,
    }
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
    // Before the preview refresh, so a commit shows in this frame.
    canvas_text::before_input(ui, editor);
    refresh_preview(ui.ctx(), editor);
    let p = theme::current(ui);
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, p.canvas);
    // Moving and resizing panels resizes the canvas; a view in fit mode
    // follows, so the label neither overflows nor shrinks away.
    if editor.view.fitted && editor.canvas.rect.is_some_and(|r| r.size() != rect.size()) {
        editor.view.fit_pending = true;
    }
    editor.canvas.rect = Some(rect);

    let template = editor.template().clone();
    let sheet = Sheet::of(&template.media);
    if editor.canvas.sheet.is_some_and(|s| s != sheet) {
        editor.view.fit_pending = true;
    }
    editor.canvas.sheet = Some(sheet);
    let length_mm = editor.label_length_mm();
    let layout = LabelLayout::of(&template, editor.profile().as_ref(), length_mm);
    let Some(layout) = layout else {
        editor.canvas.mapping = None;
        let message = match template.media.brother_tape() {
            Err(e) => e.to_string(),
            Ok(tape) => format!(
                "[canvas error]: Unsupported tape {} mm {} at {} dpi",
                tape.size, tape.common.material.r#type, tape.common.resolution
            ),
        };
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            message,
            egui::FontId::proportional(14.0),
            p.error_text,
        );
        return;
    };

    if editor.view.fit_pending {
        editor.view.zoom = fit_zoom(&layout, rect);
        editor.view.pan = Vec2::ZERO;
        editor.view.fit_pending = false;
        editor.view.fitted = true;
    }
    zoom_and_scroll(ui, &response, rect, &layout, editor);
    let mapping = Mapping::centered(layout, rect.center(), editor.view.pan, editor.view.zoom);
    editor.canvas.mapping = Some(mapping);

    interact::pointer(ui, &response, &mapping, editor);
    interact::keyboard(ui, &response, editor);
    if let Some(drag) = response.dnd_release_payload::<FieldDrag>()
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        interact::drop_field(ui, &mapping, editor, pos, &drag.field);
    }
    paint_label(&painter, &mapping, editor, &p);
    paint_overlays(&painter, &mapping, editor, &p);
    canvas_text::show(ui, &mapping, editor, rect);
    if !issue_tooltip(&response, &mapping, editor) {
        layout_hint(&response, &mapping, editor);
    }
}

/// Shows the issues of the topmost element with an error under the
/// pointer as a tooltip. Returns whether it shows.
fn issue_tooltip(response: &egui::Response, mapping: &Mapping, editor: &Editor) -> bool {
    if editor.canvas.drag().is_some() || editor.canvas.is_editing_text() {
        return false;
    }
    let Some(pos) = response.hover_pos() else {
        return false;
    };
    let nodes: Vec<_> = editor.template().walk().collect();
    let hit = nodes
        .into_iter()
        .rev()
        .filter(|n| editor.preview.has_error(n.element.id()))
        .find(|n| {
            editor
                .bounds(n.element.id())
                .is_some_and(|b| mapping.bounds_rect(&b).contains(pos))
        });
    let Some(n) = hit else {
        return false;
    };
    let issues: Vec<&Issue> = editor.preview.issues_of(n.element.id()).collect();
    response.clone().on_hover_ui_at_pointer(|ui| {
        crate::issues::list(ui, &issues, 360.0);
    });
    true
}

/// Explains at the pointer why the element under it does not move: an
/// auto-layout parent places it. Shows while hovering it selected and
/// during a refused drag.
fn layout_hint(response: &egui::Response, mapping: &Mapping, editor: &Editor) {
    let id = match editor.canvas.drag() {
        Some(d) if d.kind == DragKind::Blocked => d.original.first().map(|(id, _)| id.clone()),
        Some(_) => None,
        None => response
            .hover_pos()
            .and_then(|pos| interact::blocked_at(mapping, editor, pos)),
    };
    let Some(id) = id else {
        return;
    };
    let t = editor.template();
    let Some((_, parent)) = resolved::placement(t, &id).placed_by else {
        return;
    };
    response.clone().on_hover_text_at_pointer(format!(
        "Placed by auto layout in `{parent}`; drag the frame to move it"
    ));
}

/// Returns the box of element `id` as painted: with a live render of a
/// drag or a text edit, as the draft laid it out.
pub(crate) fn painted_bounds(editor: &Editor, id: &str) -> Option<Bounds> {
    editor
        .live
        .resolved
        .as_ref()
        .filter(|_| editor.canvas.shows_draft())
        .and_then(|r| r.bounds(id))
        .or_else(|| editor.bounds(id))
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
        view.fitted = false;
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

fn paint_shadow(painter: &egui::Painter, img: Rect) {
    // Soft drop shadow lifts the tape off the canvas.
    for (grow, alpha) in [(6.0, 10), (3.0, 18), (1.0, 30)] {
        painter.rect_filled(
            img.expand(grow).translate(vec2(0.0, 2.0)),
            CornerRadius::same(2),
            Color32::from_black_alpha(alpha),
        );
    }
}

fn full_uv() -> Rect {
    Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0))
}

fn paint_label(painter: &egui::Painter, mapping: &Mapping, editor: &Editor, p: &theme::Palette) {
    // A live draft render replaces the preview while a drag or a text
    // edit runs; its length may differ from the document's (automatic
    // length).
    if editor.canvas.shows_draft()
        && let Some((tex, layout)) = &editor.live.texture
    {
        let img = Rect::from_min_size(mapping.origin, layout.size() * mapping.scale);
        paint_shadow(painter, img);
        painter.image(tex.id(), img, full_uv(), Color32::WHITE);
        return;
    }
    let img = mapping.image_rect();
    paint_shadow(painter, img);
    match &editor.preview.texture {
        Some(tex) => {
            painter.image(tex.id(), img, full_uv(), Color32::WHITE);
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

fn bounds_stroke(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    painter.rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Middle);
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
        .drag()
        .filter(|d| !matches!(d.kind, DragKind::Pan | DragKind::Blocked));
    let moving: Vec<&str> = drag
        .map(|d| d.original.iter().map(|(id, _)| id.as_str()).collect())
        .unwrap_or_default();
    let thin = Stroke::new(1.0, p.bounds_outline);
    let error = Stroke::new(1.5, p.error_outline);
    // Children of a moving frame move with it.
    let mut moved: Vec<&str> = Vec::new();
    // Frames around the selection get a dashed outline instead.
    let context = editor.context_groups();
    for n in template.walk() {
        let id = n.element.id();
        if moving.contains(&id) || n.parent.is_some_and(|p| moved.contains(&p)) {
            moved.push(id);
            continue;
        }
        let Some(b) = painted_bounds(editor, id) else {
            continue;
        };
        let r = mapping.bounds_rect(&b);
        if editor.preview.has_error(id) {
            // Outside the bounds, so a selection outline stays visible.
            bounds_stroke(painter, r.expand(2.0), error);
        } else if !editor.is_selected(id) && !context.iter().any(|c| c == id) {
            bounds_stroke(painter, r, thin);
        }
    }

    let accent = Stroke::new(1.5, p.accent);
    match drag {
        Some(d) if matches!(d.kind, DragKind::Move | DragKind::Resize(_)) => {
            paint_moving(painter, mapping, editor, d, accent);
        }
        Some(d) if d.kind == DragKind::Marquee => {
            paint_selection(painter, mapping, editor, accent, false);
            let r = d.marquee_rect();
            painter.rect_filled(r, CornerRadius::ZERO, p.accent_weak);
            bounds_stroke(painter, r, Stroke::new(1.0, p.accent));
        }
        Some(d) => {
            if let Some((bounds, _)) = &d.create {
                let r = mapping.bounds_rect(bounds);
                painter.rect_filled(r, CornerRadius::ZERO, p.accent_weak);
                painter.extend(dashed_rect(r, accent, 4.0));
            }
        }
        None => {
            if let Some(f) = editor
                .canvas
                .hover_target
                .as_ref()
                .and_then(|id| editor.bounds(id))
            {
                bounds_stroke(painter, mapping.bounds_rect(&f), Stroke::new(1.0, p.accent));
            }
            // Handles would start a resize that ends the text edit.
            let handles = !editor.canvas.is_editing_text();
            paint_selection(painter, mapping, editor, accent, handles);
            layout_overlay::paint(painter, mapping, editor, p);
            auto_layout::paint(painter, mapping, editor, p);
        }
    }
    if let Some(d) = drag {
        paint_guides(painter, mapping, d, p);
    }
}

/// Paints dragged bounds; without a live render their content follows
/// the pointer, cut from the current preview texture.
fn paint_moving(
    painter: &egui::Painter,
    mapping: &Mapping,
    editor: &Editor,
    drag: &Drag,
    accent: Stroke,
) {
    if editor.live.texture.is_none()
        && let Some(tex) = &editor.preview.texture
    {
        for ((_, now), (_, before)) in drag.current.iter().zip(&drag.original) {
            painter.image(
                tex.id(),
                mapping.bounds_rect(now),
                mapping.bounds_uv(before),
                Color32::from_white_alpha(170),
            );
        }
    }
    // The live draft places auto-layout children where the layout puts
    // them, which need not follow the pointer.
    let live = editor.live.resolved.as_ref();
    for (id, bounds) in &drag.current {
        let f = live.and_then(|r| r.bounds(id)).unwrap_or(*bounds);
        bounds_stroke(painter, mapping.bounds_rect(&f), accent);
    }
}

fn paint_selection(
    painter: &egui::Painter,
    mapping: &Mapping,
    editor: &Editor,
    accent: Stroke,
    handles: bool,
) {
    // Frames around the selection, dashed and fainter than the selection:
    // they show which frame the next clicks stay in.
    let context = Stroke::new(1.0, accent.color.gamma_multiply(0.7));
    for id in editor.context_groups() {
        if let Some(f) = editor.bounds(&id) {
            painter.extend(dashed_rect(mapping.bounds_rect(&f), context, 3.0));
        }
    }
    for id in &editor.selection {
        if let Some(f) = painted_bounds(editor, id) {
            bounds_stroke(painter, mapping.bounds_rect(&f), accent);
        }
    }
    if !handles {
        return;
    }
    if let [id] = editor.selection.as_slice()
        && let Some(f) = editor.bounds(id)
    {
        let r = mapping.bounds_rect(&f);
        for h in Handle::ALL {
            let hr = Rect::from_center_size(h.pos(r), Vec2::splat(HANDLE_SIZE));
            // White in both themes: handles sit on the tape, not on the panel.
            painter.rect_filled(hr, CornerRadius::same(2), Color32::WHITE);
            painter.rect_stroke(
                hr,
                CornerRadius::same(2),
                Stroke::new(1.2, accent.color),
                StrokeKind::Inside,
            );
        }
    }
}

fn paint_guides(painter: &egui::Painter, mapping: &Mapping, drag: &Drag, p: &theme::Palette) {
    let img = mapping.image_rect().expand(GUIDE_OVERHANG);
    let stroke = Stroke::new(1.0, p.snap);
    for &x in &drag.guides.xs {
        let sx = mapping.to_screen(x, 0.0).x;
        painter.line_segment([pos2(sx, img.top()), pos2(sx, img.bottom())], stroke);
    }
    for &y in &drag.guides.ys {
        let sy = mapping.to_screen(0.0, y).y;
        painter.line_segment([pos2(img.left(), sy), pos2(img.right(), sy)], stroke);
    }
}
