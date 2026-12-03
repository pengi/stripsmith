//! Centre canvas: label preview texture, guides, selection overlays, zoom
//! and pan. Pointer and keyboard handling live in [`crate::interact`].

use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use stripsmith_app::{DocId, ElementFacts, Issue, Row};
use stripsmith_model::{Severity, validate};
use stripsmith_render::PreviewOptions;

use crate::data_panel::row_hash;
use crate::interact::{self, Drag, DragKind, Handle};
use crate::mapping::{LabelLayout, Mapping};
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

/// Interaction state of the canvas between frames.
#[derive(Debug, Default)]
pub struct CanvasState {
    pub(crate) drag: Option<Drag>,
    /// Placement of the label in the last frame; tests and the toolbar's
    /// fit button read it.
    pub mapping: Option<Mapping>,
    /// Canvas area of the last frame.
    pub rect: Option<Rect>,
}

impl CanvasState {
    /// Returns whether a drag other than panning is in progress.
    pub fn is_dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.kind != DragKind::Pan)
    }

    /// Returns the snap guides of the drag in progress, mm.
    pub fn guides(&self) -> Option<&crate::snap::Guides> {
        self.drag.as_ref().map(|d| &d.guides)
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

    let mut issues: Vec<Issue> = editor
        .profile()
        .map(|p| {
            validate(editor.template(), &p, None)
                .into_iter()
                .map(Issue::from_validation)
                .collect()
        })
        .unwrap_or_default();
    let started = Instant::now();
    let rendered = {
        let mut ws = editor.ws();
        if let Ok(d) = ws.document(&editor.doc) {
            issues.extend(d.missing_assets().iter().map(|p| Issue::missing_asset(p)));
        }
        ws.render_labels(&editor.doc, &[data])
    };
    let cache = &mut editor.preview;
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
                scale: 1.0,
                show_printable_area: false,
                show_margins: false,
                show_frames: false,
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
            cache.render_ms = None;
        }
    }
    cache.issues = issues;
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
                "[canvas error]: Unsupported tape {} mm {} for device `{}`",
                template.tape.width_mm, template.tape.media, template.device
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
        editor.view.fitted = true;
    }
    zoom_and_scroll(ui, &response, rect, &layout, editor);
    let mapping = Mapping::centered(layout, rect.center(), editor.view.pan, editor.view.zoom);
    editor.canvas.mapping = Some(mapping);

    interact::pointer(ui, &response, &mapping, editor);
    interact::keyboard(ui, editor);

    paint_label(&painter, &mapping, editor, &p);
    paint_overlays(&painter, &mapping, editor, &p);
    issue_tooltip(&response, &mapping, editor);
}

/// Shows the issues of the topmost element with an error under the
/// pointer as a tooltip.
fn issue_tooltip(response: &egui::Response, mapping: &Mapping, editor: &Editor) {
    if editor.canvas.drag.is_some() {
        return;
    }
    let Some(pos) = response.hover_pos() else {
        return;
    };
    let hit = editor
        .template()
        .elements
        .iter()
        .rev()
        .filter(|e| editor.preview.has_error(&e.id))
        .find(|e| mapping.frame_rect(&e.frame).contains(pos));
    let Some(e) = hit else {
        return;
    };
    let issues: Vec<&Issue> = editor.preview.issues_of(&e.id).collect();
    response.clone().on_hover_ui_at_pointer(|ui| {
        crate::issues::list(ui, &issues, 360.0);
    });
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
    // A live draft render replaces the preview while a drag runs; its
    // length may differ from the document's (automatic length).
    if editor.canvas.is_dragging()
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

fn frame_stroke(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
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
        .drag
        .as_ref()
        .filter(|d| d.kind != DragKind::Pan);
    let moving: Vec<&str> = drag
        .map(|d| d.original.iter().map(|(id, _)| id.as_str()).collect())
        .unwrap_or_default();
    let thin = Stroke::new(1.0, p.frame_outline);
    let error = Stroke::new(1.5, p.error_outline);
    for e in &template.elements {
        if moving.contains(&e.id.as_str()) {
            continue;
        }
        let r = mapping.frame_rect(&e.frame);
        if editor.preview.has_error(&e.id) {
            // Outside the frame, so a selection outline stays visible.
            frame_stroke(painter, r.expand(2.0), error);
        } else if !editor.is_selected(&e.id) {
            frame_stroke(painter, r, thin);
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
            frame_stroke(painter, r, Stroke::new(1.0, p.accent));
        }
        Some(d) => {
            if let Some((frame, _)) = &d.create {
                let r = mapping.frame_rect(frame);
                painter.rect_filled(r, CornerRadius::ZERO, p.accent_weak);
                painter.extend(dashed_rect(r, accent, 4.0));
            }
        }
        None => paint_selection(painter, mapping, editor, accent, true),
    }
    if let Some(d) = drag {
        paint_guides(painter, mapping, d, p);
    }
}

/// Paints dragged frames; without a live render their content follows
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
                mapping.frame_rect(now),
                mapping.frame_uv(before),
                Color32::from_white_alpha(170),
            );
        }
    }
    for (_, frame) in &drag.current {
        frame_stroke(painter, mapping.frame_rect(frame), accent);
    }
}

fn paint_selection(
    painter: &egui::Painter,
    mapping: &Mapping,
    editor: &Editor,
    accent: Stroke,
    handles: bool,
) {
    let template = editor.template();
    for id in &editor.selection {
        if let Some(e) = template.element(id) {
            frame_stroke(painter, mapping.frame_rect(&e.frame), accent);
        }
    }
    if !handles {
        return;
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
