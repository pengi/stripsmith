//! Editor state: the shared workspace with the open document, selection,
//! view and toasts. Every template change goes through
//! [`Editor::apply`], so it lands in the document's undo history.
//!
//! The workspace is shared with the MCP endpoint (`Arc<Mutex<_>>`). The
//! editor locks it per operation and never across a frame; it keeps a copy
//! of the document's template and summary, refreshed by
//! [`Editor::refresh`] after its own changes and at the start of each
//! frame, which picks up changes made by other clients, including a
//! switch of the editor document ([`Workspace::show_in_editor`]).

use std::path::PathBuf;
use std::sync::{MutexGuard, PoisonError};

use stripsmith_app::{DocId, DocumentInfo, Workspace};
use stripsmith_mcp::SharedWorkspace;
use stripsmith_model::{Command, DeviceProfile, Template};

use crate::canvas::{CanvasState, PreviewCache};
use crate::clipboard::Clipboard;
use crate::data_panel::DataState;
use crate::fonts::FontsState;
use crate::inspector::InspectorState;
use crate::live::LiveRender;
use crate::prefs::ZoomMode;
use crate::products::ProductsState;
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

/// Copy of the open document's state, valid between refreshes.
struct DocCache {
    info: DocumentInfo,
    template: Template,
    profile: Option<DeviceProfile>,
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
        }
    }
}

/// Returns the fields renamed between two versions of a template: same
/// position, a name that left and a name that is new. Renames from the
/// inspector, undo, redo and other clients all show this way.
pub fn field_renames(before: &Template, after: &Template) -> Vec<(String, String)> {
    if before.fields.len() != after.fields.len() {
        return Vec::new();
    }
    let has = |t: &Template, n: &str| t.fields.iter().any(|f| f.name == n);
    before
        .fields
        .iter()
        .zip(&after.fields)
        .filter(|(a, b)| a.name != b.name && !has(after, &a.name) && !has(before, &b.name))
        .map(|(a, b)| (a.name.clone(), b.name.clone()))
        .collect()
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
    /// Data rows of the data panel; session data, not in the template.
    pub data: DataState,
}

impl Editor {
    /// Returns an editor on `workspace` showing `doc`.
    pub fn new(workspace: SharedWorkspace, doc: DocId) -> Self {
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
        }
    }

    /// Locks the shared workspace for one operation.
    pub fn ws(&self) -> MutexGuard<'_, Workspace> {
        lock_ws(&self.workspace)
    }

    /// Re-reads the document's summary and, when its revision changed, its
    /// template. Follows a switch of the workspace's editor document by
    /// another client. Returns whether anything changed.
    pub fn refresh(&mut self) -> bool {
        let ws = lock_ws(&self.workspace);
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
        if info == self.cache.info {
            return false;
        }
        if info.revision != self.cache.info.revision {
            let cache = DocCache::read(&ws, &self.doc);
            drop(ws);
            for (old, new) in field_renames(&self.cache.template, &cache.template) {
                self.data.rename_column(&old, &new);
            }
            self.cache = cache;
            self.prune_selection();
        } else {
            self.cache.info = info;
        }
        true
    }

    /// Returns the template as of the last [`Editor::refresh`].
    pub fn template(&self) -> &Template {
        &self.cache.template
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

    /// Applies commands as one undo step like [`Editor::apply`]; returns
    /// the ids of elements the commands added, `None` on failure or
    /// without commands.
    pub fn apply_ids(&mut self, commands: Vec<Command>) -> Option<Vec<String>> {
        if commands.is_empty() {
            return None;
        }
        let result = self.ws().apply(&self.doc, commands);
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

    /// Applies inspector edits still in progress, so saving, undo and
    /// document switches see them.
    pub fn commit_pending(&mut self) {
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

    /// Replaces the open document with `doc` and resets selection, view
    /// and data rows.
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
        self.data.reset();
    }

    /// Shows `doc`, already the workspace's editor document, and resets
    /// selection, view and edits in progress. Data rows stay.
    fn adopt(&mut self, doc: DocId, cache: DocCache) {
        self.doc = doc;
        self.cache = cache;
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
        self.fonts.invalidate();
        self.fonts.last_embed = None;
    }

    /// Publishes the selection to the workspace when it changed since the
    /// last call, for other clients (MCP `get_template`).
    pub fn publish_selection(&mut self) {
        if self.selection != self.published {
            self.published = self.selection.clone();
            self.ws().set_editor_selection(self.published.clone());
        }
    }

    /// Returns the printable height of the document's tape, mm.
    pub fn printable_height_mm(&self) -> Option<f64> {
        self.ws()
            .layout(&self.doc)
            .ok()
            .map(|l| l.printable_height_mm)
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

    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.iter().any(|s| s == id)
    }

    /// Moves the selected elements by a delta, as one undo step.
    pub fn nudge(&mut self, dx_mm: f64, dy_mm: f64) {
        let t = self.template();
        let commands = self
            .selection
            .iter()
            .filter_map(|id| t.element(id))
            .map(|e| {
                let mut frame = e.frame;
                frame.x = round_mm(frame.x + dx_mm);
                frame.y = round_mm(frame.y + dy_mm);
                Command::SetFrame {
                    id: e.id.clone(),
                    frame,
                }
            })
            .collect();
        self.apply(commands);
    }

    /// Removes the selected elements, as one undo step.
    pub fn delete_selection(&mut self) {
        let commands = self
            .selection
            .iter()
            .map(|id| Command::RemoveElement { id: id.clone() })
            .collect();
        if self.apply(commands) {
            self.selection.clear();
        }
    }
}
