//! Centre canvas: label preview texture, guides, selection overlays, zoom
//! and pan. Pointer and keyboard handling live in [`crate::interact`].

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use stripsmith_app::{DocId, ElementFacts, Issue, Row};
use stripsmith_model::{Axis, Bounds, Media, Severity};
use stripsmith_render::RenderIssueCode;

use crate::auto_layout::{self, Preview};
use crate::canvas_text::{self, TextSession};
use crate::data_panel::row_hash;
use crate::field_drag::FieldDrag;
use crate::interact::{self, Drag, DragKind, Handle};
use crate::layout_overlay;
use crate::live;
use crate::mapping::{LabelLayout, Mapping};
use crate::preview::{self, Look, PreviewImage, Region};
use crate::preview_worker::{Job, Reply, SceneInfo, SceneKey, Slot};
use crate::resolved::{self, Resolved};
use crate::ruler;
use crate::state::{Editor, MAX_ZOOM, MIN_ZOOM};
use crate::theme;

/// Edge length of a drawn resize handle, points.
const HANDLE_SIZE: f32 = 8.0;
/// Free space around the label after "fit", points.
const FIT_PADDING: f32 = 48.0;
/// Overhang of snap guides beyond the label, points.
const GUIDE_OVERHANG: f32 = 12.0;

/// Last request of the canvas to the preview worker.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    /// Document, revision and hash of the bound row values.
    key: (DocId, u64, u64),
    /// Part of the preview to rasterize; `None` before the canvas was
    /// laid out.
    view: Option<(Look, Rect)>,
}

/// Raster of the canvas preview.
#[derive(Debug, Default)]
enum Raster {
    #[default]
    None,
    /// Texture of the scene `key`, placed at its own view.
    Shown { key: SceneKey, image: PreviewImage },
    /// Rasterizing failed, unchanged library message.
    Failed(String),
}

/// Preview of the document's current revision with the selected data row,
/// rendered by the preview worker. Shows the last reply until a newer one
/// arrives.
#[derive(Debug, Default)]
pub struct PreviewCache {
    requested: Option<Request>,
    /// Scene of the last reply: issues, facts and resolved layout.
    scene: Option<Arc<SceneInfo>>,
    raster: Raster,
}

impl PreviewCache {
    /// Returns the model validation, missing asset and render issues of
    /// the shown revision.
    pub fn issues(&self) -> &[Issue] {
        self.scene.as_ref().map_or(&[], |s| &s.issues)
    }

    /// Returns the issues of element `id`.
    pub fn issues_of<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Issue> + 'a {
        self.issues()
            .iter()
            .filter(move |i| i.element_id.as_deref() == Some(id))
    }

    /// Returns whether element `id` has an error-severity issue.
    pub fn has_error(&self, id: &str) -> bool {
        self.issues_of(id).any(|i| i.severity == Severity::Error)
    }

    /// Returns the render facts of element `id`.
    pub fn facts_of(&self, id: &str) -> Option<&ElementFacts> {
        self.built()?.facts.iter().find(|f| f.element_id == id)
    }

    /// Returns the label length and element bounds of the shown render;
    /// `None` before the first and when it failed.
    pub fn resolved(&self) -> Option<&Resolved> {
        self.built().map(|b| &b.resolved)
    }

    /// Returns the row values of the shown render.
    pub fn data(&self) -> Option<&Row> {
        self.scene.as_ref().map(|s| &s.data)
    }

    /// Returns the render failure of the shown revision, unchanged
    /// library message, or the failure to rasterize it.
    pub fn error(&self) -> Option<&str> {
        match (self.scene.as_ref().map(|s| &s.built), &self.raster) {
            (Some(Err(e)), _) => Some(e),
            (_, Raster::Failed(e)) => Some(e),
            _ => None,
        }
    }

    /// Returns the time the worker took to build the shown scene and
    /// rasterize its texture, ms.
    pub fn render_ms(&self) -> Option<f32> {
        match (&self.scene, &self.raster) {
            (Some(s), Raster::Shown { image, .. }) => Some(s.ms + image.ms),
            _ => None,
        }
    }

    /// Returns the texture to paint: none while the shown scene failed.
    pub fn image(&self) -> Option<&PreviewImage> {
        match (&self.raster, self.built()) {
            (Raster::Shown { image, .. }, Some(_)) => Some(image),
            _ => None,
        }
    }

    /// Returns whether the canvas shows the document at `revision` or
    /// later: its texture, or the failure to render it.
    pub fn shows_revision(&self, revision: u64) -> bool {
        let at = |key: &SceneKey| matches!(key, SceneKey::Document { revision: r, .. } if *r >= revision);
        match (&self.scene, &self.raster) {
            (Some(s), _) if s.built.is_err() => at(&s.key),
            (_, Raster::Shown { key, .. }) => at(key),
            _ => false,
        }
    }

    fn built(&self) -> Option<&crate::preview_worker::Built> {
        self.scene.as_ref()?.built.as_ref().ok()
    }

    /// Takes the worker's newest canvas reply for `doc`.
    fn receive(&mut self, editor_doc: &DocId, reply: Reply) {
        let Reply::Scene { scene, image } = reply else {
            return;
        };
        if scene.key.doc() != editor_doc {
            return;
        }
        match image {
            Some(Ok(image)) => {
                self.raster = Raster::Shown {
                    key: scene.key.clone(),
                    image,
                };
            }
            Some(Err(e)) => self.raster = Raster::Failed(e),
            None => {}
        }
        self.scene = Some(scene);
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
    /// Width and height of a page or of one label of a label sheet, mm.
    Page(f64, f64),
}

impl Sheet {
    fn of(media: &Media) -> Self {
        match media {
            Media::Page(p) => Self::Page(p.paper.width, p.paper.height),
            Media::LabelSheet(s) => Self::Page(s.label_size(Axis::X), s.label_size(Axis::Y)),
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
    /// Canvas area of the last frame, inside the rulers.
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

/// Takes the worker's newest canvas and draft replies, and asks for the
/// scene of the document's current revision with the selected row when
/// it differs from the last request, at the last requested view. Runs at
/// the start of each frame, so the panels show the issues and facts of
/// the shown render; never waits for the worker (see
/// [`crate::preview_worker::PreviewWait`]).
pub fn refresh_preview(ctx: &egui::Context, editor: &mut Editor) {
    receive(ctx, editor);
    live::poll(editor);
    let view = editor.preview.requested.as_ref().and_then(|r| r.view);
    request(ctx, editor, view);
}

/// Applies the worker's newest canvas reply.
fn receive(ctx: &egui::Context, editor: &mut Editor) {
    if let Some(reply) = editor.previews.take(Slot::Canvas) {
        editor.preview.receive(&editor.doc, reply);
        // Panels drawn earlier in this frame show the new issues next
        // frame.
        ctx.request_repaint();
    }
}

/// Queues the scene of the current revision and row with `view` unless
/// that is the last request.
fn request(ctx: &egui::Context, editor: &mut Editor, view: Option<(Look, Rect)>) {
    let info = editor.info();
    let data = editor.shown_data();
    let request = Request {
        key: (info.id.clone(), info.revision, row_hash(&data)),
        view,
    };
    if editor.preview.requested.as_ref() == Some(&request) {
        return;
    }
    editor.preview.requested = Some(request);
    editor.previews.submit(
        Slot::Canvas,
        Job::Document {
            doc: info.id,
            revision: info.revision,
            data,
            region: view.map(|(look, window)| Region::Window { look, window }),
        },
    );
    receive(ctx, editor);
}

/// Returns the look of the canvas preview and the part of it, in layout
/// pixels, the canvas shows at `mapping`.
fn visible(ctx: &egui::Context, editor: &Editor, mapping: &Mapping) -> Option<(Look, Rect)> {
    let rect = editor.canvas.rect?;
    let px_per_dot = f64::from(mapping.scale * ctx.pixels_per_point());
    let look = Look::for_screen(&editor.template().media, px_per_dot);
    let to_layout = |p: egui::Pos2| ((p - mapping.origin) / mapping.scale).to_pos2();
    Some((
        look,
        Rect::from_min_max(to_layout(rect.min), to_layout(rect.max)),
    ))
}

/// Returns the region of the preview to rasterize for the canvas as laid
/// out in this frame: the visible part with a margin.
pub(crate) fn view_region(ctx: &egui::Context, editor: &Editor) -> Option<Region> {
    let mapping = editor.canvas.mapping?;
    let (look, shown) = visible(ctx, editor, &mapping)?;
    let max_side = ctx.input(|i| i.max_texture_side);
    Some(Region::Window {
        look,
        window: preview::window_around(shown, look, max_side),
    })
}

/// Asks for a raster of the canvas preview when the last one does not
/// cover the part of the label the canvas shows at `mapping`, or has
/// another look.
fn request_view(ctx: &egui::Context, editor: &mut Editor, mapping: &Mapping) {
    let Some((look, shown)) = visible(ctx, editor, mapping) else {
        return;
    };
    let image = Rect::from_min_size(egui::Pos2::ZERO, mapping.layout.size());
    let needed = shown.intersect(image);
    let covered = editor
        .preview
        .requested
        .as_ref()
        .and_then(|r| r.view)
        .is_some_and(|(l, window)| {
            l == look && (!needed.is_positive() || window.contains_rect(needed))
        });
    if covered {
        return;
    }
    let max_side = ctx.input(|i| i.max_texture_side);
    let window = preview::window_around(shown, look, max_side);
    request(ctx, editor, Some((look, window)));
}

/// Returns the zoom that fits `layout` into `rect` with padding.
pub fn fit_zoom(layout: &LabelLayout, rect: Rect) -> f32 {
    let avail = (rect.size() - Vec2::splat(2.0 * FIT_PADDING)).max(Vec2::splat(16.0));
    let unit = layout.points_per_px(1.0);
    let z = (avail.x / (layout.width_px * unit)).min(avail.y / (layout.height_px * unit));
    z.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Returns why `media` has no [`LabelLayout`].
fn unmapped_message(media: &Media) -> String {
    let invalid_sheet = media
        .as_label_sheet()
        .and_then(|sheet| LabelLayout::sheet_label(sheet).err());
    if let Some(e) = invalid_sheet {
        return e.to_string();
    }
    match media.brother_tape() {
        Err(e) => e.to_string(),
        Ok(tape) => format!(
            "[canvas error]: Unsupported tape {} mm {} at {} dpi",
            tape.size, tape.common.material.r#type, tape.common.resolution
        ),
    }
}

/// Shows the canvas in the remaining space of `ui`.
pub fn show(ui: &mut Ui, editor: &mut Editor) {
    // Before the preview refresh, so a commit shows in this frame.
    canvas_text::before_input(ui, editor);
    refresh_preview(ui.ctx(), editor);
    let p = theme::current(ui);
    let area = ui.available_rect_before_wrap();
    let rect = ruler::canvas_rect(area);
    let response = ui.allocate_rect(rect, Sense::click_and_drag());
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
        let message = unmapped_message(&template.media);
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            message,
            egui::FontId::proportional(14.0),
            p.error_text,
        );
        ruler::paint(ui, area, None, &p);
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
    request_view(ui.ctx(), editor, &mapping);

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
    let markers = ruler_markers(ui, &response, mapping, editor);
    ruler::paint(ui, area, Some(&markers), &p);
}

/// Returns the positions the rulers mark: the label and the selection as
/// painted, and the pointer while it is over the canvas, also when it
/// drags something onto it.
fn ruler_markers(
    ui: &Ui,
    response: &egui::Response,
    mut mapping: Mapping,
    editor: &Editor,
) -> ruler::Markers {
    let selection = editor
        .selection
        .iter()
        .filter_map(|id| painted_bounds(editor, id))
        .map(|b| mapping.bounds_rect(&b))
        .reduce(Rect::union);
    if let Some(draft) = editor.live.shown(editor.canvas.shows_draft()) {
        mapping.layout = draft.layout;
    }
    ruler::Markers {
        mapping,
        selection,
        pointer: ui
            .ctx()
            .pointer_hover_pos()
            .filter(|_| response.contains_pointer()),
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
/// drag or a text edit, as the draft laid it out; until that shows, the
/// dragged box.
pub(crate) fn painted_bounds(editor: &Editor, id: &str) -> Option<Bounds> {
    editor
        .live
        .shown(editor.canvas.shows_draft())
        .and_then(|d| d.resolved.bounds(id))
        .or_else(|| {
            let dragged = &editor.canvas.drag()?.current;
            dragged.iter().find(|(i, _)| i == id).map(|(_, b)| *b)
        })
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

/// Paints the sheet `img` in `fill` under a preview texture, so parts no
/// texture covers yet show the tape or paper.
fn paint_sheet(painter: &egui::Painter, img: Rect, fill: Color32) {
    paint_shadow(painter, img);
    painter.rect_filled(img, CornerRadius::ZERO, fill);
}

fn paint_label(painter: &egui::Painter, mapping: &Mapping, editor: &Editor, p: &theme::Palette) {
    let fill = preview::media_fill(&editor.template().media).unwrap_or(p.surface);
    // A live draft render replaces the preview while a drag or a text
    // edit runs; its length may differ from the document's (automatic
    // length).
    if let Some(draft) = editor.live.shown(editor.canvas.shows_draft()) {
        let img = Rect::from_min_size(mapping.origin, draft.layout.size() * mapping.scale);
        paint_sheet(painter, img, fill);
        draft
            .image
            .paint(painter, mapping.origin, mapping.scale, Color32::WHITE);
        return;
    }
    let img = mapping.image_rect();
    let error = editor.preview.error();
    // A label that cannot render shows no tape.
    paint_sheet(painter, img, if error.is_some() { p.surface } else { fill });
    if let Some(image) = editor.preview.image() {
        image.paint(painter, mapping.origin, mapping.scale, Color32::WHITE);
    }
    if let Some(err) = error {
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
            // The preview image itself frames an element with missing values.
            let framed = editor
                .preview
                .issues_of(id)
                .filter(|i| i.severity == Severity::Error)
                .all(|i| i.code == RenderIssueCode::MissingValue.as_str());
            if !framed {
                // Outside the bounds, so a selection outline stays visible.
                bounds_stroke(painter, r.expand(2.0), error);
            }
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

/// Paints dragged bounds; until a live render shows, their content
/// follows the pointer, cut from the current preview texture.
fn paint_moving(
    painter: &egui::Painter,
    mapping: &Mapping,
    editor: &Editor,
    drag: &Drag,
    accent: Stroke,
) {
    let live = editor.live.shown(true);
    if live.is_none()
        && let Some(image) = editor.preview.image()
    {
        for ((_, now), (_, before)) in drag.current.iter().zip(&drag.original) {
            let uv = image.uv_of(mapping.bounds_rect(before), mapping.origin, mapping.scale);
            painter.image(
                image.texture.id(),
                mapping.bounds_rect(now),
                uv,
                Color32::from_white_alpha(170),
            );
        }
    }
    // The live draft places auto-layout children where the layout puts
    // them, which need not follow the pointer.
    for (id, bounds) in &drag.current {
        let f = live.and_then(|d| d.resolved.bounds(id)).unwrap_or(*bounds);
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
