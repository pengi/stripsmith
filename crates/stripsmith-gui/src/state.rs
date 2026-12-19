//! Editor state: the shared workspace with the open document, selection,
//! view and toasts. Every template change goes through
//! [`Editor::apply`], so it lands in the document's undo history.
//!
//! The workspace is shared with the MCP endpoint (`Arc<Mutex<_>>`). The
//! editor locks it per operation and never across a frame; it keeps a copy
//! of the document's template, summary and data rows, refreshed by
//! [`Editor::refresh`] after its own changes and by [`Editor::poll`] at
//! the start of each frame, which picks up changes made by other clients,
//! including a switch of the editor document
//! ([`Workspace::show_in_editor`]). Per-frame reads use [`try_lock_ws`]:
//! an MCP tool call can hold the workspace for seconds.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{MutexGuard, PoisonError, TryLockError};
use std::time::Duration;

use eframe::egui;

use stripsmith_app::{ApplyOptions, DataRows, DocId, DocumentInfo, Row, Workspace, field_renames};
use stripsmith_mcp::SharedWorkspace;
use stripsmith_model::{Bounds, Cassette, Command, DeviceProfile, Point, TapeMedia, Template};

use crate::canvas::{CanvasState, PreviewCache};
use crate::clipboard::Clipboard;
use crate::data_panel::DataState;
use crate::fonts::FontsState;
use crate::inspector::InspectorState;
use crate::live::LiveRender;
use crate::prefs::ZoomMode;
use crate::preview_worker::{PreviewWait, PreviewWorker};
use crate::products::ProductsState;
use crate::resolved;
use crate::toasts::{Level, Toasts};
use crate::tools::{self, Tool};

/// Default tape width of new documents, mm.
pub const DEFAULT_TAPE_WIDTH_MM: f64 = 12.0;

/// Zoom steps of the toolbar buttons; 1 is physical size.
pub const ZOOM_STEPS: [f32; 14] = [
    0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0,
];
pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 48.0;

/// Rounds a length to 0.01 mm, a tenth of a 180 dpi dot; keeps sums of
/// nudges and drags free of floating-point tails like `11.100000000000001`.
pub fn round_mm(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Returns the ids of `ids` that exist and lie in no frame also in `ids`,
/// in draw order: moving, copying or removing a frame covers its children.
pub fn outermost(t: &Template, ids: &[String]) -> Vec<String> {
    let mut covered: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for n in t.walk() {
        let inside = n.parent.is_some_and(|p| covered.contains(&p));
        let id = n.element.id();
        if inside || ids.iter().any(|s| s == id) {
            covered.push(id);
            if !inside {
                out.push(id.to_owned());
            }
        }
    }
    out
}

/// Returns the cassette of the template's Brother tape media; `None` for
/// other media, which the editor cannot print.
pub fn template_cassette(t: &Template) -> Option<Cassette> {
    t.media.brother_tape().ok().map(TapeMedia::cassette)
}

/// Returns the ids from the top-level ancestor of element `id` down to
/// `id` itself; empty for an unknown id.
pub fn path_to(t: &Template, id: &str) -> Vec<String> {
    let mut path = Vec::new();
    let mut current = Some(id.to_owned());
    while let Some(c) = current {
        let Ok(location) = t.location(&c) else {
            return Vec::new();
        };
        path.push(c);
        current = location.parent;
    }
    path.reverse();
    path
}

/// Returns the element a canvas click on `hit` (the deepest element under
/// the pointer) selects, given `selection`: the outermost element on the
/// path to `hit` that is neither selected nor an ancestor of a selected
/// element, else `hit`.
///
/// The first click on nested content selects its top-level frame; a click
/// inside a selected frame selects the frame's child on the path; with a
/// child selected, clicks on its siblings' content select those siblings.
pub fn click_target(t: &Template, selection: &[String], hit: &str) -> String {
    let context: HashSet<String> = selection.iter().flat_map(|s| path_to(t, s)).collect();
    path_to(t, hit)
        .into_iter()
        .find(|id| !context.contains(id))
        .unwrap_or_else(|| hit.to_owned())
}

/// Returns the element a canvas double-click on `hit` selects, given the
/// selection `base` before its first click: one level below the frame a
/// click selects. A click that already went down from a selected frame is
/// that level; a click that selected a frame from outside enters it.
pub fn double_click_target(t: &Template, base: &[String], hit: &str) -> String {
    let path = path_to(t, hit);
    let target = click_target(t, base, hit);
    let Some(i) = path.iter().position(|id| *id == target) else {
        return target;
    };
    let from_selected = i > 0 && base.contains(&path[i - 1]);
    match path.get(i + 1) {
        Some(child) if !from_selected => child.clone(),
        _ => target,
    }
}

/// Returns the frames that contain a selected element without being
/// selected themselves, in draw order: the canvas outlines them as the
/// selection's context.
pub fn context_groups(t: &Template, selection: &[String]) -> Vec<String> {
    let ancestors: HashSet<String> = selection
        .iter()
        .flat_map(|s| {
            let mut p = path_to(t, s);
            p.pop();
            p
        })
        .collect();
    t.walk()
        .map(|n| n.element.id())
        .filter(|id| ancestors.contains(*id) && !selection.iter().any(|s| s == id))
        .map(str::to_owned)
        .collect()
}

/// Zoom and pan of the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// 1 shows the label at physical size on a 96 dpi screen.
    pub zoom: f32,
    /// Offset of the label centre from the canvas centre, in points.
    pub pan: eframe::egui::Vec2,
    /// Fits the label to the canvas on the next frame.
    pub fit_pending: bool,
    /// The zoom came from "fit" and no zoom change followed.
    pub fitted: bool,
}

impl Default for View {
    fn default() -> Self {
        Self::for_mode(ZoomMode::Fit)
    }
}

impl View {
    /// Returns the initial view of a document under `mode`.
    pub fn for_mode(mode: ZoomMode) -> Self {
        let (zoom, fit) = match mode {
            ZoomMode::Fit => (4.0, true),
            ZoomMode::Fixed { zoom } => (zoom.clamp(MIN_ZOOM, MAX_ZOOM), false),
        };
        Self {
            zoom,
            pan: eframe::egui::Vec2::ZERO,
            fit_pending: fit,
            fitted: fit,
        }
    }

    /// Returns the zoom mode to remember for the next session.
    pub fn mode(&self) -> ZoomMode {
        if self.fitted || self.fit_pending {
            ZoomMode::Fit
        } else {
            ZoomMode::Fixed { zoom: self.zoom }
        }
    }

    /// Steps the zoom to the next larger (`up`) or smaller preset.
    pub fn step(&mut self, up: bool) {
        let z = self.zoom;
        let next = if up {
            ZOOM_STEPS.iter().copied().find(|s| *s > z * 1.001)
        } else {
            ZOOM_STEPS.iter().rev().copied().find(|s| *s < z / 1.001)
        };
        if let Some(n) = next {
            self.zoom = n;
            self.fitted = false;
        }
    }
}

/// Locks the shared workspace. A panic while it was held poisons the
/// mutex; the workspace stays consistent because commands apply
/// atomically, so the poison is ignored.
pub fn lock_ws(ws: &SharedWorkspace) -> MutexGuard<'_, Workspace> {
    ws.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Delay before a frame retries a workspace another client holds.
pub const BUSY_RETRY: Duration = Duration::from_millis(15);

/// Locks the shared workspace when it is free; ignores poison like
/// [`lock_ws`]. Returns `None` while another client holds it, after
/// asking `ctx` for a repaint that tries again.
pub fn try_lock_ws<'a>(
    ws: &'a SharedWorkspace,
    ctx: &egui::Context,
) -> Option<MutexGuard<'a, Workspace>> {
    match ws.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => {
            ctx.request_repaint_after(BUSY_RETRY);
            None
        }
    }
}

/// Copy of the open document's state, valid between refreshes.
struct DocCache {
    info: DocumentInfo,
    template: Template,
    profile: Option<DeviceProfile>,
    /// Embedded font files and their sizes in bytes. Embedding changes no
    /// revision, so every refresh compares them.
    embedded_fonts: Vec<(String, usize)>,
    rows: DataRows,
}

impl DocCache {
    fn read(ws: &Workspace, doc: &DocId) -> Self {
        let info = ws
            .list()
            .into_iter()
            .find(|d| d.id == *doc)
            .expect("editor document stays open");
        Self {
            info,
            template: ws
                .template(doc)
                .expect("editor document stays open")
                .clone(),
            profile: ws.profile(doc).ok(),
            embedded_fonts: embedded_fonts(ws, doc),
            rows: ws.rows(doc).expect("editor document stays open").clone(),
        }
    }
}

/// Returns the font files embedded in `doc` with their sizes in bytes.
fn embedded_fonts(ws: &Workspace, doc: &DocId) -> Vec<(String, usize)> {
    ws.document(doc)
        .map(|d| {
            d.resources
                .fonts
                .iter()
                .map(|(name, data)| (name.clone(), data.len()))
                .collect()
        })
        .unwrap_or_default()
}

/// Asks for an image file; tests replace the native dialog.
pub type ImagePicker = Box<dyn FnMut() -> Option<PathBuf>>;

/// State of the editor window apart from dialogs.
pub struct Editor {
    /// Workspace shared with the MCP endpoint; lock it with [`lock_ws`]
    /// for single operations only.
    pub workspace: SharedWorkspace,
    /// The open document; the editor always has exactly one, registered as
    /// the workspace's editor document so other clients cannot close it.
    pub doc: DocId,
    cache: DocCache,
    /// Selected element ids in selection order.
    pub selection: Vec<String>,
    /// Selection last published to the workspace.
    published: Vec<String>,
    pub view: View,
    /// Results of actions and messages of failed operations.
    pub toasts: Toasts,
    pub preview: PreviewCache,
    pub canvas: CanvasState,
    pub inspector: InspectorState,
    /// Active palette tool.
    pub tool: Tool,
    pub image_picker: ImagePicker,
    pub clipboard: Clipboard,
    pub live: LiveRender,
    /// Zoom mode of newly opened documents.
    pub zoom_mode: ZoomMode,
    /// Font catalogue and samples of the font selector.
    pub fonts: FontsState,
    /// Tape catalogue of the product picker.
    pub products: ProductsState,
    /// View state of the data panel; the rows are in [`Editor::rows`].
    pub data: DataState,
    /// Background renderer of the canvas, drag, thumbnail and print
    /// previews.
    pub previews: PreviewWorker,
}

impl Editor {
    /// Returns an editor on `workspace` showing `doc`; its preview
    /// worker wakes `ctx` and makes frames wait as `wait` says.
    pub fn new(
        ctx: &egui::Context,
        workspace: SharedWorkspace,
        doc: DocId,
        wait: PreviewWait,
    ) -> Self {
        let previews = PreviewWorker::spawn(ctx.clone(), workspace.clone(), wait);
        let cache = {
            let mut ws = lock_ws(&workspace);
            ws.set_editor(Some(doc.clone()))
                .expect("editor document is open in the workspace");
            DocCache::read(&ws, &doc)
        };
        Self {
            workspace,
            doc,
            cache,
            selection: Vec::new(),
            published: Vec::new(),
            view: View::default(),
            toasts: Toasts::default(),
            preview: PreviewCache::default(),
            canvas: CanvasState::default(),
            inspector: InspectorState::default(),
            tool: Tool::Select,
            image_picker: Box::new(tools::pick_image_dialog),
            clipboard: Clipboard::default(),
            live: LiveRender::default(),
            zoom_mode: ZoomMode::Fit,
            fonts: FontsState::default(),
            products: ProductsState::default(),
            data: DataState::default(),
            previews,
        }
    }

    /// Locks the shared workspace for one operation.
    pub fn ws(&self) -> MutexGuard<'_, Workspace> {
        lock_ws(&self.workspace)
    }

    /// Re-reads the document's summary and, when their revision changed,
    /// its template and data rows. Follows a switch of the workspace's
    /// editor document by another client. Returns whether anything changed.
    pub fn refresh(&mut self) -> bool {
        let workspace = self.workspace.clone();
        self.refresh_from(lock_ws(&workspace))
    }

    /// Refreshes like [`Editor::refresh`] when the workspace is free. While
    /// another client holds it, keeps the cached state, asks `ctx` for a
    /// repaint soon and returns `false`.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let workspace = self.workspace.clone();
        match try_lock_ws(&workspace, ctx) {
            Some(ws) => self.refresh_from(ws),
            None => false,
        }
    }

    fn refresh_from(&mut self, ws: MutexGuard<'_, Workspace>) -> bool {
        if let Some(editor_doc) = ws.editor()
            && *editor_doc != self.doc
        {
            // The workspace closed the previous document already.
            let doc = editor_doc.clone();
            let cache = DocCache::read(&ws, &doc);
            drop(ws);
            self.adopt(doc, cache);
            return true;
        }
        let Some(info) = ws.list().into_iter().find(|d| d.id == self.doc) else {
            return false;
        };
        let embedded = embedded_fonts(&ws, &self.doc);
        let rows_changed = ws
            .rows(&self.doc)
            .is_ok_and(|r| r.revision() != self.cache.rows.revision());
        if info == self.cache.info && embedded == self.cache.embedded_fonts && !rows_changed {
            return false;
        }
        if info.revision != self.cache.info.revision {
            let cache = DocCache::read(&ws, &self.doc);
            drop(ws);
            self.data.rows_changed(&self.cache.rows, &cache.rows);
            for (old, new) in field_renames(&self.cache.template.fields, &cache.template.fields) {
                self.inspector.field_row.follow_rename(&old, &new);
            }
            self.cache = cache;
            self.prune_selection();
            self.inspector.field_row.prune(&self.cache.template);
        } else {
            self.cache.info = info;
            self.cache.embedded_fonts = embedded;
            if rows_changed && let Ok(rows) = ws.rows(&self.doc) {
                let rows = rows.clone();
                drop(ws);
                // Rows of another client did not come from the loaded file.
                self.data.ignored.clear();
                self.take_rows(rows);
            }
        }
        true
    }

    fn take_rows(&mut self, rows: DataRows) {
        self.data.rows_changed(&self.cache.rows, &rows);
        self.cache.rows = rows;
    }

    /// Returns the document's data rows as of the last refresh.
    pub fn rows(&self) -> &DataRows {
        &self.cache.rows
    }

    /// Returns the values of the shown data row.
    pub fn shown_data(&self) -> Row {
        self.rows().shown_row().clone()
    }

    /// Applies a user edit of the data rows to the workspace and re-reads
    /// them; a failure shows as an error toast and changes nothing.
    pub fn edit_rows(&mut self, edit: impl FnOnce(&mut DataRows) -> stripsmith_app::Result<()>) {
        let result = self.ws().edit_rows(&self.doc, |rows| {
            edit(rows)?;
            Ok(rows.clone())
        });
        match result {
            Ok(rows) => self.take_rows(rows),
            Err(e) => self.report(e),
        }
    }

    /// Returns the template as of the last [`Editor::refresh`].
    pub fn template(&self) -> &Template {
        &self.cache.template
    }

    /// Returns the font files embedded in the document with their sizes in
    /// bytes, as of the last refresh.
    pub fn embedded_fonts(&self) -> &[(String, usize)] {
        &self.cache.embedded_fonts
    }

    /// Returns the profile of the document's device, `None` for an unknown
    /// device id.
    pub fn profile(&self) -> Option<DeviceProfile> {
        self.cache.profile.clone()
    }

    pub fn info(&self) -> DocumentInfo {
        self.cache.info.clone()
    }

    /// Returns the display name: file name if saved, else template name.
    pub fn display_name(&self) -> String {
        let info = self.info();
        match &info.path {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(info.name),
            None => info.name,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.cache.info.dirty
    }

    /// Applies commands as one undo step; failures show as error toasts.
    /// Returns whether the commands applied.
    pub fn apply(&mut self, commands: Vec<Command>) -> bool {
        self.apply_ids(commands).is_some()
    }

    /// Applies commands like [`Editor::apply`] as one undo step labelled
    /// `label` in the undo and redo menus.
    pub fn apply_labelled(&mut self, label: &str, commands: Vec<Command>) -> bool {
        self.apply_with(Some(label), commands).is_some()
    }

    /// Applies commands as one undo step like [`Editor::apply`]; returns
    /// the ids of elements the commands added, `None` on failure or
    /// without commands. Layout-derived values the commands leave out
    /// come from the layout of the shown data row, so elements keep the
    /// place the canvas shows.
    pub fn apply_ids(&mut self, commands: Vec<Command>) -> Option<Vec<String>> {
        self.apply_with(None, commands)
    }

    fn apply_with(&mut self, label: Option<&str>, commands: Vec<Command>) -> Option<Vec<String>> {
        if commands.is_empty() {
            return None;
        }
        let options = ApplyOptions {
            label: label.map(str::to_owned),
            row: Some(self.shown_data()),
            ..ApplyOptions::default()
        };
        let result = self.ws().apply_with(&self.doc, commands, options);
        match result {
            Ok(outcome) => {
                self.refresh();
                Some(outcome.new_element_ids)
            }
            Err(e) => {
                self.report(e);
                None
            }
        }
    }

    /// Applies inspector and canvas text edits still in progress, so
    /// saving, undo and document switches see them.
    pub fn commit_pending(&mut self) {
        crate::canvas_text::commit(self);
        for cmd in self.inspector.take_all() {
            self.apply(vec![cmd]);
        }
    }

    pub fn undo(&mut self) {
        self.commit_pending();
        let result = self.ws().undo(&self.doc);
        match result {
            Ok(_) => {
                self.refresh();
            }
            Err(e) => self.report(e),
        }
    }

    pub fn redo(&mut self) {
        self.commit_pending();
        let result = self.ws().redo(&self.doc);
        match result {
            Ok(_) => {
                self.refresh();
            }
            Err(e) => self.report(e),
        }
    }

    /// Shows an error message as a toast, unchanged.
    pub fn report(&mut self, error: impl std::fmt::Display) {
        self.toasts.push(Level::Error, error.to_string());
    }

    /// Replaces the open document with `doc` and resets selection and
    /// view; the previous document's data rows go with it.
    pub fn switch_to(&mut self, doc: DocId) {
        let old = self.doc.clone();
        let cache = {
            let mut ws = lock_ws(&self.workspace);
            ws.set_editor(Some(doc.clone()))
                .expect("editor document is open in the workspace");
            if old != doc {
                // Discarding is intended: callers asked about unsaved changes.
                let _ = ws.close(&old);
            }
            DocCache::read(&ws, &doc)
        };
        self.adopt(doc, cache);
    }

    /// Shows `doc`, already the workspace's editor document, and resets
    /// selection, view and edits in progress. The data panel shows the
    /// rows of `doc`.
    fn adopt(&mut self, doc: DocId, cache: DocCache) {
        self.doc = doc;
        self.cache = cache;
        self.data.reset();
        self.selection.clear();
        // Registering the editor document cleared the workspace's copy.
        self.published.clear();
        self.view = View::for_mode(self.zoom_mode);
        self.canvas = CanvasState::default();
        let scale = self.inspector.scale_on_width_change;
        self.inspector = InspectorState::default();
        self.inspector.scale_on_width_change = scale;
        self.tool = Tool::Select;
        self.live.discard();
        // The previous document's preview must not show on this one.
        self.preview = PreviewCache::default();
        self.fonts.invalidate();
    }

    /// Publishes the selection to the workspace when it changed since the
    /// last call, for other clients (MCP `get_template`). While another
    /// client holds the workspace, tries again in a later frame.
    pub fn publish_selection(&mut self, ctx: &egui::Context) {
        if self.selection == self.published {
            return;
        }
        let workspace = self.workspace.clone();
        if let Some(mut ws) = try_lock_ws(&workspace, ctx) {
            ws.set_editor_selection(self.selection.clone());
            self.published = self.selection.clone();
        }
    }

    /// Returns the box of element `id` in label coordinates as the preview
    /// shows it: resolved for the shown data row, else from the stored
    /// tree where it holds without layout.
    pub fn bounds(&self, id: &str) -> Option<Bounds> {
        self.resolved()
            .and_then(|r| r.bounds(id))
            .or_else(|| resolved::stored_bounds(self.template(), id))
    }

    /// Returns the resolved layout the canvas shows: the draft of an edit
    /// that just applied until the preview catches up, else the preview's.
    fn resolved(&self) -> Option<&resolved::Resolved> {
        self.live
            .settling()
            .map(|d| &d.resolved)
            .or_else(|| self.preview.resolved())
    }

    /// Returns the label length of the shown data row, mm: hug and auto
    /// layout make it depend on the row's values.
    pub fn label_length_mm(&self) -> f64 {
        let t = self.template();
        self.resolved().map_or_else(
            || t.label_length().unwrap_or_else(|| t.label_length_for(0.0)),
            |r| r.length_mm,
        )
    }

    /// Returns `absolute`, a point in label coordinates, as the stored
    /// position of element `id`: relative to its parent frame's box as the
    /// preview shows it, rounded like drags. Top-level positions are
    /// absolute and come back unchanged.
    pub fn stored_position(&self, id: &str, absolute: Point) -> Point {
        let t = self.template();
        let parent = t.location(id).ok().and_then(|l| l.parent);
        match parent.and_then(|p| self.bounds(&p)) {
            None => absolute,
            Some(origin) => Point::new(
                round_mm(absolute.x - origin.x),
                round_mm(absolute.y - origin.y),
            ),
        }
    }

    /// Returns the printable height of the document's tape or page, mm.
    pub fn printable_height_mm(&self) -> Option<f64> {
        stripsmith_app::layout_of(self.template())
            .ok()
            .map(|l| l.printable_height)
    }

    /// Drops selected ids whose elements no longer exist (after undo,
    /// redo or removal).
    fn prune_selection(&mut self) {
        let t = &self.cache.template;
        let keep: Vec<String> = self
            .selection
            .iter()
            .filter(|id| t.element(id).is_some())
            .cloned()
            .collect();
        self.selection = keep;
    }

    /// Selects only `id`, or toggles it with `add`.
    pub fn select(&mut self, id: &str, add: bool) {
        if add {
            if let Some(i) = self.selection.iter().position(|s| s == id) {
                self.selection.remove(i);
            } else {
                self.selection.push(id.to_owned());
            }
        } else {
            self.selection = vec![id.to_owned()];
        }
    }

    /// Applies a canvas click on `hit`, the deepest element under the
    /// pointer. `deep` (Ctrl/Cmd) selects `hit` itself; otherwise the click
    /// selects [`click_target`]. `add` (Shift) toggles instead: a click on
    /// selected content deselects the deepest selected element on its path.
    pub fn click_select(&mut self, hit: &str, add: bool, deep: bool) {
        let t = self.template();
        if deep {
            self.select(hit, add);
            return;
        }
        let path = path_to(t, hit);
        if add && let Some(selected) = path.iter().rev().find(|id| self.is_selected(id)) {
            let selected = selected.clone();
            self.select(&selected, true);
            return;
        }
        let target = click_target(t, &self.selection, hit);
        self.select(&target, add);
    }

    /// Returns the frames around the selection that are not selected, as
    /// [`context_groups`].
    pub fn context_groups(&self) -> Vec<String> {
        context_groups(self.template(), &self.selection)
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.iter().any(|s| s == id)
    }

    /// Moves the selected elements by a delta, as one undo step.
    pub fn nudge(&mut self, dx_mm: f64, dy_mm: f64) {
        let t = self.template();
        // Auto layout places its children; only free children move.
        let commands = outermost(t, &self.selection)
            .iter()
            .filter_map(|id| t.element(id))
            .filter_map(|e| {
                let p = e.position()?;
                Some(Command::SetPosition {
                    id: e.id().to_owned(),
                    position: Point::new(round_mm(p.x + dx_mm), round_mm(p.y + dy_mm)),
                })
            })
            .collect();
        self.apply(commands);
    }

    /// Removes the selected elements, as one undo step.
    pub fn delete_selection(&mut self) {
        let commands = outermost(self.template(), &self.selection)
            .into_iter()
            .map(|id| Command::RemoveElement { id })
            .collect();
        if self.apply(commands) {
            self.selection.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{
        Arrangement, ElementKind, FrameProps, FreeChild, FreeRule, Node, Point, Size,
    };

    fn rect(id: &str) -> FreeChild {
        FreeChild {
            position: Point::default(),
            size: Size::<FreeRule>::fixed(2.0, 2.0),
            node: Node::new(id, ElementKind::Frame(FrameProps::rectangle())),
        }
    }

    fn group(id: &str, children: Vec<FreeChild>) -> FreeChild {
        FreeChild {
            position: Point::default(),
            size: Size::<FreeRule>::fixed(10.0, 5.0),
            node: Node::new(
                id,
                ElementKind::Frame(FrameProps::container(Arrangement::Free { children })),
            ),
        }
    }

    /// `g` holds `a` (holding `a1`, `a2`) and `b` (holding `b1`).
    fn tree() -> Template {
        let mut t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        t.elements = vec![group(
            "g",
            vec![
                group("a", vec![rect("a1"), rect("a2")]),
                group("b", vec![rect("b1")]),
            ],
        )];
        t
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn clicks_select_one_level_below_the_selection_context() {
        let t = tree();
        assert_eq!(path_to(&t, "a2"), ids(&["g", "a", "a2"]));
        assert_eq!(click_target(&t, &[], "a2"), "g");
        assert_eq!(click_target(&t, &ids(&["g"]), "a2"), "a");
        assert_eq!(click_target(&t, &ids(&["a"]), "a2"), "a2");
        assert_eq!(click_target(&t, &ids(&["a"]), "b1"), "b");
        assert_eq!(click_target(&t, &ids(&["a1"]), "a2"), "a2");
        assert_eq!(click_target(&t, &ids(&["a2"]), "a2"), "a2");
        assert_eq!(context_groups(&t, &ids(&["a1"])), ids(&["g", "a"]));
        assert!(context_groups(&t, &ids(&["g"])).is_empty());
    }

    #[test]
    fn double_click_enters_the_group_a_click_selects() {
        let t = tree();
        assert_eq!(double_click_target(&t, &[], "a2"), "a");
        assert_eq!(double_click_target(&t, &ids(&["g"]), "a2"), "a");
        assert_eq!(double_click_target(&t, &ids(&["a"]), "b1"), "b1");
        assert_eq!(double_click_target(&t, &ids(&["a"]), "a2"), "a2");
    }
}
